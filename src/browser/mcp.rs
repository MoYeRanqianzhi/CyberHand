//! Browser MCP is an explicit capability of one stdio server. Neither an
//! MCP argument nor a page can turn the default screenshot server into a
//! browser controller. Each identified conversation owns its own pool keys.
use super::{Access, Controller, Pool};
use crate::{
    agent,
    config::FileAccess,
    script::{Event, Script},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{io::Read, path::PathBuf, rc::Rc, time::Duration};
mod codegen;
pub(crate) mod environment;
mod init;
mod inputs;
pub(super) use init::Pages;
mod output;
mod remote;
mod settings;
mod shared;
mod startup;
use settings::{Images, Settings};
pub(crate) use startup::Transport;

#[derive(Default, clap::Args)]
pub(crate) struct Options {
    /// Enable browser tools, optionally selecting a default engine or channel.
    #[arg(long,num_args=0..=1,value_name="ENGINE",value_parser=super::CHANNELS)]
    pub browser: Option<Option<String>>,
    #[command(flatten)]
    startup: startup::Startup,
    #[command(flatten)]
    tools: Tools,
    /// Permit browser files only within this existing directory.
    #[arg(long, requires = "browser", value_name = "DIRECTORY")]
    browser_root: Option<PathBuf>,
    /// Ignore MCP client workspace roots and use the host's directory.
    #[arg(long, requires = "browser")]
    ignore_roots: bool,
    /// Grant full host file access and file: navigation in locally launched browsers.
    #[arg(long, requires = "browser", conflicts_with = "browser_root")]
    allow_unrestricted_file_access: bool,
    /// Settings name from browser.jsonc for new isolated browsers.
    #[arg(long, requires = "browser", value_name = "NAME")]
    browser_preset: Option<String>,
    /// Default device for isolated browser sessions.
    #[arg(long = "device", requires = "browser", value_name = "NAME")]
    device: Option<String>,
    /// Use a Pixel 10 on Chromium or an iPhone 17 on WebKit.
    #[arg(long = "mobile", requires = "browser", conflicts_with = "device")]
    mobile: bool,
    /// Set the default CSS viewport after applying a device.
    #[arg(long, requires = "browser", value_name = "WIDTHxHEIGHT", value_parser = super::command::viewport_size)]
    viewport_size: Option<Value>,
    /// Print a private annotation link to host stderr instead of opening a window.
    #[arg(long, requires = "browser")]
    browser_review_stdio: bool,
    /// Include reusable action code in browser results. Defaults to TypeScript.
    #[arg(long, requires = "browser", value_enum)]
    codegen: Option<codegen::Language>,
    #[command(flatten)]
    settings: Settings,
    #[command(flatten)]
    output: output::OutputOptions,
}

// One definition drives both discovery and the closed input boundary.
// Required fields precede optional fields. A common set of stable IDs
// allows callers to pin a particular session, browser and tab.
type Spec = (&'static str, &'static str, &'static str, &'static str);
const TOOLS: &[Spec] = &[
    (
        "open",
        "Start a new isolated browser",
        "",
        "url browser preset headed webmcp device mobile viewport artifactsDir downloadsPath tracesDir",
    ),
    (
        "attach",
        "Request tab approval in the installed browser extension or use a host preset for Chromium CDP or existing WebKit Web Inspector pages",
        "",
        "browser extension preset noDefaults slowMo artifactsDir downloadsPath tracesDir",
    ),
    (
        "connect",
        "Connect to a Playwright server granted by a host preset. For an isolated server, create a context before opening tabs.",
        "preset",
        "browser slowMo launchOptions",
    ),
    ("sessions", "List this conversation's browsers", "", ""),
    (
        "launch_server",
        "Launch a local Playwright endpoint for private client contexts. Keep the returned address private and close it with browser_server_close.",
        "",
        "browser preset headed",
    ),
    (
        "bind",
        "Publish new isolated contexts or, with an authorized preset, share existing pages. The endpoint grants control. Keep it private.",
        "title",
        "isolated",
    ),
    (
        "unbind",
        "Disconnect clients without closing the host browser",
        "",
        "",
    ),
    (
        "server_status",
        "Check whether a browser has an active endpoint without disclosing its address",
        "",
        "",
    ),
    (
        "server_close",
        "Close a launched browser server and disconnect clients",
        "",
        "",
    ),
    (
        "devices",
        "List device names or read one device's settings without launching a browser",
        "",
        "name",
    ),
    (
        "clock",
        "Control time in the selected browser context. Use Unix milliseconds or ISO dates for time, milliseconds or HH:MM:SS for ticks.",
        "operation",
        "time ticks",
    ),
    (
        "coverage_start",
        "Collect JavaScript or CSS execution coverage on the selected tab",
        "kind",
        "reportAnonymousScripts resetOnNavigation",
    ),
    (
        "coverage_stop",
        "Return JavaScript function counts or CSS source ranges",
        "kind",
        "filename",
    ),
    (
        "annotate",
        "Ask the user to annotate a frozen page and return the annotated PNG, accessibility tree and notes",
        "",
        "",
    ),
    (
        "debug_status",
        "Inspect the current browser's script pause or pending breakpoint",
        "",
        "",
    ),
    (
        "resume",
        "Continue a paused script, step to the next action or run to file:line",
        "",
        "step location pauseId",
    ),
    (
        "start_video",
        "Record this tab to WebM (VP9) or MP4 (AV1)",
        "",
        "filename size fps cursor",
    ),
    (
        "stop_video",
        "Stop recording and return the movie",
        "",
        "filename",
    ),
    (
        "video_chapter",
        "Show a chapter card over a blurred backdrop",
        "title",
        "description duration",
    ),
    (
        "video_show_actions",
        "Annotate interactions and pointer positions",
        "",
        "position duration cursor style",
    ),
    ("video_hide_actions", "Remove action decorations", "", ""),
    (
        "start_tracing",
        "Start a trace of actions in this browser context",
        "",
        "name title screenshots snapshots ariaSnapshots screenSnapshots live coverage",
    ),
    (
        "stop_tracing",
        "Export the active trace as a ZIP with an offline viewer",
        "",
        "filename discard",
    ),
    (
        "start_tracing_chunk",
        "Start a new trace chunk, discarding an unsaved chunk",
        "",
        "name title",
    ),
    (
        "stop_tracing_chunk",
        "Export this trace chunk without ending tracing",
        "",
        "filename discard",
    ),
    (
        "tracing_group",
        "Group subsequent trace actions",
        "name",
        "",
    ),
    (
        "tracing_group_end",
        "Finish the most recent trace group",
        "",
        "",
    ),
    (
        "show_recorder",
        "Open an inspector window for this context. Set options.mode to recording or inspecting",
        "",
        "context options",
    ),
    (
        "close_recorder",
        "Close the inspector window of a native browser context",
        "",
        "context",
    ),
    (
        "start_recording",
        "Record this tab, or set contextWide for a multi-page program without a window",
        "",
        "context contextWide options",
    ),
    (
        "stop_recording",
        "Return the page function or context program and required input names",
        "",
        "filename context contextWide",
    ),
    (
        "read_recording",
        "Review actions without stopping the recording",
        "",
        "context contextWide",
    ),
    (
        "event_cursor",
        "Remember this position before triggering an event",
        "",
        "",
    ),
    (
        "events",
        "Read browser events since a position without consuming them",
        "after",
        "limit event waitMs",
    ),
    (
        "wait_for_event",
        "Wait for one event on a specific tab",
        "event",
        "after",
    ),
    ("downloads", "List this tab's private downloads", "", ""),
    ("download", "Wait for a download to finish", "id", ""),
    (
        "download_read",
        "Read a bounded Base64 chunk of this tab's download",
        "id offset",
        "length",
    ),
    (
        "download_save",
        "Save a completed download within the browser workspace",
        "id filename",
        "",
    ),
    ("download_cancel", "Cancel a transfer in progress", "id", ""),
    (
        "download_delete",
        "Discard a private downloaded copy",
        "id",
        "",
    ),
    (
        "close",
        "Close this browser or disconnect from an approved extension",
        "",
        "",
    ),
    ("navigate", "Navigate to an HTTP URL", "url", "waitUntil"),
    ("navigate_back", "Navigate back", "", ""),
    ("navigate_forward", "Navigate forward", "", ""),
    ("reload", "Reload the current page", "", ""),
    (
        "context_new",
        "Create a named isolated context. Enable reuse to check out this browser's private slot.",
        "name",
        "options reuse",
    ),
    (
        "context_close",
        "Close a named context. Enable release to return an active checkout for isolated reuse.",
        "name",
        "release reason",
    ),
    (
        "tabs",
        "List, select, create or close a tab",
        "action",
        "index url isolatedContext background",
    ),
    ("get_config", "Inspect non-secret browser settings", "", ""),
    (
        "snapshot",
        "Observe the native accessibility tree or a portable ARIA tree in YAML or JSON. Use mode ai for live refs and child frames.",
        "",
        "target filename depth boxes interactive since format mode",
    ),
    (
        "find",
        "Find elements by text or regular expression",
        "",
        "text regex maxResults filename",
    ),
    (
        "click",
        "Click a ref or selector",
        "target",
        "element doubleClick button modifiers position scroll trial",
    ),
    (
        "hover",
        "Hover over an element",
        "target",
        "element modifiers position scroll trial",
    ),
    (
        "scroll_into_view",
        "Reveal a stable element without clicking it",
        "target",
        "element",
    ),
    (
        "drag",
        "Drag from one element to another",
        "startTarget endTarget",
        "startElement endElement sourcePosition targetPosition scroll trial steps",
    ),
    (
        "drop",
        "Drop approved files or typed data on an element",
        "target",
        "element paths data position",
    ),
    (
        "type",
        "Fill a field or type sequentially",
        "target text",
        "element submit slowly",
    ),
    (
        "fill_form",
        "Fill a sequence of labeled fields",
        "fields",
        "",
    ),
    ("press_key", "Press a key or chord", "key", ""),
    (
        "select_option",
        "Choose options by value or label",
        "target values",
        "element",
    ),
    (
        "file_upload",
        "Set the pending file selection or supply an input target",
        "",
        "paths target",
    ),
    (
        "handle_dialog",
        "Accept or dismiss the active JavaScript dialog",
        "accept",
        "promptText",
    ),
    (
        "wait_for",
        "Wait for text to appear or disappear, or a duration in seconds",
        "",
        "time text textGone",
    ),
    (
        "wait_for_load_state",
        "Wait for the current document to reach commit, domcontentloaded, load or networkidle",
        "",
        "state frameId",
    ),
    (
        "wait_for_network_idle",
        "Wait for a fresh quiet interval after current requests finish. idleTime defaults to 500 ms",
        "",
        "idleTime frameId",
    ),
    (
        "evaluate",
        "Run a function inside the selected document",
        "function",
        "target element filename format",
    ),
    (
        "run_code_unsafe",
        "Run a page function in the embedded interpreter. No shell or Node APIs.",
        "",
        "code filename args",
    ),
    (
        "run",
        "Run an async automation script in the embedded interpreter",
        "code",
        "args",
    ),
    (
        "resize",
        "Resize the viewport in CSS pixels",
        "width height",
        "",
    ),
    (
        "emulate_media",
        "Set media emulation",
        "",
        "colorScheme reducedMotion forcedColors contrast media",
    ),
    (
        "take_screenshot",
        "Capture the page or a selected element",
        "",
        "target element type filename fullPage scale omitBackground quality clip animations caret mask maskColor style",
    ),
    (
        "pdf_save",
        "Print the page to PDF",
        "",
        "filename landscape printBackground format width height margin scale preferCSSPageSize displayHeaderFooter headerTemplate footerTemplate omitBackground pageRanges tagged outline",
    ),
    (
        "console_messages",
        "Read retained console messages",
        "",
        "level all clear filename",
    ),
    (
        "network_requests",
        "List numbered network requests",
        "",
        "static filter all clear filename",
    ),
    (
        "network_request",
        "Read a single request and response or a selected part",
        "index",
        "part filename",
    ),
    (
        "network_state_set",
        "Switch the current context online or offline. Use tab for one Chromium page.",
        "state",
        "latency download upload contextWide",
    ),
    (
        "route",
        "Mock, abort, redirect or modify matching requests",
        "pattern",
        "resourceType abort status body bodyFile contentType headers removeHeaders allowOrigin upstream times",
    ),
    (
        "route_list",
        "Inspect the installed network rules and hit counts",
        "",
        "",
    ),
    ("unroute", "Remove one pattern or all routes", "", "pattern"),
    ("cookie_clear", "Clear cookies from this context", "", ""),
    (
        "cookie_delete",
        "Delete matching cookies",
        "name",
        "domain path",
    ),
    ("cookie_get", "Read a named cookie", "name", ""),
    ("cookie_list", "List cookies", "", "domain path"),
    (
        "cookie_set",
        "Set a cookie in this context",
        "name value",
        "domain path expires httpOnly secure sameSite",
    ),
    (
        "localstorage_clear",
        "Clear this origin's local storage",
        "",
        "",
    ),
    ("localstorage_delete", "Delete a local value", "key", ""),
    ("localstorage_get", "Read a local value", "key", ""),
    ("localstorage_list", "Read local storage", "", ""),
    ("localstorage_set", "Set a local value", "key value", ""),
    (
        "sessionstorage_clear",
        "Clear this tab's session storage",
        "",
        "",
    ),
    ("sessionstorage_delete", "Delete a session value", "key", ""),
    ("sessionstorage_get", "Read a session value", "key", ""),
    ("sessionstorage_list", "Read session storage", "", ""),
    ("sessionstorage_set", "Set a session value", "key value", ""),
    (
        "set_storage_state",
        "Restore a storage state file",
        "filename",
        "",
    ),
    (
        "storage_state",
        "Export cookies and storage",
        "",
        "filename indexedDB opfs sessionStorage credentials",
    ),
    (
        "credentials",
        "Manage synthetic WebAuthn fixtures in an isolated test browser. Returns public fields only.",
        "operation",
        "rpId id",
    ),
    (
        "highlight",
        "Highlight the selected node",
        "target",
        "element style",
    ),
    (
        "hide_highlight",
        "Remove the highlight",
        "",
        "element target",
    ),
    (
        "mouse_click_xy",
        "Click a point in CSS pixels",
        "x y",
        "button clickCount delay",
    ),
    ("mouse_down", "Hold a mouse button", "", "button"),
    (
        "mouse_drag_xy",
        "Drag between two points",
        "startX startY endX endY",
        "",
    ),
    ("mouse_move_xy", "Move the pointer to a point", "x y", ""),
    ("mouse_up", "Release a mouse button", "", "button"),
    ("mouse_wheel", "Scroll at the pointer", "deltaX deltaY", ""),
    (
        "generate_locator",
        "Find a durable locator for a snapshot ref",
        "target",
        "element",
    ),
    (
        "verify_element_visible",
        "Check visibility by role and name",
        "role accessibleName",
        "",
    ),
    ("verify_text_visible", "Check visible text", "text", ""),
    (
        "verify_list_visible",
        "Verify visible items in the selected list",
        "target items",
        "element",
    ),
    (
        "verify_value",
        "Verify the current form value",
        "type target value",
        "element",
    ),
    (
        "webmcp_list",
        "Discover untrusted tools registered by the page",
        "",
        "frame",
    ),
    (
        "webmcp_call",
        "Invoke an explicitly named page tool",
        "name",
        "toolId params frame",
    ),
    (
        "har_start",
        "Record HTTP requests across tabs in one browser context",
        "",
        "context content mode urlFilter omitContent",
    ),
    (
        "har_stop",
        "Export a HAR archive",
        "",
        "filename filter omitContent context content resourcesDir",
    ),
    (
        "har_save",
        "Export the current page's request journal as a HAR file or ZIP archive",
        "",
        "filename filter omitContent content mode urlFilter resourcesDir",
    ),
    (
        "route_from_har",
        "Replay HTTP responses from a HAR file or ZIP archive",
        "filename",
        "notFound pattern url context contextWide",
    ),
];

fn property(key: &str) -> Value {
    match key {
        "viewport" => {
            json!({"type":"object","additionalProperties":false,"required":["width","height"],
            "properties":{"width":{"type":"integer","minimum":1,"maximum":16384},"height":{"type":"integer","minimum":1,"maximum":16384}}})
        }
        "target" | "startTarget" | "endTarget" => {
            json!({"type":"string","description":"Use a current snapshot ref, CSS selector or getByRole locator."})
        }
        "session" => {
            json!({"type":"string","description":"Browser name within this conversation."})
        }
        "tab" => json!({"type":"string","description":"Stable tab ID, independent of selection."}),
        "timeout" | "idleTime" | "steps" | "clickCount" | "delay" | "times" | "maxResults"
        | "status" | "index" | "limit" | "after" | "waitMs" | "depth" | "width" | "height"
        | "duration" | "fps" | "offset" | "length" | "quality" => {
            json!({"type":"integer","minimum":0})
        }
        "time" | "latency" | "download" | "upload" | "x" | "y" | "startX" | "startY" | "endX"
        | "slowMo" | "endY" | "deltaX" | "deltaY" | "expires" => json!({"type":"number"}),
        "all"
        | "noDefaults"
        | "mobile"
        | "isolated"
        | "contextWide"
        | "clear"
        | "static"
        | "accept"
        | "reuse"
        | "release"
        | "headed"
        | "webmcp"
        | "fullPage"
        | "omitBackground"
        | "trial"
        | "doubleClick"
        | "slowly"
        | "submit"
        | "interactive"
        | "boxes"
        | "indexedDB"
        | "opfs"
        | "credentials"
        | "sessionStorage"
        | "httpOnly"
        | "secure"
        | "landscape"
        | "printBackground"
        | "omitContent"
        | "screenshots"
        | "snapshots"
        | "live"
        | "discard"
        | "ariaSnapshots"
        | "screenSnapshots"
        | "coverage"
        | "step"
        | "reportAnonymousScripts"
        | "background"
        | "resetOnNavigation" => json!({"type":"boolean"}),
        "paths" | "items" | "values" | "modifiers" | "headers" | "mask" => {
            json!({"type":"array","items":{"type":"string"}})
        }
        "fields" => {
            json!({"type":"array","items":{"type":"object","required":["type","target","value"],"properties":{"type":{"type":"string"},"name":{"type":"string"},"target":{"type":"string"},"value":{"type":"string"}}}})
        }
        "data" | "args" | "params" | "options" | "size" | "clip" | "margin" => {
            json!({"type":"object"})
        }
        _ => json!({"type":"string"}),
    }
}
const COMMON: &str = "session browserId tab timeout";
fn properties(spec: &Spec) -> serde_json::Map<String, Value> {
    [COMMON, spec.2, spec.3]
        .into_iter()
        .flat_map(str::split_whitespace)
        .map(|k| {
            (
                k.to_owned(),
                match (spec.0, k) {
                    ("click"|"hover"|"drag", "scroll")=>json!({"type":"string","enum":["auto","none"],"description":"Use none to keep the page and scroll containers in place."}),
                    ("click"|"hover"|"drag"|"drop","position"|"sourcePosition"|"targetPosition")=>json!({
                        "type":"object","additionalProperties":false,"required":["x","y"],
                        "properties":{"x":{"type":"number"},"y":{"type":"number"}}
                    }),
                    ("pdf_save","width"|"height")=>json!({"type":["string","number"]}),
                    ("pdf_save","scale")=>json!({"type":"number"}),
                    ("pdf_save","preferCSSPageSize"|"displayHeaderFooter"|"tagged"|"outline")=>json!({"type":"boolean"}),
                    ("take_screenshot","type")=>json!({"type":"string","enum":["png","jpeg","webp"]}),
                    ("take_screenshot","scale")=>json!({"type":"string","enum":["css","device"]}),
                    ("take_screenshot","animations")=>json!({"type":"string","enum":["allow","disabled"]}),
                    ("take_screenshot","caret")=>json!({"type":"string","enum":["hide","initial"]}),
                    ("snapshot","format")=>json!({"type":"string","enum":["native","yaml","json"]}),
                    ("snapshot","mode")=>json!({"type":"string","enum":["default","ai"]}),
                    ("route_from_har","notFound")=>json!({"type":"string","enum":["abort","fallback"]}),
                    ("har_start"|"har_save","mode")=>json!({"type":"string","enum":["full","minimal"]}),
                    ("har_start"|"har_save"|"har_stop","content")=>json!({"type":"string","enum":["embed","attach","omit"]}),
                    ("connect","launchOptions")=>json!({"type":"object","additionalProperties":false,
                        "properties":{"headless":{"type":"boolean"},"channel":{"type":"string","enum":super::CHANNELS},
                        "timeout":{"type":"integer","minimum":0},"slowMo":{"type":"number","minimum":0}}}),
                    ("open"|"connect"|"launch_server","browser")=>json!({"type":"string","enum":super::CHANNELS}),
                    ("attach","browser")=>json!({"type":"string","enum":super::CHANNELS.into_iter().filter(|s|*s!="firefox").collect::<Vec<_>>()}),
                    ("credentials", "operation") => json!({"type":"string","enum":["install","create","get","delete"]}),
                    ("clock", "operation") => json!({"type":"string","enum":["install","pauseAt","resume","setFixedTime","setSystemTime","runFor","fastForward","status","reset"]}),
                    ("clock", "time" | "ticks") => json!({"type":["number","string"]}),
                    ("coverage_start" | "coverage_stop", "kind") => {
                        json!({"type":"string","enum":["js","css"]})
                    }
                    ("start_recording","options") => json!({"type":"object","additionalProperties":false,
                        "properties":{"language":{"type":"string"},"testIdAttributeName":{"type":"string"},
                        "device":{"type":"string"},"launchOptions":{"type":"object"},
                        "contextOptions":{"type":"object"}}}),
                    ("show_recorder","options") => json!({"type":"object","additionalProperties":false,
                        "properties":{"mode":{"type":"string","enum":["recording","inspecting","idle",
                            "assertingVisibility","assertingText","assertingValue","assertingSnapshot"]},
                        "language":{"type":"string"},"testIdAttributeName":{"type":"string"},
                        "device":{"type":"string"},"launchOptions":{"type":"object"},
                        "contextOptions":{"type":"object"},
                        "pauseOnNextStatement":{"type":"boolean"},"omitCallTracking":{"type":"boolean"}}}),
                    ("start_video", "cursor") => json!({"type":"boolean"}),
                    ("video_show_actions", "style") => json!({"type":"object"}),
                    _ => property(k),
                },
            )
        })
        .collect()
}

// A capability list limits the MCP surface shown to a model. It is
// independent of browser scripts and the host's network/file policies.
#[derive(PartialEq, Clone, Copy, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Capability {
    Core,
    Config,
    Network,
    Storage,
    Pdf,
    Vision,
    Devtools,
    Testing,
}

