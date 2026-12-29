//! Parse human-friendly browser verbs in the invoking process. Service
//! requests carry validated JSON. A script's optional file root comes
//! from the invoking process, outside the interpreter's request object.
use super::{Controller, ipc};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use cyberhand_computer_use::browser::Extension;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(crate) const HELP: &str = r##"Examples
  ch browser open https://example.org --browser=chrome
  ch browser open --browser=firefox --executable=ABSOLUTE_PATH
  ch browser open --browser=webkit
  ch browser open --browser=webkit --webkit-settings='{"TabsToLinks":true}'
  ch browser open --browser=firefox --firefox-user-prefs='{"browser.tabs.warnOnClose":false}'
  ch browser devices "Pixel 10"
  ch browser open --device="iPhone 15" --browser=webkit
  ch browser -s work open --config=browser.json --persistent
  ch browser --controller research -s documents open --preset=reader
  ch browser -s work snapshot --depth=4 --boxes
  ch browser -s work click "getByRole('button', {name: 'Save'})"
  ch browser -s work fill "#email" "me@example.org" --submit
  ch browser -s work tab-new https://example.org --isolated-context=other
  ch browser -s work screenshot --full-page --filename=page.png
  ch browser -s work close
  ch browser extension ./cyberhand-extension
  ch browser attach --extension=cyberhand --browser=chrome
  ch browser attach --extension=playwright --browser=msedge
  ch browser attach --cdp=http://127.0.0.1:9222
  ch browser attach --browser=webkit --cdp=http://127.0.0.1:9221
  ch browser attach --preset=lab --no-defaults
  ch browser attach --cdp=remote-debugging://chromium --profile=DIR
  ch browser attach --cdp=extension://chrome
  ch browser open --electron --preset=shop
  ch browser connect --preset=lab
  ch browser connect ENDPOINT --browser=firefox [--expose-network=HOST:PORT]
  ch browser attach --endpoint=ENDPOINT
  ch browser -s guest attach TITLE
  ch browser --raw eval "document.title"
  ch browser call '{"action":"snapshot","interactive":true}'

Setup        install [--skills[=agents|claude]] [--global]
             install-browser [chromium|firefox|webkit]... [--list|--dry-run] [--force]
             [--only-shell|--no-shell] [--with-deps] [--archive=FILE.zip] [--sha256=HEX]
Session      open [URL]  attach [TITLE]  connect [ENDPOINT]  list [--all]  info  get-config  config-print  close
             detach [--close-tabs]  close-all  kill-all [--dry-run]  delete-data [--dry-run]
Server       launch-server [--port=0] [--allowed-hosts=HOST,...]  server-status  server-close  server-kill
             bind TITLE [--isolated] [--port=0]  unbind  (keep endpoints private)
Review       show [--no-open] [--port=PORT]  show --annotate [--filename=PNG]  show --kill
             --headed  --persistent  --profile=DIR  --config=FILE  --idle-timeout=MS
             --init-script=FILE  --init-page=FILE  --timeout-action=MS  --timeout-navigation=MS
             --service-workers=allow|block  --allow-file-navigation  --sandbox | --no-sandbox
             --args=JSON  --env=JSON  --ignore-default-args=JSON  --timeout=MS
             --is-local  --no-defaults  --artifacts-dir=DIR  --downloads-path=DIR  --traces-dir=DIR
             --browser-id=ID rejects a session that has since been replaced
Pages        goto URL  go-back  go-forward  reload  title  url  content [--include-shadow]  set-content HTML
             tab-list  tab-new [URL] [--background]  tab-select ID|INDEX  tab-close [ID|INDEX]
             context-new NAME [--reuse] [--options=JSON]  context-close NAME [--release]
             frames  --frame=SELECTOR
Observation  snapshot [TARGET] [--since=ID]  find TEXT [--regex] [--max-results=N]  read TARGET
             aria-snapshot [TARGET]  aria-snapshot-json [TARGET]  [--mode=ai] [--boxes] [--depth=N]
             count  all  texts  visible  checked  bounding-box  generate-locator
             normalize-locator TARGET  pick-locator [--timeout=MS]
             inner-text  inner-html  text-content  input-value  attribute TARGET NAME
             screenshot [TARGET]  pdf  --filename=NEW_FILE  --base64
             coverage-start js|css [--reset-on-navigation=false] [--report-anonymous-scripts]
             coverage-stop js|css [FILE]
Clock        clock-install [TIME]  clock-pause-at TIME  clock-resume
             clock-set-fixed-time TIME  clock-set-system-time TIME
             clock-run-for MS|HH:MM:SS  clock-fast-forward MS|HH:MM:SS
             clock-status  clock-reset
Actions      click [--no-wait-after] [--scroll=auto|none]  dblclick  tap  check  uncheck
             hover  focus  blur  scroll
             fill TARGET TEXT  clear TARGET  select TARGET VALUE  drag FROM TO
             upload PATH... [--target=SELECTOR]  drop TARGET --path=FILE
             downloads  download ID  download-save ID FILE  download-cancel ID  download-delete ID
             download-path ID  download-read ID --offset=N [--length=N]
             event-cursor  events --after=N  wait-for-event EVENT [--after=N]
             recording-start [--options=JSON]  recording-read  recording-stop [FILE]
             Add --context-wide [--isolated-context=NAME] to each for a multi-page program.
             show-recorder [--options=JSON]  close-recorder  [--isolated-context=NAME]
             tracing-start [--name=PREFIX] [--title=NAME] [--live] [--aria-snapshots] [--coverage]
             tracing-start-chunk [TITLE] [--name=PREFIX]  tracing-stop-chunk [FILE | --discard]
             tracing-stop [FILE | --discard]
             tracing-group NAME  tracing-group-end
             video-start [FILE.webm|FILE.mp4] [--size=WIDTHxHEIGHT] [--fps=25] [--cursor]
             video-chapter TITLE [--description=TEXT] [--duration=MS]  video-stop [FILE]
             video-show-actions [--position=top-right] [--cursor=none]  video-hide-actions
             dialog  dialog-accept [TEXT]  dialog-dismiss  highlight  hide-highlight
             press KEY [--target=SELECTOR] [--no-wait-after]  keydown KEY  keyup KEY  type TEXT  insert-text TEXT
             mousemove X Y  mousedown [BUTTON]  mouseup [BUTTON]  mousewheel DX DY
Scripting    eval EXPRESSION  eval FUNCTION TARGET  [--format=default|json|string]
             wait-for TEXT  wait-for-url URL
             wait-for-load-state STATE  wait-for-network-idle [--idle-time=MS]
             run-code 'async page => await page.title()' or run-code --filename=task.js [--arg-file=inputs.json]
             --browser-root=DIR permits script file operations within this directory
             pause-next  pause-at FILE:LINE  clear-breakpoint  debug-status  resume  step-over
