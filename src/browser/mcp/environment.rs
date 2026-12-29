//! Translate the official browser host's environment into typed CLI
//! options. Do this only for an explicit browser MCP invocation, before
//! clap validates conflicts, limits and paths. A value always stays one
//! argument, even when it looks like another option.
use std::{collections::BTreeSet, ffi::OsString};

fn enabled(value: &str) -> Option<bool> {
    match value {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn variable(name: &str) -> String {
    let suffix = match name {
        "cdp-header" => "CDP_HEADERS".into(),
        "remote-header" => "REMOTE_HEADERS".into(),
        "secrets" => "SECRETS_FILE".into(),
        _ => name.to_ascii_uppercase().replace('-', "_"),
    };
    format!("PLAYWRIGHT_MCP_{suffix}")
}

pub(crate) fn arguments() -> Vec<OsString> {
    merge(std::env::args_os().collect(), |name| {
        std::env::var(name).ok()
    })
}

fn merge(mut args: Vec<OsString>, read: impl Fn(&str) -> Option<String>) -> Vec<OsString> {
    let explicit = args
        .iter()
        .skip(2)
        .filter_map(|word| {
            let option = word.to_str()?.strip_prefix("--")?;
            Some(option.split('=').next()?.to_owned())
        })
        .collect::<BTreeSet<_>>();
    let has = |name: &str| explicit.contains(name);
    if !has("browser") || has("help") {
        return args;
    }
    let get = |key: &str| {
        read(&variable(key))
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };

    // The browser flag with no argument grants access but leaves the
    // engine to the host. A supplied engine always wins.
    if let Some(i) = args.iter().position(|w| w == "--browser")
        && args
            .get(i + 1)
            .is_none_or(|w| w.to_string_lossy().starts_with('-'))
        && let Some(browser) = get("browser")
    {
        args[i] = format!("--browser={browser}").into();
    }
    let endpoint = has("endpoint") || has("cdp-endpoint") || has("extension");
    for name in [
        "allowed-hosts",
        "allowed-origins",
        "blocked-origins",
        "caps",
        "cdp-endpoint",
        "cdp-header",
        "cdp-timeout",
        "codegen",
        "config",
        "console-level",
        "device",
        "endpoint",
        "executable-path",
        "file-paths",
        "grant-permissions",
        "host",
        "idle-timeout",
        "image-responses",
        "init-page",
        "init-script",
        "output-dir",
        "output-max-size",
        "port",
        "profile-dir-name",
        "proxy-bypass",
        "proxy-server",
        "redact-url-params",
        "remote-header",
        "secrets",
        "session-color",
        "session-name",
        "snapshot-mode",
        "storage-state",
        "test-id-attribute",
        "timeout-action",
        "timeout-expect",
        "timeout-navigation",
        "timeout-settle",
        "user-agent",
        "user-data-dir",
        "viewport-size",
    ] {
        if has(name)
            || match name {
                // Never carry an environment's handshake headers over
                // to a new destination chosen on the command line.
                "cdp-endpoint" | "endpoint" | "cdp-header" | "remote-header" => endpoint,
                "cdp-timeout" => has("endpoint"),
                "config" => has("browser-preset"),
                "user-data-dir" => has("isolated"),
                "device" => has("mobile"),
                "proxy-bypass" => has("proxy-server"),
                _ => false,
            }
        {
            continue;
        }
        if let Some(value) = get(name) {
            args.push(format!("--{name}={value}").into());
        }
    }
    for flag in [
        "allow-unrestricted-file-access",
        "background",
        "block-service-workers",
        "close-tabs-on-disconnect",
        "extension",
        "ignore-roots",
        "isolated",
        "mobile",
        "no-tab-group",
        "resume-session",
        "save-session",
        "shared-browser-context",
        "show-sensitive-headers",
        "snapshot-boxes",
    ] {
        if has(flag)
            || match flag {
                "allow-unrestricted-file-access" => has("browser-root"),
                "extension" => endpoint,
                "mobile" => has("device"),
                "isolated" => has("user-data-dir"),
                _ => false,
            }
        {
            continue;
        }
        if get(flag).as_deref().and_then(enabled) == Some(true) {
            args.push(format!("--{flag}").into());
        }
    }
    if !has("bind")
        && let Some(value) = get("bind")
    {
        match enabled(&value) {
            Some(true) => args.push("--bind".into()),
            Some(false) => (),
            None => args.push(format!("--bind={value}").into()),
        }
    }
    if !has("sandbox")
        && !has("no-sandbox")
        && let Some(value) = get("sandbox").as_deref().and_then(enabled)
    {
        args.push(if value { "--sandbox" } else { "--no-sandbox" }.into());
    }
    if !has("headed")
        && !has("headless")
        && let Some(value) = get("headless").as_deref().and_then(enabled)
    {
        args.push(if value { "--headless" } else { "--headed" }.into());
    }
    if !has("no-webmcp") && get("webmcp").as_deref().and_then(enabled) == Some(false) {
        args.push("--no-webmcp".into());
    }
    args
}

// A false environment switch must override an affirmative file value.
// Positive flags supplied explicitly still take precedence above it.
pub(super) fn clear_disabled(file: &mut serde_json::Value) {
    for (name, path) in [
        (
            "allow-unrestricted-file-access",
            "/allowUnrestrictedFileAccess",
        ),
        ("ignore-roots", "/ignoreRoots"),
        ("bind", "/browser/bind"),
        ("background", "/background"),
        ("close-tabs-on-disconnect", "/closeTabsOnDisconnect"),
        ("resume-session", "/resumeSession"),
        ("extension", "/extension"),
        ("save-session", "/saveSession"),
        ("shared-browser-context", "/sharedBrowserContext"),
        ("snapshot-boxes", "/snapshot/boxes"),
        ("show-sensitive-headers", "/showSensitiveHeaders"),
        ("no-tab-group", "/tabGroup"),
    ] {
        if let Some(value) = file.pointer_mut(path)
            && std::env::var(variable(name))
                .ok()
                .as_deref()
                .and_then(enabled)
                == Some(false)
        {
            *value = serde_json::Value::Bool(name == "no-tab-group");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_grant_precedence_and_header_scope() {
        let read = |key: &str| {
            Some(
                match key {
                    "PLAYWRIGHT_MCP_BROWSER" => "webkit",
                    "PLAYWRIGHT_MCP_CDP_HEADERS" => "X-Demo: only-here",
                    "PLAYWRIGHT_MCP_CDP_ENDPOINT" => "http://localhost:4001",
                    "PLAYWRIGHT_MCP_USER_AGENT" => "--bind",
                    "PLAYWRIGHT_MCP_WEBMCP" => "false",
                    "PLAYWRIGHT_MCP_HEADLESS" => "false",
                    "PLAYWRIGHT_MCP_SANDBOX" => "false",
                    _ => return None,
                }
                .to_owned(),
            )
        };
        let parse = |args: &str| merge(args.split_whitespace().map(Into::into).collect(), read);
        assert_eq!(parse("ch mcp").len(), 2);
        let original = parse("ch mcp --browser");
        assert!(original.contains(&OsString::from("--browser=webkit")));
        assert!(original.contains(&OsString::from("--no-sandbox")));
        assert!(!parse("ch mcp --browser --sandbox").contains(&OsString::from("--no-sandbox")));
        assert!(original.contains(&OsString::from("--cdp-header=X-Demo: only-here")));
        let change =
            parse("ch mcp --browser chromium --cdp-endpoint http://localhost:4002 --headless");
        assert_eq!(change.last().unwrap(), "--no-webmcp");
        assert!(change.contains(&OsString::from("--user-agent=--bind")));
        assert!(
            !change
                .iter()
                .any(|s| s.to_string_lossy().contains("only-here")
                    || s == "--headed"
                    || s == "--bind")
        );
    }
}