#[derive(Default, Clone, clap::Args)]
pub(crate) struct Tools {
    /// List core browser tools plus these comma-separated groups. Omit for the full catalog.
    #[arg(
        long,
        requires = "browser",
        value_enum,
        value_delimiter = ',',
        value_name = "GROUPS"
    )]
    caps: Option<Vec<Capability>>,
    #[arg(long, requires = "browser", hide = true)]
    vision: bool,
    /// Disable collection and invocation of page-provided WebMCP tools.
    #[arg(long, requires = "browser")]
    no_webmcp: bool,
}

impl Tools {
    pub(crate) fn enabled(&self, name: &str) -> bool {
        use Capability::*;
        if name.starts_with("webmcp_") {
            return !self.no_webmcp;
        }
        let Some(caps) = &self.caps else { return true };
        let capability = match name {
            "get_config" | "devices" => Config,
            "network_state_set" | "route" | "route_list" | "unroute" | "route_from_har"
            | "har_start" | "har_stop" | "har_save" => Network,
            "storage_state" | "set_storage_state" | "credentials" => Storage,
            key if key.starts_with("cookie_")
                || key.starts_with("localstorage_")
                || key.starts_with("sessionstorage_") =>
            {
                Storage
            }
            "pdf_save" => Pdf,
            key if key.starts_with("mouse_") => Vision,
            "generate_locator" | "clock" => Testing,
            key if key.starts_with("verify_") => Testing,
            "bind"
            | "unbind"
            | "server_status"
            | "server_close"
            | "launch_server"
            | "debug_status"
            | "resume"
            | "annotate"
            | "highlight"
            | "hide_highlight"
            | "start_tracing"
            | "stop_tracing"
            | "start_tracing_chunk"
            | "stop_tracing_chunk"
            | "tracing_group"
            | "tracing_group_end"
            | "start_video"
            | "stop_video"
            | "video_chapter"
            | "video_show_actions"
            | "video_hide_actions"
            | "show_recorder"
            | "close_recorder"
            | "start_recording"
            | "stop_recording"
            | "read_recording"
            | "coverage_start"
            | "coverage_stop" => Devtools,
            _ => Core,
        };
        capability == Core || caps.contains(&capability)
    }