Network      requests [--filter=REGEX] [--static] [--all]  request INDEX  websockets
             request-headers  request-body  response-headers  response-body
             console [debug|info|warning|error]  page-errors  --all  --clear
             route PATTERN --status=200 --body=TEXT | --abort[=REASON] | --header="X-Key: value"
             route-list  unroute [PATTERN]  --resource-type=fetch  --times=N
             har-start [--mode=full|minimal] [--content=embed|attach|omit] [--url-filter=GLOB]
             har-stop [FILE.har|FILE.har.zip]  har-save [FILE]  route-from-har FILE
             open --webmcp  webmcp-list  webmcp-call NAME --params=JSON [--frame=ID]
Storage      state-save [FILE] [--indexed-db] [--opfs] [--credentials]  state-load FILE
             cookie-list|get|set|delete|clear
             localstorage-list|get|set|delete|clear  sessionstorage-list|get|set|delete|clear
WebAuthn     credentials-install  credentials-create RP  credentials-get [RP]  credentials-delete ID
Devices      devices [NAME]  open --device=NAME | --mobile  --viewport-size=WIDTHxHEIGHT
Emulation    resize WIDTH HEIGHT  reset-viewport  set-color-scheme  set-media  set-reduced-motion
             set-forced-colors  set-contrast  network-state-set online|offline

Use a snapshot ref, CSS, XPath or a role locator as TARGET. Refuse stale tabs and refs.
A new session is isolated by default. The browser must be installed. Extension mode
requires approval in the browser. Disconnecting preserves the user's browser."##;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Public controller name. Set a distinct name for each independent client.
    #[arg(long)]
    controller: Option<String>,
    /// Logical browser session, separate for each controller.
    #[arg(short = 's', long)]
    session: Option<String>,
    /// JSONC or INI configuration for the selected browser.
    #[arg(long)]
    config: Option<String>,
    /// Print the command result without the session envelope.
    #[arg(long, conflicts_with = "json")]
    raw: bool,
    /// Print the full JSON receipt (the default).
    #[arg(long)]
    json: bool,
    /// Verb and positional parameters. Use call - to read a JSON request on stdin.
    #[arg(required = true, trailing_var_arg = true)]
    command: Vec<String>,
}

pub(super) fn read(path: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if path == "-" {
        std::io::stdin()
            .lock()
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)?;
    } else {
        fs::File::open(path)?
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)?;
    }
    ensure!(bytes.len() <= 16 << 20, "input exceeds 16 MiB");
    Ok(bytes)
}
// Only the digest is passed across the protocol, keeping the original
// bytes and the file handle in the caller's workspace.
pub(crate) fn har_version(input: &mut fs::File) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut version = Sha256::new();
    let count = std::io::copy(&mut input.take((64 << 20) + 1), &mut version)?;
    ensure!(count <= 64 << 20, "HAR exceeds 64 MiB");
    Ok(format!("{:x}", version.finalize()))
}

// Read external attachments only through the host's authorized file
// opener. A zip is self-contained even if a sibling file has the name
// of a missing resource. The expanded byte limit applies to both forms.
pub(crate) fn read_archive(
    path: &Path,
    input: impl Read,
    mut open: impl FnMut(&Path) -> Result<fs::File>,
) -> Result<Value> {
    let mut bytes = Vec::new();
    input.take((64 << 20) + 1).read_to_end(&mut bytes)?;
    cyberhand_computer_use::browser::read_har(&bytes, |name, limit| {
        let parent = path.parent().context("HAR needs a parent directory")?;
        let mut data = Vec::new();
        let file = open(&parent.join(name))?;
        ensure!(file.metadata()?.is_file(), "expected regular HAR resource");
        file.take(limit as u64 + 1).read_to_end(&mut data)?;
        Ok(data)
    })
}

fn json_config(bytes: &mut [u8]) -> Result<Value> {
    // UTF-8 files saved by Windows editors may start with a signature.
    let bytes = if bytes.starts_with(b"\xef\xbb\xbf") {
        &mut bytes[3..]
    } else {
        bytes
    };
    crate::config::strip_jsonc(bytes)?;
    Ok(serde_json::from_slice(bytes)?)
}

// A checkout is not a trusted launch manifest. In particular, do not
// pass implicitly discovered JSON to resolve_files, which can read a
// storage state or a certificate before the browser has even started.
fn inherit_config(dir: &Path, config: &mut Value) -> Result<()> {
    let folder = dir.join(".playwright");
    let path = folder.join("cli.config.json");
    match folder.symlink_metadata() {
        Ok(meta) if meta.is_dir() && !meta.is_symlink() => {}
        Ok(_) => return Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    }
    if folder.canonicalize()? != dir.canonicalize()?.join(".playwright") || !path.try_exists()? {
        return Ok(());
    }
    let mut bytes = Vec::new();
    crate::agent::files::regular(&path)?
        .take((1 << 20) + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 1 << 20, "browser defaults exceed 1 MiB");
    let file = json_config(&mut bytes).with_context(|| format!("reading {}", path.display()))?;
    ensure!(file.is_object(), "browser defaults must be an object");
    // Fill missing properties in precedence order. A viewport or screen
    // is one value, never a mix of dimensions from two different files.
    for (prefix, fields) in [
        ("", "testIdAttribute"),
        ("/timeouts", "action navigation idle"),
        ("/console", "level"),
        ("/snapshot", "boxes"),
        ("/browser", "device mobile"),
        (
            "/browser/contextOptions",
            "viewport screen deviceScaleFactor isMobile hasTouch locale timezoneId colorScheme contrast reducedMotion forcedColors strictSelectors locateOnlyVisible",
        ),
    ] {
        let Some(source) = file.pointer(prefix).and_then(Value::as_object) else {
            continue;
        };
        let destination = if prefix == "/browser/contextOptions"
            && config.get("contextOptions").is_some()
            && config.pointer(prefix).is_none()
        {
            "/contextOptions"
        } else {
            prefix
        };
        for key in fields.split_whitespace() {
            let Some(value) = source.get(key) else {
                continue;
            };
            let mut target = &mut *config;
            for segment in destination.split('/').skip(1) {
                if !target.is_object() && !target.is_null() {
                    break;
                }
                target = &mut target[segment];
            }
            if (target.is_null() || target.is_object()) && target.get(key).is_none() {
                target[key] = value.clone();
            }
        }
    }
    Ok(())
}

pub(super) fn configuration(path: &str) -> Result<Value> {
    let mut bytes = read(path)?;
    let mut value: Value = if Path::new(path)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
    {
        super::ini::parse(&bytes)?
    } else {
        json_config(&mut bytes)?
    };
    ensure!(value.is_object(), "browser configuration must be an object");
    // Resolve paths on the client before any request is sent. The local
    // service is intentionally independent of the client's directory.
    let file = std::path::absolute(path)?;
    let base = file.parent().context("expected configuration file")?;
    resolve_files(base, &mut value)?;
    Ok(value)
}

