//! HTTP cookie scope is checked for *each* redirect. Browser-backed
//! requests delegate final storage to the owning browser context. An
//! independent API client applies the same domain, path and expiry tests.
use super::actions::text;
use anyhow::{Context, Result, ensure};
use cookie::Cookie;
use serde_json::{Value, json};
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn valid_domain(host: &str, domain: &str) -> bool {
    host == domain
        || (host.parse::<std::net::IpAddr>().is_err()
            && host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
            && psl::domain(domain.as_bytes()).is_some())
}

fn default_path(url: &Url) -> &str {
    url.path()
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .filter(|dir| !dir.is_empty())
        .unwrap_or("/")
}

fn alive(row: &Value) -> bool {
    row["expires"]
        .as_f64()
        .is_none_or(|n| n == -1. || n > now())
}

pub(super) fn matches(row: &Value, url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let domain = row["domain"].as_str().unwrap_or_default();
    let path = row["path"].as_str().unwrap_or("/");
    let secure = url.scheme() == "https" || matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    (secure || row["secure"] != true)
        && (domain == host
            || domain
                .strip_prefix('.')
                .is_some_and(|d| valid_domain(host, d)))
        && (url.path() == path
            || url
                .path()
                .strip_prefix(path)
                .is_some_and(|rest| path.ends_with('/') || rest.starts_with('/')))
}

pub(super) fn header(cookies: &[Value], url: &Url) -> String {
    let mut selected = cookies
        .iter()
        .filter(|c| alive(c) && c.get("partitionKey").is_none() && matches(c, url))
        .collect::<Vec<_>>();
    selected.sort_by_key(|c| std::cmp::Reverse(c["path"].as_str().unwrap_or("").len()));
    selected
        .into_iter()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            let value = c["value"].as_str()?;
            Some(if name.is_empty() {
                value.to_owned()
            } else {
                format!("{name}={value}")
            })
        })
        .collect::<Vec<_>>()
        .join("; ")
}

// A nameless cookie is sent as a bare token. Never allow that token to
// acquire a different name or a reserved prefix when serialized.
fn bare(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('=')
        && !value.starts_with("__Host-")
        && !value.starts_with("__Secure-")
}

// Ignore cookies a server has no authority to set, including attempts
// to set a parent public suffix or a secure prefix over plaintext HTTP.
pub(super) fn from_header(url: &Url, raw: &str) -> Option<Value> {
    if raw.len() > 4096 {
        return None;
    }
    // The cookie parser requires a nonempty name. Supply one only
    // while parsing the attributes of a bare value or an empty name.
    let pair = raw.split(';').next()?.trim();
    let unnamed = !pair.contains('=') || pair.starts_with('=');
    let c = if unnamed {
        let raw = raw.trim_start();
        Cookie::parse(format!("x={}", raw.strip_prefix('=').unwrap_or(raw))).ok()?
    } else {
        Cookie::parse(raw).ok()?
    };
    let host = url.host_str()?;
    let secure = c.secure().unwrap_or(false);
    let path = c
        .path()
        .filter(|p| p.starts_with('/'))
        .unwrap_or_else(|| default_path(url));
    let name = if unnamed { "" } else { c.name() };
    if unnamed && !bare(c.value())
        || c.value().chars().any(char::is_control)
        || name.chars().any(|c| c.is_control() || c.is_whitespace())
        || (secure
            && url.scheme() != "https"
            && !matches!(host, "localhost" | "127.0.0.1" | "[::1]"))
        || (name.starts_with("__Secure-") && !secure)
        || (name.starts_with("__Host-")
            && (!secure || c.domain().is_some() || c.path() != Some("/")))
        || (c.same_site() == Some(cookie::SameSite::None) && !secure)
        || c.partitioned() == Some(true)
    {
        return None;
    }
    let domain = if let Some(d) = c.domain() {
        let d = d.to_ascii_lowercase();
        if d.is_empty() || !valid_domain(host, &d) {
            return None;
        }
        if d.parse::<std::net::IpAddr>().is_ok() || psl::domain(d.as_bytes()).is_none() {
            d
        } else {
            format!(".{d}")
        }
    } else {
        host.to_owned()
    };
    let expires = if let Some(age) = c.max_age() {
        if age.is_positive() {
            now() + age.whole_seconds().min(400 * 86400) as f64
        } else {
            0.
        }
    } else {
        c.expires_datetime()
            .map(|d| d.unix_timestamp().max(0) as f64)
            .unwrap_or(-1.)
    };
    let mut row = json!({"name":name,"value":c.value(),"path":path,"domain":domain,"secure":secure,
        "httpOnly":c.http_only().unwrap_or(false),"expires":expires});
    if let Some(site) = c.same_site() {
        row["sameSite"] = json!(site.to_string())
    }
    Some(row)
}