    pub(crate) fn catalog(&self) -> Vec<Value> {
        TOOLS.iter()
            .filter(|spec| self.enabled(spec.0))
            .map(|spec| {
                let name = spec.0;
                let mut props = properties(spec);
                if self.no_webmcp {
                    props.remove("webmcp");
                }
                let read = matches!(name, "snapshot" | "find" | "get_config" | "route_list" |
                    "sessions" | "devices" | "debug_status" | "server_status" | "webmcp_list" |
                    "generate_locator" | "annotate") || name.starts_with("verify_");
                json!({
                    "name": format!("browser_{name}"), "description": spec.1,
                    "inputSchema": {"type":"object","additionalProperties":false,
                        "properties":props,"required":spec.2.split_whitespace().collect::<Vec<_>>()},
                    "annotations":{"readOnlyHint":read && !spec.3.contains("filename"),"openWorldHint":true}
                })
            })
            .collect()
    }
}

pub(crate) fn catalog() -> Vec<Value> {
    Tools::default().catalog()
}

fn parse(name: &str, mut p: Value) -> Result<Value> {
    let spec = TOOLS
        .iter()
        .find(|s| s.0 == name)
        .context("unknown browser tool")?;
    let obj = p.as_object().context("expected browser arguments")?;
    ensure!(
        p["discard"] != true || p.get("filename").is_none(),
        "discard conflicts with a trace filename"
    );
    let schema = properties(spec);
    for (k, v) in obj {
        let prop = schema.get(k).context("unexpected browser tool argument")?;
        let valid = match prop["type"].as_str() {
            None if (name == "clock" && matches!(k.as_str(), "time" | "ticks"))
                || (name == "pdf_save" && matches!(k.as_str(), "width" | "height")) =>
            {
                v.is_string() || v.is_number()
            }
            Some("integer") => v.is_u64(),
            Some("number") => v.is_number(),
            Some("boolean") => v.is_boolean(),
            Some("array") => v.is_array(),
            Some("object") => v.is_object(),
            _ => v.is_string(),
        };
        ensure!(valid, "invalid type for {k}");
        if k == "browser"
            && let Some(values) = prop["enum"].as_array()
        {
            ensure!(values.contains(v), "unsupported browser for {name}");
        }
    }
    for key in spec.2.split_whitespace() {
        ensure!(obj.contains_key(key), "missing {key}");
    }
    let take =
        |p: &mut Value, key: &str| p.as_object_mut().unwrap().remove(key).unwrap_or_default();
    let mut action = name.replace('_', "-");
    match name {
        "snapshot" => {
            let format = take(&mut p, "format");
            if let Some(mode) = p.get("mode") {
                ensure!(
                    mode == "ai" || mode == "default",
                    "expected ai or default snapshot mode"
                );
            }
            let default = if p.get("mode").is_some() {
                "yaml"
            } else {
                "native"
            };
            action = match format.as_str().unwrap_or(default) {
                "native" => {
                    ensure!(p.get("mode").is_none(), "mode requires yaml or json");
                    "snapshot"
                }
                "yaml" => "aria-snapshot",
                "json" => "aria-snapshot-json",
                _ => bail!("expected native, yaml or json"),
            }
            .into();
            if action != "snapshot" {
                ensure!(
                    p.get("since").is_none() && p.get("interactive").is_none(),
                    "since and interactive require native snapshots"
                );
            }
        }
        "credentials" => {
            action = match take(&mut p, "operation").as_str() {
                Some("install") => "credentials-install",
                Some("create") => "credentials-create",
                Some("get") => "credentials-get",
                Some("delete") => "credentials-delete",
                _ => bail!("unknown virtual credential operation"),
            }
            .into()
        }
        "clock" => {
            let operation = take(&mut p, "operation");
            action = match operation.as_str() {
                Some("install") => "clock-install",
                Some("pauseAt") => "clock-pause-at",
                Some("resume") => "clock-resume",
                Some("setFixedTime") => "clock-set-fixed-time",
                Some("setSystemTime") => "clock-set-system-time",
                Some("runFor") => "clock-run-for",
                Some("fastForward") => "clock-fast-forward",
                Some("status") => "clock-status",
                Some("reset") => "clock-reset",
                _ => bail!("unknown clock operation"),
            }
            .into();
        }
        "sessions" => action = "list".into(),
        "tabs" => {
            let kind = take(&mut p, "action");
            let verb = kind.as_str().unwrap();
            ensure!(
                matches!(verb, "list" | "new" | "select" | "close"),
                "expected list, new, select or close"
            );
            if verb == "select" {
                ensure!(
                    p["index"].is_number() || p["tab"].is_string(),
                    "choose a tab"
                );
            }
            if let Some(context) = p.get("isolatedContext") {
                p["context"] = context.clone();
            }
            action = format!("tab-{verb}");
        }
        "navigate" => action = "goto".into(),
        "start_video" => action = "video-start".into(),
        "stop_video" => action = "video-stop".into(),
        "start_tracing" => {
            action = "tracing-start".into();
            let obj = p.as_object_mut().unwrap();
            obj.entry("screenshots").or_insert(json!(true));
            obj.entry("snapshots").or_insert(json!(true));
        }
        "stop_tracing" => action = "tracing-stop".into(),
        "start_tracing_chunk" => action = "tracing-start-chunk".into(),
        "stop_tracing_chunk" => action = "tracing-stop-chunk".into(),
        "start_recording" => action = "recording-start".into(),
        "stop_recording" => action = "recording-stop".into(),
        "read_recording" => action = "recording-read".into(),
        "navigate_back" => action = "go-back".into(),
        "navigate_forward" => action = "go-forward".into(),
        "type" => {
            if p["slowly"] == true {
                p["delay"] = json!(40);
            } else {
                action = "fill".into()
            }
        }
        "scroll_into_view" => action = "scroll".into(),
        "click" if p["doubleClick"] == true => action = "dblclick".into(),
        "drag" => {
            p["target"] = take(&mut p, "startTarget");
            p["to"] = take(&mut p, "endTarget");
        }
        "drop" | "file_upload" => {
            if name == "file_upload" {
                action = "upload".into();
            }
            if let Some(paths) = p.get("paths") {
                p["files"] = paths.clone();
            } else if name == "file_upload" {
                ensure!(
                    p.get("target").is_none(),
                    "use an empty paths array to clear an input"
                );
                action = "cancel-file-chooser".into();
            }
        }
        "handle_dialog" => {
            action = if p["accept"] == true {
                "dialog-accept"
            } else {
                "dialog-dismiss"
            }
            .into();
            if let Some(v) = p.get("promptText") {
                p["text"] = v.clone();
            }
        }
        "find" => {
            ensure!(
                p["regex"].is_string() != p["text"].is_string(),
                "specify text or regex"
            );
            if p["regex"].is_string() {
                p["query"] = take(&mut p, "regex");
                p["regex"] = json!(true);
            } else {
                p["query"] = take(&mut p, "text");
            }
        }
        "wait_for" => {
            ensure!(
                ["time", "text", "textGone"]
                    .iter()
                    .any(|k| p.get(k).is_some()),
                "provide time, text or textGone"
            );
            if let Some(s) = p["time"].as_f64() {
                ensure!(
                    (0.0..=300.).contains(&s),
                    "time must be between 0 and 300 seconds"
                );
                p["ms"] = json!((s * 1000.) as u64);
            }
        }
        "press_key" => action = "press".into(),
        "evaluate" => {
            action = "eval".into();
            let function = take(&mut p, "function");
            // Formatting must happen in the page before protocol JSON
            // serialization loses type information (e.g. Map and BigInt).
            let format = match p["format"].as_str().unwrap_or("default") {
                "string" => "return String(result)",
                "json" => "return JSON.stringify(result)",
                "default" => {
                    "try { const data = JSON.stringify(result); if (data !== undefined) return JSON.parse(data) } catch {} return String(result)"
                }
                _ => anyhow::bail!("expected json, string or default"),
            };
            let code = function.as_str().unwrap();
            let arg = if p.get("target").is_some() {
                "element"
            } else {
                ""
            };
            p["code"] = json!(format!(
                "async (element)=>{{const result=await ({code}\n)({arg}); {format}}}"
            ));
            p["function"] = json!(true);
        }
        "select_option" => action = "select".into(),
        "take_screenshot" => {
            action = "screenshot".into();
            if p.get("type").is_none()
                && let Some(name) = p["filename"].as_str()
            {
                let ext = name
                    .rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                p["type"] = json!(match ext.as_str() {
                    "jpg" | "jpeg" => "jpeg",
                    "webp" => "webp",
                    _ => "png",
                });
            }
        }
        "mouse_click_xy" | "mouse_move_xy" | "mouse_up" | "mouse_down" | "mouse_wheel"
        | "mouse_drag_xy" => {
            action = match name {
                "mouse_wheel" => {
                    p["dx"] = take(&mut p, "deltaX");
                    p["dy"] = take(&mut p, "deltaY");
                    "mousewheel"
                }
                "mouse_drag_xy" => {
                    for (k, v) in [
                        ("startX", "x"),
                        ("startY", "y"),
                        ("endX", "toX"),
                        ("endY", "toY"),
                    ] {
                        p[v] = take(&mut p, k);
                    }
                    "drag"
                }
                "mouse_click_xy" => "click",
                "mouse_move_xy" => "mousemove",
                "mouse_up" => "mouseup",
                _ => "mousedown",
            }
            .into();
        }
        "pdf_save" => action = "pdf".into(),
        "console_messages" => action = "console".into(),
        "network_requests" => action = "requests".into(),
        "network_request" => {
            action = take(&mut p, "part")
                .as_str()
                .unwrap_or("request")
                .to_owned()
        }
        "storage_state" => action = "state-save".into(),
        "set_storage_state" => action = "state-load".into(),
        "verify_element_visible" | "verify_text_visible" => {
            // Verification asks whether any match is visible. Filter
            // before choosing one so a hidden duplicate cannot mask it.
            let selector = if name == "verify_element_visible" {
                json!({"by":"role","value":p["role"],"options":{"name":p["accessibleName"]}})
            } else {
                json!({"by":"text","value":p["text"]})
            };
            p["target"] =
                json!([selector,{"by":"filter","value":{"visible":true}},{"by":"nth","value":0}]);
        }
        _ => {}
    }
    if name == "network_request" {
        ensure!(
            matches!(
                action.as_str(),
                "request"
                    | "request-body"
                    | "request-headers"
                    | "response-body"
                    | "response-headers"
            ),
            "unknown network request part"
        );
    }
    p["action"] = json!(action);
    Ok(p)
}