// Resolve only values originating in the trusted configuration. Script
// arguments must never be merged before these filesystem reads.
pub(super) fn resolve_files(base: &Path, value: &mut Value) -> Result<()> {
    for root in [
        "",
        "/browser",
        "/launchOptions",
        "/browser/launchOptions",
        "/electron",
        "/contextOptions",
        "/browser/contextOptions",
    ] {
        if let Some(group) = value.pointer_mut(root).and_then(Value::as_object_mut) {
            for key in [
                "executable",
                "executablePath",
                "cwd",
                "profile",
                "userDataDir",
                "artifactsDir",
                "downloadsPath",
                "tracesDir",
            ] {
                if let Some(raw) = group.get(key).and_then(Value::as_str) {
                    group.insert(key.to_owned(), json!(base.join(raw)));
                }
            }
            for key in ["initScript", "initPage"] {
                if let Some(paths) = group.get_mut(key).and_then(Value::as_array_mut) {
                    for path in paths {
                        *path = json!(
                            base.join(path.as_str().context("expected an initialization file")?)
                        );
                    }
                }
            }
            if let Some(paths) = group.get_mut("extensions").and_then(Value::as_array_mut) {
                for item in paths {
                    *item =
                        json!(base.join(item.as_str().context("expected extension directory")?));
                }
            }
            if let Some(dir) = group.get_mut("recordVideo").and_then(|v| v.get_mut("dir")) {
                *dir = json!(base.join(dir.as_str().context("expected a video directory")?));
            }
            if let Some(rows) = group.get_mut("clientCertificates") {
                crate::agent::browser::certificate_files(
                    base,
                    crate::config::FileAccess::Full,
                    rows,
                )?;
            }
            if let Some(raw) = group.get("storageState").and_then(Value::as_str) {
                let state = serde_json::from_slice(&read(
                    base.join(raw)
                        .to_str()
                        .context("expected UTF-8 state path")?,
                )?)?;
                group.insert("storageState".to_owned(), state);
            }
        }
    }
    Ok(())
}
fn option_name(raw: &str) -> String {
    let mut upper = false;
    let mut name = String::new();
    for c in raw.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            name.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            name.push(c);
        }
    }
    name
}

/// The CLI and the MCP launcher accept the same CSS-pixel spelling.
pub(super) fn viewport_size(raw: &str) -> Result<Value> {
    let (width, height) = raw.split_once('x').context("expected WIDTHxHEIGHT")?;
    let (width, height) = (width.parse::<u32>()?, height.parse::<u32>()?);
    ensure!(
        (1..=16384).contains(&width) && (1..=16384).contains(&height),
        "invalid viewport"
    );
    Ok(json!({"width":width,"height":height}))
}

fn argument(key: &str, raw: &str) -> Result<Value> {
    Ok(match key {
        "ticks" if !raw.contains(':') => json!(raw.parse::<f64>()?),
        "x" | "y" | "toX" | "toY" | "dx" | "dy" | "deviceScaleFactor" | "latitude" | "slowMo"
        | "longitude" | "accuracy" | "expires" | "scale" | "latency" | "download" | "upload"
            if raw != "css" && raw != "device" =>
        {
            json!(raw.parse::<f64>()?)
        }
        "index" | "depth" | "limit" | "maxResults" | "timeout" | "width" | "height"
        | "timeoutAction" | "timeoutNavigation" | "idleTimeout" | "idleTime" | "delay"
        | "after" | "waitMs" | "quality" | "steps" | "ms" | "clickCount" | "status" | "fps"
        | "duration" | "times" | "port" | "length" | "offset" => {
            json!(raw.parse::<u64>()?)
        }
        "allowedHosts" => json!(raw.split(',').map(str::trim).collect::<Vec<_>>()),
        "params" | "stateJson" | "headers" | "modifiers" | "arg" | "fields" | "init"
        | "credentials" | "permissions" | "clip" | "mask" | "margin" | "position" | "viewport"
        | "sourcePosition" | "targetPosition" | "screen" | "geolocation" | "options"
        | "metadata" | "firefoxUserPrefs" | "webkitSettings" | "args" | "env"
        | "ignoreDefaultArgs" | "launchOptions" => {
            serde_json::from_str(raw).with_context(|| format!("{key} expects JSON"))?
        }
        _ => json!(raw),
    })
}

fn positionals(action: &str) -> &'static [&'static str] {
    match action {
        "open" | "goto" | "tab-new" | "wait-for-url" => &["url"],
        "connect" => &["wsEndpoint"],
        "attach" => &["binding"],
        "bind" => &["title"],
        "devices" => &["name"],
        "coverage-start" => &["kind"],
        "credentials-create" | "credentials-get" => &["rpId"],
        "credentials-delete" => &["id"],
        "coverage-stop" => &["kind", "filename"],
        "clock-install" | "clock-pause-at" | "clock-set-fixed-time" | "clock-set-system-time" => {
            &["time"]
        }
        "clock-run-for" | "clock-fast-forward" => &["ticks"],
        "context-new" | "context-close" | "cookie-get" | "cookie-delete" | "webmcp-call" => {
            &["name"]
        }
        "tab-select" | "tab-close" => &["tab"],
        "click" | "dblclick" => &["target", "button"],
        "fill" => &["target", "text"],
        "select" => &["target", "values"],
        "drag" => &["target", "to"],
        "eval" => &["code", "target"],
        "run-code" | "wait-for-function" | "add-init-script" => &["code"],
        "remove-init-script" => &["identifier"],
        "pause-at" => &["location"],
        "set-content" => &["html"],
        "find" => &["query"],
        "wait-for" | "type" | "insert-text" | "dialog-accept" => &["text"],
        "wait-for-timeout" => &["ms"],
        "wait-for-event" => &["event"],
        "wait-for-load-state" | "network-state-set" => &["state"],
        "press" | "keydown" | "keyup" => &["key"],
        "mousemove" => &["x", "y"],
        "mousedown" | "mouseup" => &["button"],
        "mousewheel" => &["dx", "dy"],
        "resize" => &["width", "height"],
        "set-geolocation" => &["latitude", "longitude", "accuracy"],
        "set-timezone" => &["timezoneId"],
        "set-locale" => &["locale"],
        "set-user-agent" => &["userAgent"],
        "attribute" | "css" => &["target", "name"],
        "set-color-scheme" | "set-media" | "set-reduced-motion" | "set-forced-colors"
        | "set-contrast" => &["value"],
        "state-save" | "state-load" | "har-save" | "har-stop" | "route-from-har"
        | "video-start" | "video-stop" | "tracing-stop" | "recording-stop" => &["filename"],
        "cookie-set" => &["name", "value"],
        "localstorage-get"
        | "localstorage-delete"
        | "sessionstorage-get"
        | "sessionstorage-delete" => &["key"],
        "localstorage-set" | "sessionstorage-set" => &["key", "value"],
        "route" | "unroute" => &["pattern"],
        "request" | "request-headers" | "request-body" | "response-headers" | "response-body" => {
            &["index"]
        }
        "console" => &["level"],
        "requests" => &["filter"],
        "video-chapter" | "tracing-start-chunk" => &["title"],
        "tracing-group" => &["name"],
        "tracing-stop-chunk" => &["filename"],
        "download" | "download-cancel" | "download-delete" | "download-path" | "download-read" => {
            &["id"]
        }
        "download-save" => &["id", "filename"],
        "extension" => &["directory"],
        "call" => &["json"],
        "fill-form" => &["fields"],
        _ => &["target"],
    }
}