// Keep expired entries until the backend applies them. Setting an
// already expired cookie is a scoped delete, including for HttpOnly.
pub(super) fn normalize(value: &Value) -> Result<Value> {
    let mut c = value.clone();
    let name = text(&c, "name")?;
    let v = text(&c, "value")?;
    ensure!(
        (!name.is_empty() || bare(v))
            && name.len() + v.len() <= 4096
            && !name.contains([';', '='])
            && !v.contains(';')
            && !name.chars().chain(v.chars()).any(char::is_control),
        "invalid cookie"
    );
    if let Some(raw) = c["url"].as_str() {
        let url = super::route::origin(raw)?;
        ensure!(c.get("domain").is_none(), "provide cookie url or domain");
        c.as_object_mut().unwrap().remove("url");
        c["domain"] = json!(url.host_str());
        if c.get("path").is_none() {
            c["path"] = json!(default_path(&url))
        }
        if c.get("secure").is_none() {
            c["secure"] = json!(url.scheme() == "https")
        }
    }
    let d = text(&c, "domain")?.to_ascii_lowercase();
    ensure!(
        !d.is_empty() && (!d.starts_with('.') || psl::domain(&d.as_bytes()[1..]).is_some()),
        "invalid cookie domain"
    );
    c["domain"] = json!(d);
    if c.get("path").is_none() {
        c["path"] = json!("/")
    }
    ensure!(text(&c, "path")?.starts_with('/'), "invalid cookie path");
    if let Some(expires) = c.get("expires") {
        ensure!(
            expires
                .as_f64()
                .is_some_and(|v| v == -1. || (0. ..=253402300799.).contains(&v)),
            "invalid cookie expiration"
        );
    }
    for key in ["secure", "httpOnly"] {
        ensure!(
            c.get(key).is_none_or(Value::is_boolean),
            "expected a boolean cookie attribute"
        );
    }
    ensure!(
        c.get("sameSite")
            .is_none_or(|s| matches!(s.as_str(), Some("Lax" | "None" | "Strict"))),
        "invalid cookie sameSite"
    );
    Ok(c)
}

#[derive(Default)]
pub(super) struct Jar(Vec<Value>);

// Compile all patterns before mutating the jar. Plain strings always
// name one exact field, including cookie names containing '*' or '.'.
pub(super) fn matcher(filter: &Value) -> Result<impl Fn(&Value) -> bool + '_> {
    let mut fields = Vec::new();
    for key in ["name", "domain", "path"] {
        if let Some(value) = filter.get(key) {
            let pattern = (!value.is_string())
                .then(|| super::route::url_pattern(value))
                .transpose()?;
            fields.push((key, value, pattern));
        }
    }
    Ok(move |row: &Value| {
        fields.iter().all(|(key, value, pattern)| match pattern {
            Some(re) => row[*key].as_str().is_some_and(|s| re.is_match(s)),
            None => row[*key] == **value,
        })
    })
}

impl Jar {
    pub fn add(&mut self, cookies: &[Value]) -> Result<()> {
        let batch = cookies.iter().map(normalize).collect::<Result<Vec<_>>>()?;
        self.0.retain(alive);
        for c in batch {
            self.0.retain(|o| {
                !["name", "domain", "path", "partitionKey"]
                    .iter()
                    .all(|k| o[k] == c[k])
            });
            if alive(&c) {
                if self.0.len() >= 3000 {
                    self.0.remove(0);
                }
                self.0.push(c)
            }
        }
        Ok(())
    }
    pub fn clear(&mut self, filter: &Value) -> Result<()> {
        let matches = matcher(filter)?;
        self.0.retain(|c| !matches(c));
        Ok(())
    }
    pub fn list(&self, p: &Value) -> Result<Vec<Value>> {
        let urls = if let Some(values) = p.get("urls") {
            values
                .as_array()
                .context("expected cookie URL list")?
                .iter()
                .map(|v| super::route::origin(v.as_str().context("expected cookie URL")?))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        Ok(self
            .0
            .iter()
            .filter(|c| alive(c) && (urls.is_empty() || urls.iter().any(|u| matches(c, u))))
            .cloned()
            .collect())
    }
    pub fn request_header(&self, url: &Url) -> String {
        header(&self.0, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn domains_paths_expiry_and_host_prefixes() -> Result<()> {
        let u = Url::parse("https://a.example.co.uk/docs/test")?;
        assert!(from_header(&u, "bad=1; Domain=.co.uk").is_none());
        assert!(from_header(&u, "bad=1; Domain=other.co.uk").is_none());
        assert!(from_header(&u, "__Host-key=1; Secure").is_none());
        let mut jar = Jar::default();
        jar.add(&[
            from_header(&u, "key=one").unwrap(),
            from_header(&u, "key=two; Path=/; Domain=example.co.uk; Secure").unwrap(),
        ])?;
        assert_eq!(jar.request_header(&u), "key=one; key=two");
        assert!(
            jar.clear(&json!({"name":"key","path":{"regex":"["}}))
                .is_err()
        );
        assert_eq!(jar.request_header(&u), "key=one; key=two");
        assert_eq!(jar.request_header(&u.join("/docstring")?), "key=two");
        assert_eq!(
            jar.request_header(&Url::parse("https://b.example.co.uk/docs")?),
            "key=two"
        );
        assert_eq!(
            jar.request_header(&Url::parse("http://b.example.co.uk/docs")?),
            ""
        );
        jar.add(&[from_header(&u, "key=expired; Max-Age=0").unwrap()])?;
        assert_eq!(jar.request_header(&u), "key=two");
        jar.clear(&json!({"name":{"regex":"^KEY$","flags":"i"},"path":"/"}))?;
        assert_eq!(jar.request_header(&u), "");
        Ok(())
    }
}