// A test owns its pool until teardown. Its browser cannot be replaced,
// published or accessed through another name, including by nested JS.
#[derive(Clone)]
struct Fixture {
    session: String,
    instance: String,
}

#[derive(Clone)]
pub(crate) struct Gateway {
    shared: Option<Rc<shared::Member>>,
    init: Option<Rc<init::Program>>,
    hook_run: std::cell::Cell<Option<uuid::Uuid>>,
    fixture: Option<Fixture>,
    // Each in-flight tool owns its cleanup identity. The shared pool
    // outlives that tool and can also contain a paused test worker.
    run: std::cell::Cell<Option<uuid::Uuid>>,
    // Direct mouse down/up calls span tool invocations. Keep a stable
    // owner for that input, distinct from any paused fixture script.
    direct_input: std::cell::Cell<uuid::Uuid>,
    pub(crate) tools: Tools,
    language: codegen::Language,
    settings: Rc<Settings>,
    output: Rc<output::Output>,
    review_stdio: bool,
    pool: Pool,
    home: PathBuf,
    root: Option<PathBuf>,
    files: FileAccess,
    ignore_roots: bool,
    preset: Option<String>,
    device: Option<String>,
    mobile: bool,
    viewport: Option<Value>,
    engine: Option<String>,
    session: Option<String>,
}