// Keep CLI statement lists on the native evaluation path. Formatting
// applies to one expression or function, and the page must execute it
// exactly once, even if the result cannot be serialized.
pub(super) fn evaluation(p: &mut Value) -> Result<()> {
    use oxc_ast::ast::{Expression, Statement};
    let code = p["code"].as_str().context("expected an expression")?;
    let arena = oxc_allocator::Allocator::default();
    let wrapped = format!("({code}\n)");
    let parsed = oxc_parser::Parser::new(&arena, &wrapped, oxc_span::SourceType::mjs()).parse();
    let expression = match parsed.program.body.as_slice() {
        [Statement::ExpressionStatement(expr)] if parsed.diagnostics.errors().next().is_none() => {
            expr.expression.get_inner_expression()
        }
        _ => {
            ensure!(
                p.get("format").is_none(),
                "eval --format requires one expression or function"
            );
            return Ok(());
        }
    };
    let targeted = p.get("target").is_some();
    let argument = p.get("arg").is_some();
    let call = p["asFunction"].as_bool().unwrap_or_else(|| {
        targeted
            || argument
            || p["function"] == true
            || matches!(
                expression,
                Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)
            )
    });
    let invoke = match (call, targeted, argument) {
        (false, _, _) => "",
        (true, true, true) => "(__chArgs[0],__chArgs[1])",
        (true, false, false) => "()",
        _ => "(__chArgs[0])",
    };
    let output = match p["format"].as_str().unwrap_or("default") {
        "string" => "return String(__chValue)",
        "json" => {
            "const data=JSON.stringify(__chValue);if(data===undefined)throw Error('Evaluation result cannot be represented as JSON');return data"
        }
        "default" => concat!("return (", include_str!("inspect.js"), "\n)(__chValue)"),
        _ => anyhow::bail!("expected json, string or default"),
    };
    p["code"] = Value::String(format!(
        "async (...__chArgs)=>{{const __chValue=await {wrapped}{invoke};{output}}}"
    ));
    p["function"] = json!(true);
    Ok(())
}

