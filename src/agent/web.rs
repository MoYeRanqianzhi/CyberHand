//! External retrieval has its own credentials. A fetch URL never receives
//! model authorization, cookies or a redirect carrying the search key.
use super::{Output, files::string};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr},
    sync::LazyLock,
    time::Duration,
};

use cyberhand_config::Service;

fn url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw)?;
    ensure!(
        raw.len() <= 8192
            && matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "expected HTTP(S) URL without user information"
    );
    Ok(url)
}

fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 198 && (18..=19).contains(&b))
                && !(a == 192 && b == 0 && c == 0)
                && v != Ipv4Addr::new(168, 63, 129, 16)
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
}

async fn body(mut res: Response) -> Result<Vec<u8>> {
    ensure!(
        res.status().is_success(),
        "retrieval returned HTTP {}",
        res.status()
    );
    let mut data = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(data.len() + chunk.len() <= 2 << 20, "page exceeds 2 MiB");
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

/// Extract text without executing scripts or loading subresources. Compile
/// the pattern once, and only if a local fetch actually returns HTML.
fn html_text(data: &str) -> String {
    static MARKUP: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?is)<script\b.*?</script\s*>|<style\b.*?</style\s*>|<!--.*?-->|<[^>]*>",
        )
        .expect("valid HTML markup pattern")
    });
    MARKUP
        .replace_all(data, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// Resolve and pin on every hop. This also covers IP literals and URLs
/// supplied by a page, without making the local model relay a fetch target.
async fn get(mut target: Url) -> Result<(String, String)> {
    for _ in 0..=4 {
        let host = target
            .host_str()
            .context("missing host")?
            .trim_matches(['[', ']']);
        let mut addresses =
            tokio::net::lookup_host((host, target.port_or_known_default().unwrap())).await?;
        let addr = addresses.next().context("no addresses")?;
        ensure!(
            public(addr.ip()) && addresses.all(|x| public(x.ip())),
            "webfetch only accepts public addresses"
        );
        drop(addresses);
        let res = client()
            .resolve(host, addr)
            .build()?
            .get(target.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if res.status().is_redirection() {
            let next = res
                .headers()
                .get("location")
                .context("redirect missing location")?
                .to_str()?;
            let next = url(target.join(next)?.as_str())?;
            ensure!(
                target.scheme() != "https" || next.scheme() == "https",
                "insecure redirect"
            );
            target = next;
            continue;
        }
        let mime = res
            .headers()
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            .unwrap_or("text/plain")
            .to_ascii_lowercase();
        ensure!(
            mime.starts_with("text/")
                || mime.starts_with("application/json")
                || mime.starts_with("application/xml")
                || mime.starts_with("application/xhtml+xml"),
            "expected a text page"
        );
        let data = String::from_utf8(body(res).await?)?;
        // Keep the URL separate so a page cannot replace its provenance.
        let text = if mime.contains("html") {
            html_text(&data)
        } else {
            data
        };
        return Ok((target.to_string(), text));
    }
    bail!("too many redirects")
}

async fn post(service: &Service, op: &str, data: Value) -> Result<Value> {
    let mut target = url(&service.base_url)?;
    ensure!(
        target.query().is_none() && target.fragment().is_none(),
        "unexpected endpoint query or fragment"
    );
    ensure!(
        target.scheme() == "https"
            || matches!(target.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        "retrieval endpoint requires HTTPS outside loopback"
    );
    target.set_path(&format!("{}/{op}", target.path().trim_end_matches('/')));
    let key = std::env::var(&service.api_key_env).context("missing retrieval credential")?;
    ensure!(!key.trim().is_empty(), "empty retrieval credential");
    let res = client()
        .build()?
        .post(target)
        .bearer_auth(key)
        .json(&data)
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    Ok(serde_json::from_slice(&body(res).await?)?)
}

pub(super) async fn search(s: &Service, args: &Value) -> Result<Output> {
    let query = string(args, "query")?;
    ensure!(query.len() <= 4096, "query too long");
    let raw = post(
        s,
        "search",
        json!({"query":query,"count":8,"need_content":false}),
    )
    .await?;
    let rows = raw["results"]
        .as_array()
        .context("missing search results")?;
    let mut results = vec![];
    for row in rows.iter().take(8) {
        let source = string(row, "url")?;
        url(source)?;
        results.push(json!({"url":source,"title":row["title"],"snippet":row["snippet"],"summary":row["summary"],"date":row["date"]}));
    }
    Ok(Output::data(json!({"results":results})))
}

pub(super) async fn fetch(service: Option<&Service>, args: &Value) -> Result<Output> {
    let target = url(string(args, "url")?)?;
    let (source, text) = if let Some(s) = service {
        let data = post(s, "fetch", json!({"url":target.as_str()})).await?;
        (target.to_string(), string(&data, "content")?.to_string())
    } else {
        tokio::time::timeout(Duration::from_secs(30), get(target)).await??
    };
    let offset = args
        .get("offset")
        .map(|v| v.as_u64().context("expected byte offset"))
        .transpose()?
        .unwrap_or(0) as usize;
    ensure!(text.is_char_boundary(offset), "invalid offset");
    let end = text.floor_char_boundary((offset + 24 * 1024).min(text.len()));
    Ok(Output::data(
        json!({"url":source,"content":&text[offset..end],"next_offset":(end<text.len()).then_some(end)}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_retrieval_keeps_visible_text_and_skips_script_bodies() {
        let page = "<style>b { color:red }</style> A &amp; B <!-- hidden --> \
                    <SCRIPT type='module'>\nalert('skip');\n</SCRIPT> <b>订单</b>";
        assert_eq!(html_text(page), "A & B 订单");
        assert_eq!(html_text("<p>Project &lt;3</p>"), "Project <3");
    }

    #[test]
    fn reject_non_public_and_non_http() {
        for ip in [
            "127.1.2.3",
            "::1",
            "::ffff:127.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "fe80::1",
            "fc00::1",
            "10.0.0.1",
            "0.0.0.0",
            "2002:7f00:1::",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        assert!(public("1.1.1.1".parse().unwrap()));
        for target in [
            "file:///a",
            "http://u:p@example.org/",
            "data:text/html,hello",
        ] {
            assert!(url(target).is_err());
        }
    }
}