impl Gateway {
    pub fn new(home: PathBuf, options: Options) -> Result<Self> {
        Self::with_transport(home, options, &mut Transport::default())
    }

    pub fn with_transport(
        home: PathBuf,
        mut options: Options,
        transport: &mut Transport,
    ) -> Result<Self> {
        let launch = options.load(transport)?;
        // The directory and access mode come exclusively from this
        // server's startup configuration, never a client's tool arguments.
        let (root, files) = if options.allow_unrestricted_file_access {
            ensure!(
                options.browser_root.is_none(),
                "choose --browser-root or unrestricted file access"
            );
            (Some(std::env::current_dir()?), FileAccess::Full)
        } else {
            (options.browser_root, FileAccess::Workspace)
        };
        let root = super::workspace(root)?;
        if let Some(device) = &options.device {
            ensure!(
                cyberhand_computer_use::browser::devices().contains_key(device),
                "unknown device"
            );
        }
        Ok(Self {
            shared: options.startup.shared_browser_context.then(Rc::default),
            init: init::Program::load(&options.startup.init_page)?,
            hook_run: Default::default(),
            tools: options.tools,
            review_stdio: options.browser_review_stdio,
            pool: Pool::with_defaults(launch),
            engine: options.browser.clone().flatten(),
            session: options.startup.session_name,
            fixture: None,
            run: Default::default(),
            direct_input: std::cell::Cell::new(uuid::Uuid::new_v4()),
            language: if options.browser.is_some() {
                codegen::Language::configured(options.codegen)
            } else {
                codegen::Language::None
            },
            settings: Rc::new(options.settings),
            output: Rc::new(output::Output::new(&home, root.as_deref(), options.output)?),
            home,
            root,
            files,
            ignore_roots: options.ignore_roots,
            preset: options.browser_preset,
            device: options.device,
            mobile: options.mobile,
            viewport: options.viewport_size,
        })
    }
    pub fn requests_roots(&self) -> bool {
        !self.ignore_roots && self.root.is_some()
    }