pub(crate) fn parse(words: &[String]) -> Result<Value> {
    let action = words.first().context("expected action")?.as_str();
    let mut p = json!({"action":action});
    let keys = positionals(action);
    let mut pos = 0;
    let mut parsing = true;
    let mut args = words[1..].iter().peekable();
    let mut files = Vec::new();
    while let Some(word) = args.next() {
        if parsing && word == "--" {
            parsing = false;
            continue;
        }
        if let Some(arg) = word.strip_prefix("--").filter(|_| parsing) {
            let (raw, v) = arg
                .split_once('=')
                .map(|(k, v)| (k, Some(v)))
                .unwrap_or((arg, None));
            let key = option_name(raw);
            let key = match key.as_str() {
                "sandbox" | "noSandbox" => {
                    ensure!(
                        v.is_none() && p.get("chromiumSandbox").is_none(),
                        "choose --sandbox or --no-sandbox"
                    );
                    p["chromiumSandbox"] = json!(key == "sandbox");
                    continue;
                }
                "isolatedContext" => "context",
                "viewportSize" => "viewport",
                "indexedDb" => "indexedDB",
                "baseUrl" => "baseURL",
                "javascriptEnabled" => "javaScriptEnabled",
                "bypassCsp" => "bypassCSP",
                "preferCssPageSize" => "preferCSSPageSize",
                key => key,
            };
            let boolean = matches!(
                key,
                "help"
                    | "isolated"
                    | "reuse"
                    | "release"
                    | "contextWide"
                    | "javaScriptEnabled"
                    | "bypassCSP"
                    | "enabled"
                    | "acceptDownloads"
                    | "headed"
                    | "electron"
                    | "webmcp"
                    | "allowFileNavigation"
                    | "chromiumSandbox"
                    | "strictSelectors"
                    | "locateOnlyVisible"
                    | "persistent"
                    | "headless"
                    | "fullPage"
                    | "base64"
                    | "regex"
                    | "boxes"
                    | "interactive"
                    | "submit"
                    | "force"
                    | "trial"
                    | "noWaitAfter"
                    | "hide"
                    | "secure"
                    | "httpOnly"
                    | "omitBackground"
                    | "includeShadow"
                    | "noTabGroup"
                    | "noDefaults"
                    | "isLocal"
                    | "background"
                    | "closeTabsOnDisconnect"
                    | "closeTabs"
                    | "dryRun"
                    | "global"
                    | "withDeps"
                    | "onlyShell"
                    | "noShell"
                    | "list"
                    | "resumeSession"
                    | "mobile"
                    | "all"
                    | "hasTouch"
                    | "isMobile"
                    | "offline"
                    | "clear"
                    | "static"
                    | "omitContent"
                    | "indexedDB"
                    | "opfs"
                    | "sessionStorage"
                    | "hires"
                    | "landscape"
                    | "printBackground"
                    | "preferCSSPageSize"
                    | "displayHeaderFooter"
                    | "tagged"
                    | "outline"
                    | "snapshotBoxes"
                    | "asFunction"
                    | "snapshots"
                    | "live"
                    | "discard"
                    | "ariaSnapshots"
                    | "screenSnapshots"
                    | "coverage"
                    | "screenshots"
                    | "sources"
                    | "cursor"
                    | "raw"
                    | "annotate"
                    | "kill"
                    | "noOpen"
                    | "reportAnonymousScripts"
                    | "resetOnNavigation"
                    | "step"
                    | "json"
            );
            let boolean = boolean || (key == "credentials" && action == "state-save");
            if key == "json" && action != "call" && v.is_none() {
                continue;
            }
            // Both --regex PATTERN and --regex=PATTERN use the query slot.
            // The flag by itself also works after a positional expression.
            if action == "find"
                && key == "regex"
                && let Some(pattern) = v.filter(|s| !matches!(*s, "true" | "false"))
            {
                ensure!(
                    p.get("query").is_none() && p.get("regex").is_none(),
                    "provide a single search expression"
                );
                p["query"] = json!(pattern);
                p["regex"] = json!(true);
                continue;
            }
            let value = if action == "install" && key == "skills" {
                json!(v.unwrap_or("agents"))
            } else if action == "video-show-actions"
                && matches!(
                    key,
                    "position" | "cursor" | "highlightStyle" | "titleStyle" | "pointStyle"
                )
            {
                let raw = v
                    .or_else(|| args.next().map(String::as_str))
                    .context("expected annotation option")?;
                if let Some(name) = key.strip_suffix("Style") {
                    p["style"][name] = json!(raw);
                    continue;
                }
                json!(raw)
            } else if key == "json" && action == "route" {
                serde_json::from_str(v.context("expected JSON")?)?
            } else if boolean {
                json!(v.map(str::parse::<bool>).transpose()?.unwrap_or(true))
            } else if action == "attach"
                && key == "extension"
                && v.is_none()
                && args.peek().is_none_or(|arg| arg.starts_with('-'))
            {
                json!("playwright")
            } else if key == "abort" && v.is_none() {
                json!(true)
            } else {
                let raw = v
                    .or_else(|| args.next().map(String::as_str))
                    .with_context(|| format!("--{raw} expects a value"))?;
                if key == "modifiers" && !raw.trim_start().starts_with('[') {
                    json!([raw])
                } else if action == "pdf" && matches!(key, "width" | "height") {
                    json!(raw)
                } else if key == "viewport"
                    && !raw.trim_start().starts_with('{')
                    && raw.contains('x')
                {
                    viewport_size(raw)?
                } else {
                    argument(key, raw)?
                }
            };
            if key == "path" && action == "drop" {
                files.push(value);
                continue;
            }
            if key == "modifiers" {
                let items = value
                    .as_array()
                    .context("expected a modifier name or array")?;
                if p.get(key).is_none() {
                    p[key] = json!([])
                }
                p[key].as_array_mut().unwrap().extend(items.iter().cloned());
            } else if matches!(key, "header" | "removeHeader" | "initPage" | "initScript") {
                if p[key].is_null() {
                    p[key] = json!([]);
                }
                p[key].as_array_mut().unwrap().push(value);
            } else if key == "data" && action == "drop" {
                let (mime, value) = value
                    .as_str()
                    .unwrap()
                    .split_once('=')
                    .context("expected MIME=TEXT")?;
                p["data"][mime] = json!(value);
            } else {
                ensure!(
                    key != "action" && p.get(key).is_none(),
                    "duplicate or reserved option {key}"
                );
                p[key] = value;
            }
        } else if action == "install-browser" {
            if p.get("browsers").is_none() {
                p["browsers"] = json!([])
            }
            p["browsers"]
                .as_array_mut()
                .context("expected browser names")?
                .push(json!(word));
        } else if action == "upload" {
            files.push(json!(word));
        } else {
            let name = *keys.get(pos).context("unexpected positional argument")?;
            ensure!(p.get(name).is_none(), "duplicate argument {name}");
            if name == "tab"
                && let Ok(index) = word.parse::<usize>()
            {
                p["index"] = json!(index);
            } else {
                p[name] = argument(name, word)?;
            }
            pos += 1;
        }
    }
    if action == "call" {
        let s = p["json"]
            .as_str()
            .context("call needs a JSON request or -")?;
        p = if s == "-" {
            serde_json::from_slice(&read("-")?)?
        } else {
            serde_json::from_str(s)?
        };
        ensure!(p["action"].is_string(), "expected action in JSON object");
    }
    if !files.is_empty() {
        p["files"] = json!(files);
    }
    if p["hide"] == true && action == "highlight" {
        p["action"] = json!("hide-highlight");
    }
    if action == "eval" {
        evaluation(&mut p)?;
    } else if p["asFunction"] == true {
        p["function"] = json!(true);
    }
    if action == "attach" {
        ensure!(
            p.get("cdp").is_none() || p.get("extension").is_none(),
            "choose --cdp or --extension"
        );
    }
    if action == "attach" && (p.get("endpoint").is_some() || p.get("binding").is_some()) {
        ensure!(
            p.get("cdp").is_none()
                && p.get("extension").is_none()
                && p.get("wsEndpoint").is_none()
                && p.get("endpointURL").is_none()
                && !(p.get("endpoint").is_some() && p.get("binding").is_some()),
            "choose a single Playwright binding, --endpoint, --cdp or --extension"
        );
        // A Playwright endpoint and a CDP address have different
        // handshakes. Never pass a debugger preset's headers to a server.
        p["action"] = json!("connect");
        if let Some(url) = p.as_object_mut().unwrap().remove("endpoint") {
            p["wsEndpoint"] = url
        }
    }
    if p["extension"] == "chrome" || p["extension"] == "msedge" {
        p["browser"] = p["extension"].take();
        p["extension"] = json!("playwright");
    }
    Ok(p)
}

pub(crate) fn prepare(p: &mut Value) -> Result<Option<PathBuf>> {
    let action = p["action"].as_str().context("missing action")?.to_owned();
    // Direct CLI calls use the invoking directory. Embedded scripts
    // resolve the same inputs under the host's workspace policy.
    let identities = match action.as_str() {
        "open" => p.get_mut("clientCertificates"),
        "context-new" | "api-new" => p.pointer_mut("/options/clientCertificates"),
        _ => None,
    };
    if let Some(rows) = identities {
        crate::agent::browser::certificate_files(
            &std::env::current_dir()?,
            crate::config::FileAccess::Full,
            rows,
        )?;
    }
    if let Some(path) = p["argFile"].as_str() {
        ensure!(
            action == "run-code" && p.get("arg").is_none(),
            "use --arg-file or --arg with run-code"
        );
        p["arg"] = serde_json::from_slice(&read(path)?)?;
        p.as_object_mut().unwrap().remove("argFile");
    }
    if let Some(config) = p["config"].as_str().map(str::to_owned) {
        p["configuration"] = configuration(&config)?;
        p["configName"] = json!(config);
    }
    for key in ["initScript", "initPage"] {
        if let Some(paths) = p.get_mut(key).and_then(Value::as_array_mut) {
            for path in paths {
                *path = json!(std::path::absolute(
                    path.as_str().context("expected initialization file")?
                )?);
            }
        }
    }
    if let Some(path) = p["storageState"].as_str() {
        p["storageState"] = serde_json::from_slice(&read(path)?)?;
    }
    for key in [
        "profile",
        "executable",
        "executablePath",
        "userDataDir",
        "artifactsDir",
        "downloadsPath",
        "tracesDir",
    ] {
        if let Some(path) = p[key].as_str() {
            p[key] = json!(std::path::absolute(path)?);
        }
    }
    if let Some(files) = p["files"].as_array_mut() {
        for path in files {
            let file = fs::canonicalize(path.as_str().context("file path expected")?)?;
            ensure!(file.is_file() || file.is_dir(), "invalid input file");
            *path = json!(file);
        }
    }
    if let Some(path) = p["bodyFile"].as_str() {
        p["bodyBase64"] = json!(STANDARD.encode(read(path)?));
    }
    if let Some(path) = p["filename"].as_str() {
        match action.as_str() {
            "state-load" => {
                p["state"] = serde_json::from_slice(&read(path)?)?;
                p.as_object_mut().unwrap().remove("filename");
            }
            "route-from-har" => {
                let file = fs::canonicalize(path)?;
                let parent = file.parent().context("missing HAR directory")?;
                p["har"] = read_archive(&file, fs::File::open(&file)?, |name| {
                    let target = name.canonicalize()?;
                    ensure!(
                        target.starts_with(parent) && target.is_file(),
                        "invalid HAR resource path"
                    );
                    Ok(fs::File::open(target)?)
                })?;
                p.as_object_mut().unwrap().remove("filename");
            }
            "run-code" | "add-init-script" => {
                ensure!(
                    p.get("code").is_none(),
                    "supply either a file or inline code"
                );
                p["code"] = json!(String::from_utf8(read(path)?)?);
                p.as_object_mut().unwrap().remove("filename");
            }
            _ => {}
        }
    }
    if action == "screenshot" && p["hires"] != true && p.get("scale").is_none() {
        p["scale"] = json!("css");
    }
    if action == "show" {
        ensure!(
            p["annotate"] == true || p.get("filename").is_none(),
            "--filename requires --annotate"
        );
        ensure!(
            p["kill"] != true || p["annotate"] != true,
            "choose --kill or --annotate"
        );
    }
    if action == "tracing-start" {
        let obj = p.as_object_mut().unwrap();
        obj.entry("screenshots").or_insert(json!(true));
        obj.entry("snapshots").or_insert(json!(true));
    }
    if p["discard"] == true {
        ensure!(
            matches!(action.as_str(), "tracing-stop" | "tracing-stop-chunk")
                && p.get("filename").is_none(),
            "use --discard without a trace filename"
        );
    }
    let output = p["filename"].as_str().map(PathBuf::from);
    if let Some(path) = &output {
        ensure!(!path.try_exists()?, "output already exists");
        if action == "video-start" {
            p["filename"] = json!(std::path::absolute(path)?);
            return Ok(None);
        }
    }
    Ok(output)
}

