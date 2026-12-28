//! Convert protocol-specific cookie scope at the inspector boundary.
//! Firefox uses Unix seconds and WebKit milliseconds. Always keep the
//! browser's HttpOnly and partition attributes during reads and deletes.
use super::{Client, fields, text};
use crate::browser::{cookies, route};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(in super::super) fn cookie(row: &Value, firefox: bool) -> Result<Value> {
    let normalized = cookies::normalize(row)?;
    let mut c = fields(
        &normalized,
        &[
            "name", "value", "domain", "path", "secure", "httpOnly", "sameSite", "expires",
        ],
    );
    if let Some(key) = row.get("partitionKey") {
        ensure!(
            !firefox,
            "Firefox cannot set partitioned cookies through Juggler"
        );
        // The Linux and Windows WebKit backends accept the parameter
        // but silently create an ordinary, unpartitioned cookie.
        ensure!(
            cfg!(target_os = "macos"),
            "this WebKit build cannot store partitioned cookies"
        );
        let site = key
            .as_str()
            .or_else(|| key["topLevelSite"].as_str())
            .context("invalid cookie partition site")?;
        let site = route::origin(site)?.origin().ascii_serialization();
        ensure!(
            c["secure"] == true,
            "partitioned cookies require secure delivery"
        );
        c["partitionKey"] = json!(site);
    }
    let expires = c["expires"].as_f64().unwrap_or(-1.);
    if firefox {
        if expires == -1. {
            c.as_object_mut().unwrap().remove("expires");
        }
    } else {
        c["session"] = json!(expires == -1.);
        if expires == -1. {
            c.as_object_mut().unwrap().remove("expires");
        } else {
            c["expires"] = json!((expires * 1000.).round());
        }
    }
    Ok(c)
}

impl Client {
    // The mobile inspector has a page-scoped cookie store. Context
    // requests use the first live page in discovery order, never the
    // last page to finish loading or a tab in a different connection.
    fn cookie_page(&self) -> Result<String> {
        self.state(|s| {
            s.pages
                .iter()
                .filter(|(_, page)| page.view_dom.is_some())
                .min_by_key(|(key, _)| {
                    key.trim_start_matches("view-")
                        .parse::<usize>()
                        .unwrap_or(usize::MAX)
                })
                .map(|(id, _)| id.clone())
        })
        .context("Web Inspector has no live pages")
    }
    pub(super) async fn clear_view_cookies(&self) -> Result<Value> {
        let sid = self.cookie_page()?;
        let jar = self.render(&sid, "Page.getCookies", json!({})).await?;
        let rows = jar["cookies"].as_array().context("missing page cookies")?;
        for row in rows {
            let scheme = if row["secure"] == true {
                "https"
            } else {
                "http"
            };
            let domain = text(row, "domain")?.trim_start_matches('.');
            let url = format!("{scheme}://{domain}{}", text(row, "path")?);
            self.render(
                &sid,
                "Page.deleteCookie",
                json!({"cookieName":row["name"],"url":url}),
            )
            .await?;
        }
        Ok(json!({}))
    }
    pub(super) async fn read_cookies(&self, options: Value, urls: &Value) -> Result<Value> {
        let urls = urls
            .as_array()
            .into_iter()
            .flatten()
            .map(|url| route::origin(url.as_str().context("expected cookie URL")?))
            .collect::<Result<Vec<_>>>()?;
        let method = if self.firefox {
            "Browser.getCookies"
        } else {
            "Playwright.getAllCookies"
        };
        let mut data = if self.webview {
            let sid = match options["page"].as_str() {
                Some(id) => id.to_owned(),
                None => self.cookie_page()?,
            };
            self.render(&sid, "Page.getCookies", json!({})).await?
        } else {
            self.root(method, options).await?
        };
        let rows = data["cookies"]
            .as_array_mut()
            .context("cookie list unavailable")?;
        for c in rows.iter_mut() {
            if c["session"] == true {
                c["expires"] = json!(-1);
            } else if !self.firefox {
                c["expires"] = json!(
                    c["expires"]
                        .as_f64()
                        .context("missing WebKit cookie expiration")?
                        / 1000.
                );
            }
            if let Some(key) = c.get("partitionKey") {
                if key.is_null() || key == "" {
                    c.as_object_mut().unwrap().remove("partitionKey");
                } else {
                    c["partitionKey"] = json!({"topLevelSite": text(c,"partitionKey")?, "hasCrossSiteAncestor": true});
                }
            }
        }
        if !urls.is_empty() {
            rows.retain(|row| urls.iter().any(|u| cookies::matches(row, u)));
        }
        Ok(data)
    }

    pub(super) async fn write_cookies(&self, mut options: Value, rows: &Value) -> Result<Value> {
        let cookies = rows
            .as_array()
            .context("expected cookies array")?
            .iter()
            .map(|row| cookie(row, self.firefox))
            .collect::<Result<Vec<_>>>()?;
        if cookies.is_empty() {
            return Ok(json!({}));
        }
        if self.webview {
            let sid = self.cookie_page()?;
            // Validate all scopes before setting the first cookie. An
            // attached page is not a grant for a different site.
            let mut page = self.page(&sid, |view| {
                route::origin(text(
                    view.frames.get(&view.root).context("no main frame")?,
                    "url",
                )?)
            })?;
            for row in &cookies {
                page.set_path(text(row, "path")?);
                ensure!(
                    cookies::matches(row, &page),
                    "cookie outside the inspected page's origin"
                );
            }
            for mut row in cookies {
                for (key, default) in [
                    ("expires", json!(0)),
                    ("httpOnly", json!(false)),
                    ("secure", json!(false)),
                    ("sameSite", json!("Lax")),
                ] {
                    if row.get(key).is_none() {
                        row[key] = default;
                    }
                }
                self.render(&sid, "Page.setCookie", json!({"cookie":row}))
                    .await?;
            }
            return Ok(json!({}));
        }
        options["cookies"] = Value::Array(cookies);
        self.root(
            if self.firefox {
                "Browser.setCookies"
            } else {
                "Playwright.setCookies"
            },
            options,
        )
        .await
    }
}