    // The first usable client root is a working directory, never a
    // source of permissions. Resolve it once per connection. A peer's
    // directory cannot move an upload, script or capture outside the
    // host grant, nor redirect a host-supplied init module or output dir.
    pub fn select_root(&mut self, roots: &Value) {
        let Some(host) = self.root.as_deref() else {
            return;
        };
        let Some(entries) = roots.as_array() else {
            return;
        };
        let candidate = entries.iter().take(64).find_map(|entry| {
            let url = reqwest::Url::parse(entry["uri"].as_str()?).ok()?;
            if url.scheme() != "file" || url.host().is_some() {
                return None;
            }
            let dir = url.to_file_path().ok()?;
            // A UNC path can point at a network share even when its
            // URL had an empty authority. Reject it before querying disk.
            #[cfg(windows)]
            if !matches!(dir.components().next(), Some(std::path::Component::Prefix(p))
                if matches!(p.kind(), std::path::Prefix::Disk(_)))
            {
                return None;
            }
            if !dir.is_absolute() || dir.parent().is_none() {
                return None;
            }
            let dir = dir.canonicalize().ok()?;
            if self.files == FileAccess::Workspace && !dir.starts_with(host) {
                return None;
            }
            dir.is_dir().then_some(dir)
        });
        if let Some(root) = candidate {
            self.output = Rc::new(self.output.for_root(&root));
            self.root = Some(root);
        }
    }

    // Only a host-selected shared default slot can span connections.
    // All other names, input IDs and file ledgers are transport-local.
    pub fn peer(&self) -> Self {
        Self {
            shared: self.shared.as_ref().map(|member| member.peer()),
            direct_input: std::cell::Cell::new(uuid::Uuid::new_v4()),
            pool: Pool::with_defaults(self.pool.3.clone()),
            output: Rc::new(self.output.peer()),
            ..self.clone()
        }
    }

    pub async fn for_test(
        home: PathBuf,
        root: PathBuf,
        pool: &Pool,
        owner: &Controller,
        page: &Value,
    ) -> Result<Self> {
        let session = page["session"]
            .as_str()
            .context("missing fixture session")?
            .to_owned();
        let instance = page["browserId"]
            .as_str()
            .context("missing fixture browser")?
            .to_owned();
        let tab = page["tab"].as_str().context("missing fixture tab")?;
        // Validate all three identifiers against the worker's own pool.
        // Selecting once lets subsequent tab switches take effect normally.
        let params =
            json!({"action":"tab-select","session":session,"browserId":instance,"tab":tab});
        Box::pin(pool.call(&home, owner, Access::Tool, params)).await?;
        Ok(Self {
            pool: pool.clone(),
            root: Some(root),
            fixture: Some(Fixture { session, instance }),
            ..Self::new(home, Options::default())?
        })
    }

    fn default_session(&self) -> &str {
        self.session.as_deref().unwrap_or("default")
    }

    pub async fn shutdown(&self) {
        if let Some(member) = &self.shared {
            member.leave(&self.pool, self.default_session()).await;
        }
        self.pool.shutdown().await;
    }
    pub async fn release(&self, owner: &Controller) {
        if let Some(run) = self.hook_run.get() {
            self.pool.release_sessions(owner, Some(run)).await;
            self.hook_run.set(None);
        }
        let run = Some(self.run.get().unwrap_or(self.direct_input.get()));
        if let Some(test) = &self.fixture {
            self.pool.release_run(owner, &test.session, run).await;
        } else {
            self.pool.release_sessions(owner, run).await;
        }
        // A cancellation during cleanup can re-enter release. Keep the
        // exact scope until every asynchronous release has completed.
        self.run.set(None);
    }
    pub async fn reap(&self) {
        if self.init.is_some() {
            self.retire_hooks().await
        }
        self.pool.reap().await;
        if let Some(member) = &self.shared {
            member.reap().await;
        }
    }
    pub async fn expire(&self) {
        let shared = self.shared.as_ref().and_then(|member| member.deadline());
        if let Some(at) = self.pool.deadline().into_iter().chain(shared).min() {
            tokio::time::sleep_until(at).await;
        } else {
            std::future::pending::<()>().await;
        }
    }

    // Explicit opens and the first implicit navigation use the same
    // defaults. A per-session device never changes another controller.
    fn defaults(&self, p: &mut Value) {
        if p.get("browser").is_none()
            && let Some(engine) = &self.engine
        {
            p["browser"] = json!(engine);
        }
        if p.get("viewport").is_none()
            && let Some(size) = &self.viewport
        {
            p["viewport"] = size.clone();
        }
        if p.get("preset").is_none()
            && let Some(preset) = &self.preset
        {
            p["preset"] = json!(preset);
        }
        if p.get("device").is_none() && p.get("mobile").is_none() {
            if let Some(device) = &self.device {
                p["device"] = json!(device);
            } else if self.mobile {
                p["mobile"] = json!(true);
            }
        }
    }