// State and page methods return their data even with a path. Direct
// artifact commands retain the smaller file or model-media receipt.
pub(crate) fn return_contents(p: &Value) -> bool {
    p.get("_site").is_some()
        && match p["action"].as_str() {
            Some(
                "pdf" | "screenshot" | "android-screenshot" | "android-shell" | "expect-screenshot"
                | "cdp-tracing-stop",
            ) => p["_bytes"] == true,
            Some("state-save" | "api-storage-state") => true,
            _ => false,
        }
}

// Encoded captures can be larger than a regular reply. Keep them within
// the interpreter's heap budget and avoid serializing a large image a
// second time just to count it.
pub(crate) fn within_result_limit(row: &Value, bytes: bool) -> bool {
    if bytes && let Some(data) = row["result"]["base64"].as_str() {
        return data.len() <= 12 << 20;
    }
    if bytes && row["result"]["passed"].is_boolean() {
        // A comparison can return multiple images. They share the
        // same interpreter memory budget as one ordinary capture.
        return ["actual", "previous", "diff"]
            .iter()
            .filter_map(|key| row["result"][key].as_str())
            .map(str::len)
            .sum::<usize>()
            <= 12 << 20;
    }
    row.to_string().len() <= 4 << 20
}

// A script that requests a state file or binary capture also receives
// its contents. Direct commands return only the file receipt.
pub(crate) fn publish(
    out: &mut Value,
    path: &Path,
    action: &str,
    scripted: bool,
    resources: Option<&Path>,
) -> Result<()> {
    if matches!(action, "har-stop" | "har-save") {
        attachments(out, path, resources)?;
    }
    if action == "cdp-tracing-stop" && scripted {
        // The script consumes the original bytes in bounded reads.
        // Transfer the encoded copy only to the authorized file writer.
        let mut file = json!({"result":{"mime":"application/json"}});
        file["result"]["base64"] = out["result"]["base64"].take();
        deliver(&mut file, Some(path), action, false)?;
        out["artifact"] = file["result"].take();
        Ok(())
    } else if scripted {
        let mut file = json!({"result":out["result"]});
        deliver(&mut file, Some(path), action, false)?;
        out["artifact"] = file["result"].take();
        Ok(())
    } else {
        deliver(out, Some(path), action, false)
    }
}

// Sidecars are content-addressed by the recorder. Publish the manifest
// last so a visible archive never refers to a half-written resource.
// Reuse an existing regular file only if the bytes are identical.
fn attachments(out: &mut Value, path: &Path, resources: Option<&Path>) -> Result<()> {
    let Some(items) = out["result"]
        .as_object_mut()
        .and_then(|obj| obj.remove("resources"))
    else {
        return Ok(());
    };
    let base = std::path::absolute(path)?
        .parent()
        .context("HAR needs a parent")?
        .canonicalize()?;
    let dir = resources.unwrap_or(&base).canonicalize()?;
    let prefix = dir
        .strip_prefix(&base)
        .context("HAR resources must stay next to or below the archive")?;
    let files = items.as_object().context("expected HAR resources")?;
    for (name, encoded) in files {
        let (hash, suffix) = name.split_once('.').context("invalid HAR resource")?;
        ensure!(
            hash.len() == 40
                && hash.bytes().all(|b| b.is_ascii_hexdigit())
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_alphanumeric()),
            "invalid HAR resource name"
        );
        let target = dir.join(name);
        let bytes = STANDARD.decode(encoded.as_str().context("expected HAR resource bytes")?)?;
        if let Ok(meta) = target.symlink_metadata() {
            ensure!(
                meta.is_file() && meta.len() == bytes.len() as u64 && fs::read(&target)? == bytes,
                "existing HAR resource has different contents"
            );
            continue;
        }
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        file.write_all(&bytes)?;
        file.persist_noclobber(&target)?;
    }
    if prefix.as_os_str().is_empty() {
        return Ok(());
    }
    for entry in out["result"]["log"]["entries"]
        .as_array_mut()
        .context("invalid HAR entries")?
    {
        for field in ["/request/postData/_file", "/response/content/_file"] {
            if let Some(value) = entry.pointer_mut(field) {
                let file = value.as_str().context("invalid HAR resource reference")?;
                ensure!(files.contains_key(file), "unknown HAR resource");
                *value = Value::String(
                    prefix
                        .join(file)
                        .to_str()
                        .context("expected UTF-8 resource path")?
                        .replace('\\', "/"),
                );
            }
        }
    }
    Ok(())
}

/// Publish complete artifacts only. A caller supplies the file path, a
/// page never chooses where its responses or downloads are saved.
pub(crate) fn deliver(
    out: &mut Value,
    path: Option<&Path>,
    action: &str,
    base64: bool,
) -> Result<()> {
    publish_result(out, path, action, base64, false, false)
}

