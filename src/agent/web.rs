//! External retrieval has its own credentials. A fetch URL never receives
//! model authorization, cookies or a redirect carrying the search key.
use super::{Output, files::string};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::VecDeque,
    net::{IpAddr, Ipv4Addr},
    sync::LazyLock,
    time::Duration,
};

use cyberhand_config::Service;
use cyberhand_model_api::DeepSeekTool;

fn url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("Supply a complete public HTTP(S) URL.")?;
    ensure!(
        raw.len() <= 8192
            && url.as_str().len() <= 8192
            && matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "Use an HTTP(S) URL of at most 8192 bytes without embedded credentials."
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
        let addresses: Vec<_> =
            tokio::net::lookup_host((host, target.port_or_known_default().unwrap()))
                .await
                .context("Cannot resolve the hostname. Check the URL.")?
                .collect();
        ensure!(
            !addresses.is_empty(),
            "The hostname has no addresses. Check the URL."
        );
        ensure!(
            addresses.iter().all(|x| public(x.ip())),
            "webfetch only accepts public addresses"
        );
        // Let the transport try both address families, but only the
        // addresses checked above, even if the DNS answer changes.
        let res = client()
            .resolve_to_addrs(host, &addresses)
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
                .to_str()
                .context("Invalid redirect location.")?;
            let next = url(target
                .join(next)
                .context("Invalid redirect target.")?
                .as_str())?;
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
        let data = String::from_utf8(body(res).await?).context("The page is not UTF-8 text.")?;
        // Keep the URL separate so a page cannot replace its provenance.
        let text = if mime.contains("html") {
            html_text(&data)
        } else {
            data
        };
        return Ok((target.to_string(), text));
    }
    bail!("Too many redirects. Use the final public URL.")
}

async fn post(service: &Service, op: DeepSeekTool, data: Value) -> Result<Value> {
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
    op.set_path(&mut target);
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
    serde_json::from_slice(&body(res).await?)
        .context("The retrieval service returned invalid JSON.")
}

pub(super) async fn search(s: &Service, args: &Value) -> Result<Output> {
    let query = string(args, "query")?;
    ensure!(query.len() <= 4096, "Shorten query to at most 4096 bytes.");
    let raw = post(
        s,
        DeepSeekTool::Search,
        json!({"query":query,"count":8,"need_content":false}),
    )
    .await?;
    let rows = raw["results"]
        .as_array()
        .context("missing search results")?;
    let mut results = vec![];
    for row in rows.iter().take(8) {
        let source = string(row, "url").context("Search result is missing its URL.")?;
        url(source).context("Search result contains an invalid URL.")?;
        results.push(json!({"url":source,"title":row["title"],"snippet":row["snippet"],"summary":row["summary"],"date":row["date"]}));
    }
    Ok(Output::data(json!({"results":results})))
}

/// Each host owns its own pages. Concurrent reads never keep a borrow
/// across I/O, and neither a child nor a resumed task inherits page data.
#[derive(Default)]
pub(super) struct Pages(RefCell<VecDeque<Page>>);

struct Page {
    requested: Url,
    source: String,
    text: Box<str>,
}

impl Page {
    fn read(&self, offset: usize) -> Result<(Output, bool)> {
        ensure!(
            self.text.is_char_boundary(offset),
            "Invalid page offset. Use the previous next_offset."
        );
        let mut end = self
            .text
            .floor_char_boundary((offset + 24 * 1024).min(self.text.len()));
        // A control character can take six bytes on the wire. Keep the
        // complete JSON object under the tool result limit so even these
        // pages retain a valid cursor and the URL of the original source.
        loop {
            let more = end < self.text.len();
            let value = json!({"url":self.source,"content":&self.text[offset..end],"next_offset":more.then_some(end)});
            if value.to_string().len() <= super::tools::RECEIPT_BYTES {
                return Ok((Output::data(value), more));
            }
            end = self.text.floor_char_boundary(offset + (end - offset) / 2);
        }
    }
}

impl Pages {
    pub(super) async fn fetch(&self, service: Option<&Service>, args: &Value) -> Result<Output> {
        let target = url(string(args, "url")?)?;
        let offset = match args.get("offset") {
            Some(v) => usize::try_from(
                v.as_u64()
                    .context("Use a nonnegative byte offset from next_offset.")?,
            )?,
            None => 0,
        };
        if offset != 0 {
            // Never silently issue a new (possibly paid) request on a
            // stale, malformed or foreign cursor. An explicit reopen is
            // required when the bounded snapshot has been discarded.
            let mut pages = self.0.borrow_mut();
            let index = pages
                .iter()
                .position(|p| p.requested == target)
                .context("Page unavailable. Reopen the original URL at offset 0.")?;
            let (out, more) = pages[index].read(offset)?;
            if !more {
                pages.remove(index);
            }
            return Ok(out);
        }

        let (source, text) = if let Some(s) = service {
            let data = post(s, DeepSeekTool::Fetch, json!({"url":target.as_str()})).await?;
            (
                target.to_string(),
                string(&data, "content")
                    .context("The retrieval service returned no page content.")?
                    .to_string(),
            )
        } else {
            tokio::time::timeout(Duration::from_secs(30), get(target.clone()))
                .await
                .context("Page retrieval timed out after 30 seconds.")??
        };
        let page = Page {
            requested: target,
            source,
            text: text.into_boxed_str(),
        };
        self.open(page)
    }

    fn open(&self, page: Page) -> Result<Output> {
        let (out, more) = page.read(0)?;
        let mut pages = self.0.borrow_mut();
        pages.retain(|p| p.requested != page.requested);
        if more {
            // Never retain short responses. Two maximum-sized bodies fit
            // together. Bound URL overhead independently for smaller pages.
            let mut bytes = page.text.len() + pages.iter().map(|p| p.text.len()).sum::<usize>();
            while pages.len() >= 32 || bytes > 4 << 20 {
                bytes -= pages.pop_front().unwrap().text.len();
            }
            pages.push_back(page);
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn continuations_are_bounded_local_and_released_at_eof() -> Result<()> {
        let pages = Pages::default();
        let mut last = Value::Null;
        for suffix in ["a", "b", "c"] {
            let source = format!("https://example.org/{suffix}");
            let output = pages.open(Page {
                requested: url(&source)?,
                source: source.clone(),
                text: suffix.repeat(2 << 20).into_boxed_str(),
            })?;
            last = json!({"url":source,"offset":output.data["next_offset"]});
        }
        assert_eq!(pages.0.borrow().len(), 2);
        let mut first = last.clone();
        first["url"] = json!("https://example.org/a");
        assert!(pages.fetch(None, &first).await.is_err());
        assert!(Pages::default().fetch(None, &last).await.is_err());
        assert!(pages.fetch(None, &last).await.is_ok());
        last["offset"] = json!((2 << 20) - 1);
        let final_page = pages.fetch(None, &last).await?;
        assert_eq!(final_page.data["content"], "c");
        assert!(final_page.data["next_offset"].is_null());
        assert!(pages.fetch(None, &last).await.is_err());
        assert_eq!(pages.0.borrow().len(), 1);
        Ok(())
    }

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