    // A browser name never grants filesystem access. Resolve input and
    // output names against the directory selected at server startup.
    async fn command(&self, owner: &Controller, mut p: Value) -> Result<Value> {
        let action = p["action"]
            .as_str()
            .context("expected browser action")?
            .to_owned();
        if self.tools.no_webmcp {
            ensure!(
                !action.starts_with("webmcp-") && p["_webmcp"] != true && p["webmcp"] != true,
                "WebMCP disabled by the host"
            );
        }
        self.settings.command(&action, &mut p);
        if let Some(test) = &self.fixture {
            super::ipc::test::check_action(&action, Access::Tool)?;
            ensure!(
                p.get("session").is_none_or(|name| name == &test.session)
                    && p.get("browserId").is_none_or(|id| id == &test.instance),
                "wrong or expired test browser"
            );
            p["session"] = json!(test.session);
            p["browserId"] = json!(test.instance);
        }
        let name = super::session_name(&p)?.to_owned();
        ensure!(
            self.root.is_some() || !agent::browser::needs_files(&p),
            "browser file access requires --browser-root"
        );
        if action == "open" || action == "launch-server" {
            self.defaults(&mut p);
        }
        if self.shared.is_some() {
            ensure!(
                action != "close-all",
                "a shared browser cannot be closed by a client"
            );
        }
        let member = self
            .shared
            .as_ref()
            .filter(|_| name == self.default_session());
        if let Some(member) = member {
            // This check also covers nested run calls. A peer cannot
            // replace the shared browser or publish it to a third party.
            ensure!(
                !matches!(
                    action.as_str(),
                    "close"
                        | "attach"
                        | "connect"
                        | "detach"
                        | "launch-server"
                        | "server-close"
                        | "server-kill"
                        | "bind"
                        | "unbind"
                ),
                "the shared browser is managed by the MCP host"
            );
            ensure!(
                action != "open" || p["preset"].as_str() == self.preset.as_deref(),
                "choose a private session name for another preset"
            );
            // Each in-flight call has a separate Gateway clone. Keep
            // its exact input identity for cancellation and cleanup.
            self.direct_input
                .set(member.mount(&self.pool, owner, &name)?);
        }
        if cyberhand_computer_use::browser::uses_input(&action) {
            p["_script"] = json!(
                self.run
                    .get()
                    .unwrap_or(self.direct_input.get())
                    .to_string()
            );
        }
        if !matches!(
            action.as_str(),
            "open"
                | "launch-server"
                | "bind"
                | "unbind"
                | "server-status"
                | "server-close"
                | "list"
                | "devices"
                | "attach"
                | "connect"
                | "context-new"
                | "context-close"
                | "close"
                | "close-all"
                | "detach"
                | "resume"
                | "debug-status"
        ) && ((!action.starts_with("api-") && p["apiTracing"] != true)
            || ((action == "api-fetch" || p["apiTracing"] == true)
                && p.get("requestContext").is_none()))
            && p.get("browserId").is_none()
            && p.get("tab").is_none()
        {
            let running = self.pool.list(owner, false);
            if !running["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["session"] == name)
            {
                let mut open = json!({"action":"open","session":name});
                self.defaults(&mut open);
                self.pool
                    .call(&self.home, owner, Access::Tool, open)
                    .await?;
            }
        }
        if let Some(member) = member {
            member.pin(owner, &action, &mut p).await;
        }
        // A shared MCP cursor belongs to this connection. A creation
        // receipt names the new page even when it was never selected.
        let background = action == "tab-new" && p["background"] == true;
        let mut row = if self.init.is_some() {
            Box::pin(self.initialized(owner, &action, p)).await?
        } else {
            self.submit(owner, &action, p).await?
        };
        if let Some(member) = member
            && !background
        {
            member.observed(owner, &name, &action, &mut row);
        }
        Ok(row)
    }

    async fn submit(&self, owner: &Controller, action: &str, p: Value) -> Result<Value> {
        let filter = |row: &mut Value| {
            self.settings.filter_headers(action, row);
            self.settings.filter(row);
        };
        let filter = self
            .settings
            .filter_file(action)
            .then_some(&filter as &dyn Fn(&mut Value));
        Box::pin(self.pool.workspace_response(
            &self.home,
            owner,
            self.root.as_deref(),
            self.files,
            p,
            filter,
        ))
        .await
    }

    // Normalize before a click or navigation invalidates a snapshot
    // reference. A failed observation must not suppress the actual action.
    pub async fn locator(&self, owner: &Controller, args: &Value) -> Result<Value> {
        self.describe(owner, args, &args["target"], false).await
    }

    async fn describe(
        &self,
        owner: &Controller,
        args: &Value,
        target: &Value,
        input: bool,
    ) -> Result<Value> {
        let mut p = json!({"action":"normalize-locator","target":target,"timeout":750,"_classifyInput":input});
        for key in ["session", "browserId", "tab", "frameId"] {
            if let Some(value) = args.get(key) {
                p[key] = value.clone()
            }
        }
        Ok(self.command(owner, p).await?["result"].take())
    }

    async fn script(&self, owner: &Controller, mut p: Value) -> Result<Value> {
        let wrapped = p["action"] == "run-code-unsafe";
        ensure!(
            p["code"].is_string() != p["filename"].is_string(),
            "provide inline code or a script file"
        );
        let code = if let Some(path) = p["filename"].as_str() {
            let root = self
                .root
                .as_ref()
                .context("script files require --browser-root")?;
            let (_, file) = agent::files::browser_input(root, self.files, path)?;
            let mut code = String::new();
            file.take((crate::script::SOURCE_BYTES + 1) as u64)
                .read_to_string(&mut code)?;
            code
        } else {
            p["code"].as_str().unwrap().to_owned()
        };
        let code = if wrapped {
            format!(
                "const initial=await browser.info();return await ({code}\n)(browser.page(initial.selected),args)"
            )
        } else {
            code
        };
        // Keep application declarations in their own lexical block. The
        // one-line initializer cannot move breakpoints onto a later line.
        let code = if let Some(attribute) = &self.settings.test_id_attribute {
            format!(
                "selectors.setTestIdAttribute({});{{{code}\n}}",
                json!(attribute)
            )
        } else {
            code
        };
        let mut script = Script::named(
            code,
            p["args"].take(),
            vec!["browser"],
            0,
            p["filename"].as_str(),
        )?;
        self.run.set(Some(script.browser_run));
        let mut last = json!({});
        let mut calls = 0;
        loop {
            match script.next().await {
                Event::Done(result) => {
                    last["result"] = result?;
                    last["calls"] = json!(calls);
                    return Ok(last);
                }
                Event::Call(mut call) => {
                    calls += 1;
                    if call.args.get("session").is_none() {
                        for key in ["session", "browserId"] {
                            if let Some(value) = p.get(key)
                                && call.args.get(key).is_none()
                            {
                                call.args[key] = value.clone();
                            }
                        }
                    }
                    let bytes = super::command::return_contents(&call.args);
                    let r = self.command(owner, call.args).await.and_then(|out| {
                        ensure!(
                            super::command::within_result_limit(&out, bytes),
                            "narrow browser results before returning them to a script"
                        );
                        for key in ["session", "controller", "browserId", "tab"] {
                            last[key] = out[key].clone();
                        }
                        Ok(out)
                    });
                    let _ = call
                        .reply
                        .send(r.map_err(|e| json!({"error":e.to_string()})));
                }
            }
        }
    }

    // Each pass samples the current document once per frame. Keep the
    // assertion bound to the first receipt's browser and tab even if a
    // different client selects a tab while the page is still changing.
    async fn verify(&self, owner: &Controller, name: &str, p: &mut Value) -> Result<Value> {
        let search_frames = matches!(name, "verify_element_visible" | "verify_text_visible");
        let ms = p["timeout"]
            .as_u64()
            .or(self.settings.timeout_expect)
            .unwrap_or(5000);
        ensure!(ms <= 9_007_199_254_740_991, "invalid assertion timeout");
        let mut probe = json!({"action":"assertion-value","target":p["target"],"timeout":ms});
        for key in ["session", "browserId", "tab"] {
            if let Some(v) = p.get(key) {
                probe[key] = v.clone();
            }
        }
        // The expected form value stays on the host. Neither a failing
        // assertion nor its diagnostics should expose a field's contents.
        let (property, expected, message) = match name {
            "verify_value" => match p["type"].as_str() {
                Some("checkbox" | "radio") => (
                    "checked",
                    json!(p["value"].as_str().unwrap().parse::<bool>()?),
                    "checked state did not match",
                ),
                Some("textbox" | "combobox" | "slider") => (
                    "input-value",
                    p["value"].clone(),
                    "field value did not match",
                ),
                _ => bail!("expected a form control type"),
            },
            "verify_list_visible" => {
                let items = p["items"].as_array().unwrap();
                ensure!(
                    items.len() <= 2048 && items.iter().all(Value::is_string),
                    "expected up to 2048 text items"
                );
                probe["items"] = p["items"].clone();
                (
                    "visible-items",
                    json!(true),
                    "not all requested list items were visible",
                )
            }
            _ => ("visible", json!(true), "no matching visible element"),
        };
        probe["property"] = json!(property);
        let poll = async {
            loop {
                let mut row = self.command(owner, probe.clone()).await?;
                for key in ["browserId", "tab"] {
                    probe[key] = row[key].clone();
                    p[key] = row[key].clone();
                }
                if search_frames && row["result"]["value"] != expected {
                    // Enumerate again on a retry. A page may insert a child
                    // frame or replace its document after the first probe.
                    let mut realms = json!({"action":"realms","browserId":row["browserId"],"tab":row["tab"],"timeout":ms});
                    if let Some(session) = p.get("session") {
                        realms["session"] = session.clone();
                    }
                    let tree = self.command(owner, realms).await?;
                    for frame in tree["result"]["frames"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|f| f["parentId"].is_string())
                    {
                        let mut child = probe.clone();
                        child["frameId"] = frame["id"].clone();
                        row = self.command(owner, child).await?;
                        if row["result"]["value"] == expected {
                            p["frameId"] = frame["id"].clone();
                            break;
                        }
                    }
                }
                if row["result"]["value"] == expected {
                    row["result"] = match property {
                        "visible-items" => p["items"].clone(),
                        "checked" => expected.clone(),
                        _ => json!(true),
                    };
                    return Ok(row);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        if ms == 0 {
            poll.await
        } else {
            tokio::time::timeout(Duration::from_millis(ms), poll)
                .await
                .with_context(|| format!("verification timed out after {ms} ms: {message}"))?
        }
    }

    async fn execute(&self, owner: &Controller, name: &str, mut p: Value) -> Result<Value> {
        if name == "annotate" {
            ensure!(
                self.fixture.is_none(),
                "test workers do not publish review panels"
            );
            // Only a trusted host may choose how to deliver the private
            // URL. Model arguments cannot redirect it into tool output.
            p["annotate"] = json!(true);
            p["noOpen"] = json!(self.review_stdio);
            let panels = super::review::Panels::default();
            let (panel, summary) = Box::pin(panels.start(&self.pool, owner, &p)).await?;
            if self.review_stdio {
                eprintln!("{}", summary["url"].as_str().unwrap());
            }
            return Box::pin(panel.run()).await;
        }
        if matches!(name, "run" | "run_code_unsafe") {
            let output = self.script(owner, p).await;
            if self.run.get().is_some() {
                self.release(owner).await;
            }
            return output;
        }
        if name == "wait_for" {
            if let Some(ms) = p["ms"].as_u64() {
                let mut delay = p.clone();
                delay["action"] = json!("wait-for-timeout");
                delay["timeout"] = json!(ms + 1000);
                let done = self.command(owner, delay).await?;
                if p.get("text").is_none() && p.get("textGone").is_none() {
                    return Ok(done);
                }
            }
            if let Some(text) = p.get("textGone") {
                let mut gone = p.clone();
                gone["text"] = text.clone();
                gone["state"] = json!("hidden");
                let done = self.command(owner, gone).await?;
                if p.get("text").is_none() {
                    return Ok(done);
                }
            }
        }

        let auto = matches!(
            name,
            "open"
                | "attach"
                | "navigate"
                | "navigate_back"
                | "navigate_forward"
                | "click"
                | "drag"
                | "fill_form"
                | "press_key"
                | "select_option"
                | "type"
                | "handle_dialog"
                | "wait_for"
                | "wait_for_load_state"
                | "wait_for_network_idle"
        );
        let mut row = self.command(owner, p).await?;
        if auto && row["dialog"].is_null() && row["tab"].is_string() {
            // Allow work scheduled by the page to settle without holding
            // its session lock. Cancellation drops the timer immediately.
            if let Some(ms) = self.settings.timeout_settle.filter(|ms| *ms != 0) {
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            if !self.settings.automatic() {
                return Ok(row);
            }
            let snapshot = json!({"action":"snapshot","session":super::session_name(&row)?,"browserId":row["browserId"],"tab":row["tab"],"limit":300,"timeout":4000});
            // A successful click must not look like a failed click merely
            // because a subsequent observation raced another navigation.
            match self.command(owner, snapshot).await {
                Ok(mut view) => row["snapshot"] = view["result"].take(),
                Err(error) => row["observationError"] = json!(error.to_string()),
            }
        }
        Ok(row)
    }

    pub async fn content(&self, owner: &Controller, name: &str, p: Value) -> Value {
        let log = self.output.save_session.then(|| p.clone());
        let observed = Box::pin(self.observed(owner, name, p)).await;
        let result = observed.and_then(|(mut row, snippet)| {
            super::redact_fixtures(&mut row["result"]);
            let mut blocks = Vec::new();
            if matches!(name, "take_screenshot" | "annotate") && row["result"]["base64"].is_string()
            {
                let data = row["result"]["base64"].take();
                ensure!(
                    data.as_str().unwrap().len() <= 44 << 20,
                    "image too large, request a smaller screenshot"
                );
                if self.settings.images() != Images::Omit {
                    blocks
                        .push(json!({"type":"image","mimeType":row["result"]["mime"],"data":data}));
                }
                if self.settings.images() == Images::Only {
                    return Ok(json!({"isError":false,"content":blocks}));
                }
                row["result"].as_object_mut().unwrap().remove("base64");
            }
            self.settings.filter(&mut row);
            if let Some(snippet) = snippet {
                snippet.attach(&mut row);
            }
            let text = row.to_string();
            ensure!(
                text.len() <= 8 << 20,
                "large browser response. Filter results or provide a filename"
            );
            blocks.push(json!({"type":"text","text":text}));
            Ok(json!({"isError":false,"content":blocks}))
        });
        let reply = match result {
            Ok(out) => out,
            Err(e) => {
                json!({"isError":true,"content":[{"type":"text","text":self.settings.diagnostic(&e.to_string())}]})
            }
        };
        if let Some(mut args) = log {
            self.settings.filter(&mut args);
            if let Err(error) = Box::pin(self.output.record(owner, name, args, &reply)).await {
                eprintln!("Could not save browser session log: {error}");
            }
        }
        reply
    }
}