fn publish_result(
    out: &mut Value,
    path: Option<&Path>,
    action: &str,
    base64: bool,
    auto: bool,
    json_text: bool,
) -> Result<()> {
    let original = if action == "har-stop" {
        out["result"]
            .as_object_mut()
            .and_then(|obj| obj.remove("_harOriginal"))
    } else {
        None
    };
    let artifact = (matches!(action, "show" | "har-stop" | "har-save")
        && out["result"]["base64"].is_string())
        || matches!(
            action,
            "screenshot"
                | "android-screenshot"
                | "pdf"
                | "video-stop"
                | "page-video-save"
                | "cdp-tracing-stop"
                | "tracing-stop"
                | "tracing-stop-chunk"
                | "response-body"
                | "download-save"
        );
    if artifact && (out["result"].is_null() || out["result"]["pending"] == true) {
        return Ok(());
    }
    let data = if artifact {
        out["result"]["base64"].as_str()
    } else {
        None
    };
    if !auto
        && path.is_none()
        && (data.is_none() || base64)
        && !matches!(action, "state-save" | "har-stop" | "har-save")
    {
        return Ok(());
    }
    let mime = if action == "recording-stop" {
        match out["result"]["language"].as_str() {
            Some("python" | "python-async" | "python-pytest") => "text/x-python",
            Some("java" | "java-junit") => "text/x-java-source",
            Some("csharp" | "csharp-mstest" | "csharp-nunit" | "csharp-xunit") => "text/x-csharp",
            _ => "text/javascript",
        }
        .to_owned()
    } else if action == "aria-snapshot" {
        "application/yaml".to_owned()
    } else if !artifact && !json_text && out["result"].is_string() {
        "text/plain".to_owned()
    } else if !artifact {
        "application/json".to_owned()
    } else {
        out["result"]["mime"]
            .as_str()
            .unwrap_or("application/json")
            .to_owned()
    };
    let suffix = match mime.as_str() {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/webp" => ".webp",
        "application/pdf" => ".pdf",
        "video/mp4" => ".mp4",
        "video/webm" => ".webm",
        "application/zip" => ".zip",
        "application/json" => ".json",
        "application/yaml" => ".yml",
        "text/javascript" => ".js",
        "text/x-python" => ".py",
        "text/x-java-source" => ".java",
        "text/x-csharp" => ".cs",
        "text/plain" => ".txt",
        _ => ".bin",
    };
    let bytes = if let Some(data) = data {
        STANDARD.decode(data)?
    } else if action == "recording-stop" {
        ensure!(
            out["result"]["truncated"] != true,
            "recording exceeded its limit, refusing to save an incomplete program"
        );
        out["result"]["code"]
            .as_str()
            .context("missing recorded code")?
            .as_bytes()
            .to_vec()
    } else if let Some(value) = out["result"].as_str() {
        value.as_bytes().to_vec()
    } else {
        serde_json::to_vec_pretty(&out["result"])?
    };
    let directory = path
        .map(std::path::absolute)
        .transpose()?
        .and_then(|v| v.parent().map(Path::to_owned))
        .unwrap_or_else(std::env::temp_dir);
    let mut file = tempfile::Builder::new()
        .prefix("cyberhand-browser-")
        .suffix(suffix)
        .tempfile_in(directory)?;
    file.write_all(&bytes)?;
    file.flush()?;
    let dest = if let Some(path) = path {
        if let Some(original) = original {
            // All attachments and the replacement are complete. Reopen
            // the same regular file and refuse to overwrite an edit made
            // while a browser or another controller was recording.
            let mut previous = crate::agent::files::regular(path)?;
            ensure!(
                original == har_version(&mut previous)?,
                "HAR destination changed before publication"
            );
            // Windows cannot replace the file while this verifier still
            // holds an open handle on its destination.
            drop(previous);
            file.persist(path)?;
        } else {
            file.persist_noclobber(path)?;
        }
        std::path::absolute(path)?
    } else {
        file.keep()?.1
    };
    let mut receipt = json!({"path":dest,"bytes":bytes.len(),"mime":mime});
    if action == "show" {
        for key in ["snapshot", "annotations", "notes"] {
            receipt[key] = out["result"][key].take();
        }
    }
    if action == "recording-stop" {
        if out["result"].get("events").is_some() {
            receipt["events"] = out["result"]["events"].take();
        }
        if out["result"].get("language").is_some() {
            receipt["language"] = out["result"]["language"].take();
        }
        for key in ["inputs", "actions", "truncated"] {
            receipt[key] = out["result"][key].take();
        }
    }
    if matches!(action, "tracing-stop" | "tracing-stop-chunk") {
        for key in ["actions", "truncated"] {
            receipt[key] = out["result"][key].take();
        }
    }
    if matches!(action, "video-stop" | "page-video-save") {
        for key in [
            "width",
            "height",
            "duration",
            "frames",
            "droppedFrames",
            "fps",
        ] {
            receipt[key] = out["result"][key].take();
        }
    }
    out["result"] = receipt;
    Ok(())
}

impl Args {
    pub async fn execute(self, home: PathBuf) -> Result<Value> {
        let mut p = parse(&self.command)?;
        if let Some(config) = self.config {
            ensure!(p.get("config").is_none(), "duplicate config");
            p["config"] = json!(config);
        }
        if let Some(name) = self.session {
            ensure!(p.get("session").is_none(), "duplicate session");
            p["session"] = json!(name);
        } else if p.get("session").is_none()
            && let Ok(name) = std::env::var("CYBERHAND_BROWSER_SESSION")
        {
            p["session"] = json!(name);
        }
        if p.get("session").is_none()
            && let Some(name) = p.get("binding")
        {
            p["session"] = name.clone();
        }
        let action = p["action"].as_str().unwrap().to_owned();
        // The result type of an evaluation is unknown until it finishes.
        // Keep the automatic name local, away from browser-supplied values.
        let auto = p["filename"] == "<auto>"
            && matches!(
                action.as_str(),
                "snapshot" | "find" | "eval" | "aria-snapshot" | "aria-snapshot-json"
            );
        if auto {
            p.as_object_mut().unwrap().remove("filename");
        }
        if action == "extension" {
            let path = std::path::absolute(
                p["directory"]
                    .as_str()
                    .context("extension needs a new output directory")?,
            )?;
            Extension::export(&path)?;
            return Ok(json!({"status":"ok","path":path,"id":Extension::CyberHand.id()}));
        }
        if p["help"] == true {
            println!("{HELP}");
            return Ok(Value::Null);
        }
        if matches!(action.as_str(), "install" | "install-browser") {
            // A misspelled preview flag must never become a real install.
            for (key, value) in p.as_object().unwrap() {
                let allowed = match key.as_str() {
                    "action" | "session" | "raw" | "help" => true,
                    "skills" | "global" => action == "install",
                    "withDeps" | "list" | "dryRun" | "force" | "onlyShell" | "noShell"
                    | "browsers" | "archive" | "sha256" => action == "install-browser",
                    _ => false,
                };
                ensure!(allowed, "unexpected option {key} for {action}");
                if matches!(
                    key.as_str(),
                    "withDeps" | "list" | "dryRun" | "force" | "onlyShell" | "noShell" | "global"
                ) {
                    ensure!(value.is_boolean(), "{key} requires true or false");
                }
            }
        }
        // Reject misspelled scopes and dry-run options before touching
        // a live process or a directory. These verbs are local CLI only.
        if matches!(action.as_str(), "kill-all" | "delete-data") {
            for key in p.as_object().unwrap().keys() {
                ensure!(
                    matches!(
                        key.as_str(),
                        "action" | "session" | "dryRun" | "raw" | "help"
                    ) || (action == "delete-data"
                        && matches!(key.as_str(), "browser" | "preset" | "config" | "profileKey")),
                    "unexpected option {key} for {action}"
                );
            }
            ensure!(
                p.get("dryRun").is_none_or(Value::is_boolean),
                "dryRun must be a boolean"
            );
            super::session_name(&p)?;
        }
        let source = p["filename"].as_str().map(str::to_owned);
        let path = prepare(&mut p)?;
        if matches!(action.as_str(), "open" | "attach" | "connect") {
            if p.get("preset").is_none() {
                let mut config = p
                    .as_object_mut()
                    .unwrap()
                    .remove("configuration")
                    .unwrap_or_default();
                if p.get("config").is_none() && config.is_null() {
                    inherit_config(&std::env::current_dir()?, &mut config)?;
                }
                if let Some(home) = std::env::home_dir().filter(|p| p.is_absolute()) {
                    inherit_config(&home, &mut config)?;
                }
                if !config.is_null() {
                    p["configuration"] = config;
                }
            }
            if action == "open"
                && (p.get("preset").is_some()
                    || p["configuration"]["browser"].get("bind").is_some())
            {
                p["_workspace"] = json!(std::env::current_dir()?);
            }
            // Capture only passive settings from the invoking process.
            // Executables, profile directories and scripts still need a
            // named preset or a configuration explicitly selected here.
            for (key, suffix) in [
                ("timeoutAction", "TIMEOUT_ACTION"),
                ("timeoutNavigation", "TIMEOUT_NAVIGATION"),
                ("idleTimeout", "IDLE_TIMEOUT"),
                ("consoleLevel", "CONSOLE_LEVEL"),
                ("testIdAttribute", "TEST_ID_ATTRIBUTE"),
                ("snapshotBoxes", "SNAPSHOT_BOXES"),
            ] {
                if p.get(key).is_none()
                    && let Ok(raw) = std::env::var(format!("PLAYWRIGHT_MCP_{suffix}"))
                    && !raw.trim().is_empty()
                {
                    let raw = raw.trim();
                    p[key] = if key == "snapshotBoxes" {
                        match raw {
                            "1" | "true" => json!(true),
                            "0" | "false" => json!(false),
                            _ => anyhow::bail!("invalid PLAYWRIGHT_MCP_{suffix}"),
                        }
                    } else {
                        argument(key, raw)?
                    };
                }
            }
        }
        let resources = if matches!(action.as_str(), "har-stop" | "har-save") {
            if let Some(dir) = p["resourcesDir"].as_str() {
                let file = path
                    .as_ref()
                    .context("resourcesDir requires a named HAR file")?;
                ensure!(
                    !file
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .ends_with(".zip"),
                    "resourcesDir is not compatible with ZIP"
                );
                let dir = std::path::absolute(dir)?;
                if !dir.try_exists()? {
                    fs::create_dir(&dir)?;
                }
                let dir = dir.canonicalize()?;
                ensure!(
                    dir.is_dir()
                        && dir.starts_with(
                            std::path::absolute(file)?
                                .parent()
                                .context("missing parent")?
                                .canonicalize()?
                        ),
                    "HAR resources must stay next to or below the archive"
                );
                Some(dir)
            } else {
                None
            }
        } else {
            None
        };
        let owner = Controller::cli(self.controller.as_deref())?;
        let base64 = p["base64"] == true;
        let json_text = action == "eval" && p["format"] == "json";
        let raw = self.raw || p["raw"] == true;
        ensure!(!raw || !self.json, "choose --raw or --json");
        let mut out = if action == "install" {
            super::install::workspace(&p)?
        } else if action == "install-browser" {
            Box::pin(super::install::browsers(&home, &p)).await?
        } else if action == "delete-data" {
            super::profile::delete_data(&home, &owner, p)?
        } else if action == "devices" {
            super::profile::device_info(&p)?
        } else if action == "run-code" {
            let root = p
                .get("browserRoot")
                .map(|value| {
                    value
                        .as_str()
                        .map(PathBuf::from)
                        .context("expected --browser-root directory")
                })
                .transpose()?;
            let mut client = ipc::ScriptClient::for_session(&p, owner, root)?;
            let mut info = client.execute(&home, json!({"action":"info"})).await?;
            client.browser_id = info["browserId"].as_str().map(String::from);
            let code = p["code"]
                .as_str()
                .context("run-code needs a page function")?;
            let mut program = crate::script::Script::named(
                format!(
                    "const initial=await browser.info();return await ({code}\n)(browser.page(initial.selected),args)"
                ),
                p["arg"].clone(),
                vec!["browser"],
                0,
                source.as_deref(),
            )?;
            let mut calls = 0usize;
            loop {
                match program.next().await {
                    crate::script::Event::Done(result) => {
                        info["result"] = client.finish(result).await?;
                        info["calls"] = json!(calls);
                        break info;
                    }
                    crate::script::Event::Call(call) => {
                        calls += 1;
                        let response = client.execute(&home, call.args).await;
                        let _ = call
                            .reply
                            .send(response.map_err(|e| json!({"error":format!("{e:#}")})));
                    }
                }
            }
        } else {
            ipc::call(&home, p, &owner).await?
        };
        let path = path.or_else(|| {
            (action == "video-stop")
                .then(|| out["videoFilename"].as_str().map(PathBuf::from))
                .flatten()
        });
        if matches!(action.as_str(), "har-stop" | "har-save")
            && let Some(path) = path.as_deref()
        {
            attachments(&mut out, path, resources.as_deref())?;
        }
        publish_result(&mut out, path.as_deref(), &action, base64, auto, json_text)?;
        if action.starts_with("credentials-") {
            super::redact_fixtures(&mut out["result"]);
        }
        if raw {
            let value = out.get("result").unwrap_or(&out);
            if let Some(text) = value.as_str() {
                println!("{text}");
            } else {
                println!("{value}");
            }
            return Ok(Value::Null);
        }
        out["status"] = json!("ok");
        Ok(out)
    }
}
