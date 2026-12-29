//! Programmatic recording belongs to the subscribing connection. A
//! browser can have a local per-tab recording and distinct context
//! listeners at once. Each listener has its own renderer registration,
//! merge history and page aliases, including when tabs are shared.
mod capture;
pub(in crate::browser) use capture::ContextRecording;
pub use capture::RecordedProgram;
mod controller;
pub(super) use controller::Capture;
mod local;
mod locator;
pub(super) use locator::describe;
pub(in crate::browser) use locator::parse_locator;
mod panel;
mod program;
use super::channel::{Channel, Object, reference};
use crate::browser::{
    Engine, aria,
    init::Registration,
    record::{Entry, Feed, Input, Navigation, Observation, Recording, chord, modifier_names},
};
use anyhow::{Context, Result, ensure};
pub(in crate::browser) use local::Inspector;
pub use local::{RecorderMode, RecorderOptions, RecorderOutput};
use panel::Panel;
pub(in crate::browser) use program::replay_options;
pub use program::{RecorderContextOptions, RecorderLaunchOptions, RecorderLocation};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Store {
    pub ready: Arc<Notify>,
    active: HashMap<String, Listener>,
    pub controls: panel::Controls,
}

struct Listener {
    registration: Option<Uuid>,
    panel: Option<Panel>,
    key: String,
    feed: Arc<Feed>,
    overflow: bool,
    pages: HashMap<String, PageAlias>,
    next_page: usize,
    last: Option<Action>,
    next_signal: usize,
    language: Language,
    portable: bool,
}

// A locator picker can reserve a name without adding any source. Only
// a page declaration or popup event makes that name usable for replay.
struct PageAlias {
    name: String,
    declared: bool,
    navigation: Navigation,
    address: Option<String>,
}

struct Action {
    tab: String,
    data: Value,
    code: String,
    before: Vec<String>,
    after: Vec<String>,
}

impl Action {
    fn code(&self) -> String {
        // Indentation comes from generated scopes alone. Selector and
        // field strings inside the action cannot affect the structure.
        let mut depth = 0usize;
        let mut lines = Vec::new();
        for header in &self.before {
            lines.push(format!("{}{header}", "    ".repeat(depth)));
            if header.ends_with([':', '{']) {
                depth += 1;
            }
        }
        lines.push(format!("{}{}", "    ".repeat(depth), self.code));
        for footer in &self.after {
            depth = depth.saturating_sub(1);
            lines.push(format!("{}{footer}", "    ".repeat(depth)));
        }
        lines.join("\n")
    }

    fn replaces(&self, previous: &Self) -> bool {
        if self.tab != previous.tab || self.data["selector"] != previous.data["selector"] {
            return false;
        }
        let name = &self.data["name"];
        (name == "click"
            && previous.data["name"] == "click"
            && self.data["clickCount"].as_u64()
                == previous.data["clickCount"].as_u64().map(|n| n + 1))
            || (name == "fill"
                && (previous.data["name"] == "fill" || previous.data["name"] == "click"))
            || (name == "select" && previous.data["name"] == "select")
    }
}

#[derive(Clone, Copy)]
enum Language {
    JavaScript,
    Python(bool),
    Java,
    CSharp,
}

impl Language {
    fn new(value: &Value) -> Self {
        match value.as_str() {
            Some("python" | "python-pytest") => Self::Python(false),
            Some("python-async") => Self::Python(true),
            Some("java" | "java-junit") => Self::Java,
            Some("csharp" | "csharp-mstest" | "csharp-nunit" | "csharp-xunit") => Self::CSharp,
            _ => Self::JavaScript,
        }
    }
    fn quote(self, s: &str) -> String {
        let literal = json!(s).to_string();
        if matches!(self, Self::JavaScript) {
            let body = &literal[1..literal.len() - 1];
            format!("'{}'", body.replace("\\\"", "\"").replace('\'', "\\'"))
        } else {
            literal
        }
    }

    fn method(self, method: &str) -> String {
        match self {
            Self::Python(_) => {
                let mut out = String::new();
                for c in method.chars() {
                    if c.is_uppercase() {
                        out.push('_')
                    }
                    out.push(c.to_ascii_lowercase());
                }
                out
            }
            Self::Java if method == "goto" => "navigate".into(),
            Self::CSharp if method == "dblclick" => "DblClick".into(),
            Self::CSharp => format!("{}{}", method[..1].to_ascii_uppercase(), &method[1..]),
            _ => method.to_owned(),
        }
    }

    fn locator(self, page: &str, frames: &[usize], by: &str, name: &str) -> String {
        let mut base = page.to_owned();
        let frame = self.quote("iframe,frame");
        for i in frames {
            base.push_str(&format!(
                ".{}({frame}).{}({i})",
                self.method("frameLocator"),
                self.method("nth")
            ));
        }
        let val = self.quote(name);
        let (method, params) = match by {
            "css" => ("locator", val),
            "test" => ("getByTestId", val),
            "label" => {
                let args = match self {
                    Self::JavaScript => format!("{val}, {{ exact: true }}"),
                    Self::Python(_) => format!("{val}, exact=True"),
                    Self::Java => format!(
                        "{val}, new {}.GetByLabelOptions().setExact(true)",
                        if frames.is_empty() {
                            "Page"
                        } else {
                            "FrameLocator"
                        }
                    ),
                    Self::CSharp => format!("{val}, new() {{ Exact = true }}"),
                };
                ("getByLabel", args)
            }
            _ => {
                let mut role = match self {
                    Self::Java => format!("AriaRole.{}", by.to_ascii_uppercase()),
                    Self::CSharp => format!("AriaRole.{}", self.method(by)),
                    _ => self.quote(by),
                };
                if !name.is_empty() {
                    role.push_str(&match self {
                        Self::JavaScript => format!(", {{ name: {val}, exact: true }}"),
                        Self::Python(_) => format!(", name={val}, exact=True"),
                        Self::Java => format!(
                            ", new {}.GetByRoleOptions().setName({val}).setExact(true)",
                            if frames.is_empty() {
                                "Page"
                            } else {
                                "FrameLocator"
                            }
                        ),
                        Self::CSharp => format!(", new() {{ Name = {val}, Exact = true }}"),
                    })
                }
                ("getByRole", role)
            }
        };
        format!("{base}.{}({params})", self.method(method))
    }

    fn click(self, button: &str, input: &Input) -> String {
        let keys = modifier_names(input.modifiers);
        let mut opts = Vec::new();
        if let Some([x, y]) = input.position {
            opts.push(match self {
                Self::JavaScript => format!("position: {{ x: {x}, y: {y} }}"),
                Self::Python(_) => format!("position={{\"x\": {x}, \"y\": {y}}}"),
                Self::Java => format!(".setPosition({x}, {y})"),
                Self::CSharp => format!("Position = new() {{ X = {x}, Y = {y} }}"),
            });
        }
        if input.count > 2 {
            let n = input.count;
            opts.push(match self {
                Self::JavaScript => format!("clickCount: {n}"),
                Self::Python(_) => format!("click_count={n}"),
                Self::Java => format!(".setClickCount({n})"),
                Self::CSharp => format!("ClickCount = {n}"),
            });
        }
        if button != "left" {
            opts.push(match self {
                Self::JavaScript => format!("button: {}", self.quote(button)),
                Self::Python(_) => format!("button={}", self.quote(button)),
                Self::Java => format!(".setButton(MouseButton.{})", button.to_ascii_uppercase()),
                Self::CSharp => format!("Button = MouseButton.{}", self.method(button)),
            })
        }
        if !keys.is_empty() {
            let names = keys
                .iter()
                .map(|k| match self {
                    Self::Java => format!("KeyboardModifier.{}", k.to_ascii_uppercase()),
                    Self::CSharp => format!("KeyboardModifier.{k}"),
                    _ => self.quote(k),
                })
                .collect::<Vec<_>>()
                .join(", ");
            opts.push(match self {
                Self::JavaScript => format!("modifiers: [{names}]"),
                Self::Python(_) => format!("modifiers=[{names}]"),
                Self::Java => format!(".setModifiers(java.util.List.of({names}))"),
                Self::CSharp => format!("Modifiers = new[] {{ {names} }}"),
            })
        }
        if opts.is_empty() {
            return String::new();
        }
        match self {
            Self::JavaScript => format!("{{ {} }}", opts.join(", ")),
            Self::Python(_) => opts.join(", "),
            Self::Java => format!(
                "new Locator.{}Options(){}",
                if input.count == 2 {
                    "Dblclick"
                } else {
                    "Click"
                },
                opts.concat()
            ),
            Self::CSharp => format!("new() {{ {} }}", opts.join(", ")),
        }
    }

    // Assertions are picked inside a private panel. The renderer supplies
    // only the observed value, never method names or executable source.
    fn assertion(self, target: &str, kind: &str, value: &Value) -> Option<String> {
        let mut negative = false;
        let (method, java, args) = match kind {
            "assertVisible" => ("toBeVisible", "isVisible", String::new()),
            "assertText" => ("toHaveText", "hasText", self.quote(value.as_str()?)),
            "assertValue" if value.is_boolean() => {
                negative = value == false;
                ("toBeChecked", "isChecked", String::new())
            }
            "assertValue" => ("toHaveValue", "hasValue", self.quote(value.as_str()?)),
            "assertSnapshot" if value.is_array() => (
                "toMatchAriaSnapshot",
                "matchesAriaSnapshot",
                self.quote(&aria::render(value)),
            ),
            _ => return None,
        };
        let call = match self {
            Self::JavaScript => format!(
                "await expect({target}).{neg}{method}({args});",
                neg = if negative { "not." } else { "" }
            ),
            Self::Python(wait) => format!(
                "{prefix}expect({target}).{neg}{method}({args})",
                prefix = if wait { "await " } else { "" },
                neg = if negative { "not_" } else { "" },
                method = self.method(method)
            ),
            Self::Java => format!(
                "assertThat({target}).{neg}{java}({args});",
                neg = if negative { "not()." } else { "" }
            ),
            Self::CSharp => format!(
                "await Expect({target}).{neg}{method}Async({args});",
                neg = if negative { "Not." } else { "" },
                method = self.method(method)
            ),
        };
        Some(call)
    }

    fn statement(self, target: &str, method: &str, args: &str) -> String {
        let action = self.method(method);
        match self {
            Self::JavaScript => format!("await {target}.{action}({args});"),
            Self::Python(wait) => format!(
                "{}{target}.{action}({args})",
                if wait { "await " } else { "" }
            ),
            Self::Java => format!("{target}.{action}({args});"),
            Self::CSharp => format!("await {target}.{action}Async({args});"),
        }
    }
}

fn validate_attribute(attribute: &str) -> Result<()> {
    ensure!(
        !attribute.is_empty()
            && attribute.len() <= 256
            && attribute
                .chars()
                .all(|c| c.is_alphanumeric() || "-_:.".contains(c)),
        "invalid test id attribute"
    );
    Ok(())
}

fn selector(input: &Input, path: &[usize], attribute: &str) -> Option<String> {
    let mut sel = String::new();
    for index in path {
        sel.push_str(&format!(
            "iframe,frame >> nth={index} >> internal:control=enter-frame >> "
        ));
    }
    let (by, name) = &input.target;
    let q = json!(name);
    sel.push_str(&match by.as_str() {
        "css" => name.clone(),
        "label" => format!("internal:label={q}s"),
        "test" => format!("internal:testid=[{attribute}={q}s]"),
        "button" | "link" | "textbox" | "searchbox" | "checkbox" | "radio" | "combobox"
        | "spinbutton" => {
            if name.is_empty() {
                format!("internal:role={by}")
            } else {
                format!("internal:role={by}[name={q}s]")
            }
        }
        _ => return None,
    });
    Some(sel)
}

impl Listener {
    fn page(&mut self, tab: &str) -> String {
        self.pages
            .entry(tab.to_owned())
            .or_insert_with(|| {
                let n = self.next_page;
                self.next_page += 1;
                PageAlias {
                    name: if n == 0 {
                        "page".into()
                    } else {
                        format!("page{n}")
                    },
                    declared: false,
                    navigation: Navigation::default(),
                    address: None,
                }
            })
            .name
            .clone()
    }

    // Standalone programs create the first page. An independent tab
    // shares its context, while a popup already has its own binding.
    fn declare_page(&mut self, tab: &str) -> Option<String> {
        let name = self.page(tab);
        let page = self.pages.get_mut(tab).unwrap();
        if std::mem::replace(&mut page.declared, true) || name == "page" {
            return None;
        }
        Some(match self.language {
            Language::JavaScript => format!("const {name} = await page.context().newPage();"),
            Language::Python(wait) => format!(
                "{name} = {}page.context.new_page()",
                if wait { "await " } else { "" }
            ),
            Language::Java => format!("Page {name} = page.context().newPage();"),
            Language::CSharp => format!("var {name} = await page.Context.NewPageAsync();"),
        })
    }

    // The first interaction can precede the initial navigation event,
    // or take place on an existing tab. Use only that observation's
    // public URL. All later navigations carry their own address.
    fn page_lines(&mut self, tab: &str, address: Option<&str>) -> Vec<String> {
        let mut lines = self.declare_page(tab).into_iter().collect::<Vec<_>>();
        let page = self.pages.get_mut(tab).unwrap();
        if let Some(url) = address
            && page.address.as_deref() != Some(url)
        {
            page.address = Some(url.to_owned());
            if !page.navigation.follows_input() {
                lines.push(
                    self.language
                        .statement(&page.name, "goto", &self.language.quote(url)),
                );
            }
        }
        if !lines.is_empty() {
            self.last = None;
        }
        lines
    }

    fn navigation(&mut self, tab: &str, url: &str) -> Vec<String> {
        if self.registration.is_some()
            && self.feed.picker.is_none()
            && let Some(address) = crate::browser::record::public_address(url)
        {
            return self.page_lines(tab, Some(&address));
        }
        Vec::new()
    }

    fn show_lines(&self, lines: Vec<String>) {
        if !lines.is_empty() {
            self.panel.as_ref().unwrap().view.send_modify(|view| {
                for code in lines {
                    view.record(&json!({"event":"actionAdded","code":code}));
                }
            });
        }
    }

    fn panel_navigation(&mut self, tab: &str, url: &str) {
        let lines = self.navigation(tab, url);
        self.show_lines(lines);
    }

    fn page_closed(&mut self, tab: &str) {
        let Some(page) = self.pages.remove(tab) else {
            return;
        };
        if self.last.as_ref().is_some_and(|row| row.tab == tab) {
            self.last = None
        }
        // Closing the final window ends a recording. Only explicit
        // closes with other live pages are useful in the replay.
        if let Some(panel) = &self.panel
            && self.registration.is_some()
            && self.feed.picker.is_none()
            && page.declared
            && self.pages.values().any(|p| p.declared)
        {
            self.last = None;
            let code = self.language.statement(&page.name, "close", "");
            panel
                .view
                .send_modify(|view| view.record(&json!({"event":"actionAdded","code":code})));
        }
    }

    fn clear_panel(&mut self) {
        self.last = None;
        self.next_page = 0;
        self.next_signal = 0;
        self.pages.clear();
        self.panel
            .as_ref()
            .unwrap()
            .view
            .send_modify(panel::View::clear);
    }

    fn action(&mut self, observation: Observation) -> Option<Value> {
        let Observation {
            tab,
            url,
            frames,
            input,
        } = observation;
        if self.feed.picker.is_some() && input.action == "unavailable" {
            return Some(json!({"event":"unavailable"}));
        }
        let wire = selector(&input, &frames, &self.feed.attribute)?;
        if self.panel.is_some()
            && self.feed.picker != Some("pick")
            && !self.pages.get(&tab).is_some_and(|page| page.declared)
        {
            let lines = self.page_lines(&tab, url.as_deref());
            self.show_lines(lines);
        }
        let page = self.page(&tab);
        let lang = self.language;
        let (by, name) = &input.target;
        let target = match &input.portable {
            Some(chain) if self.portable => format!("{page}{chain}"),
            _ => lang.locator(&page, &frames, by, name),
        };
        if let Some(pick) = self.feed.picker {
            if input.action != pick {
                return None;
            }
            if pick != "pick" {
                let code = lang.assertion(&target, pick, &input.value)?;
                return Some(json!({"event":"actionAdded","code":code}));
            }
            return Some({
                let mut node = input.node;
                if let Some(item) = node.as_object_mut() {
                    item.remove("ref");
                    item.remove("active");
                }
                json!({"event":"picked","code":target,"selector":wire,
                    "locator":target.strip_prefix(&format!("{page}.")).unwrap_or(&target),
                    "ariaSnapshot":aria::render(&node)})
            });
        }
        if input.action == "expect" && self.feed.auto_expect {
            let last = self.last.as_mut().filter(|last| last.tab == tab)?;
            if !last
                .after
                .iter()
                .any(|line| line.starts_with("await expect("))
            {
                last.after
                    .push(format!("await expect({target}).toBeVisible();"));
            }
            return Some(json!({"event":"actionUpdated","code":last.code()}));
        }
        let value = &input.value;
        let mut data = json!({"selector":wire,"modifiers":input.modifiers});
        if let Some(id) = input.node["ref"].as_str() {
            data["ref"] = json!(id);
            data["ariaSnapshot"] = json!(aria::render(&input.node));
        }
        let (kind, method, args) = match input.action.as_str() {
            "click" if (1..=64).contains(&input.count) => {
                let button = match value.as_str()? {
                    b @ ("left" | "right" | "middle") => b,
                    _ => return None,
                };
                data["button"] = json!(button);
                data["clickCount"] = json!(input.count);
                if let Some([x, y]) = input.position {
                    data["position"] = json!({"x":x,"y":y});
                }
                (
                    "click",
                    if input.count == 2 {
                        "dblclick"
                    } else {
                        "click"
                    },
                    lang.click(button, &input),
                )
            }
            "fill" => {
                data["text"] = value.clone();
                // A client exporting code can distinguish a field checked
                // by this isolated recorder from unclassified remote text.
                data["sensitive"] = json!(false);
                ("fill", "fill", lang.quote(value.as_str()?))
            }
            "secret" => {
                data["text"] = json!("");
                data["sensitive"] = json!(true);
                ("fill", "fill", "inputs.secret".to_owned())
            }
            "files" => {
                data["files"] = json!([]);
                ("setInputFiles", "setInputFiles", "inputs.files".to_owned())
            }
            "check" | "uncheck" => (input.action.as_str(), input.action.as_str(), String::new()),
            "press" => {
                let key = value.as_str()?;
                data["key"] = json!(key);
                ("press", "press", lang.quote(&chord(input.modifiers, key)))
            }
            "select" => {
                data["options"] = value.clone();
                let items = value
                    .as_array()?
                    .iter()
                    .map(|v| v.as_str().map(|s| lang.quote(s)))
                    .collect::<Option<Vec<_>>>()?;
                let args = if let [one] = items.as_slice() {
                    one.clone()
                } else {
                    let values = items.join(", ");
                    match lang {
                        Language::Java => format!("new String[] {{ {values} }}"),
                        Language::CSharp => format!("new string[] {{ {values} }}"),
                        _ => format!("[{values}]"),
                    }
                };
                ("select", "selectOption", args)
            }
            _ => return None,
        };
        self.pages.get_mut(&tab).unwrap().navigation.input();
        data["name"] = json!(kind);
        let mut current = Action {
            tab,
            data,
            code: lang.statement(&target, method, &args),
            before: Vec::new(),
            after: Vec::new(),
        };
        let mut event = "actionAdded";
        if let Some(last) = self.last.take()
            && current.replaces(&last)
        {
            current.before = last.before;
            current.after = last.after;
            event = "actionUpdated";
        }
        let out = json!({"event":event,"data":current.data,"code":current.code()});
        self.last = Some(current);
        Some(out)
    }

    fn signal(&mut self, tab: &str, kind: &str, popup: Option<&str>) -> Value {
        let page = self.page(tab);
        let mut data = json!({"name":kind});
        let alias = if let Some(new_page) = popup {
            let id = self.page(new_page);
            data["popupAlias"] = json!(id);
            id
        } else {
            self.next_signal += 1;
            format!("{kind}{}", self.next_signal)
        };
        let mut code = String::new();
        if let Some(last) = self.last.as_mut().filter(|a| a.tab == tab) {
            // A page can open dialogs repeatedly without another input.
            // Keep signal events flowing but bound retained replay text.
            if last.before.len() >= 64 {
                self.overflow = true;
            } else if matches!(self.language, Language::JavaScript) {
                match kind {
                    "download" | "popup" => {
                        last.before.push(format!(
                            "const {alias}Promise = {page}.waitForEvent('{kind}');"
                        ));
                        last.after
                            .push(format!("const {alias} = await {alias}Promise;"));
                    }
                    "dialog" => last.before.push(format!(
                        "{page}.once('dialog', dialog => dialog.dismiss());"
                    )),
                    _ => {}
                }
            } else {
                let label = if kind == "popup" { "Popup" } else { "Download" };
                match (self.language, kind) {
                    (Language::Python(wait), "download" | "popup") => {
                        let prefix = if wait { "async " } else { "" };
                        let pending = if wait { "await " } else { "" };
                        last.before.push(format!(
                            "{prefix}with {page}.expect_{kind}() as {alias}_info:"
                        ));
                        last.after
                            .insert(0, format!("{alias} = {pending}{alias}_info.value"));
                    }
                    (Language::Python(_), "dialog") => last.before.push(format!(
                        "{page}.once(\"dialog\", lambda dialog: dialog.dismiss())"
                    )),
                    (Language::Java, "download" | "popup") => {
                        let ty = if kind == "popup" { "Page" } else { "Download" };
                        last.before
                            .push(format!("{ty} {alias} = {page}.waitFor{label}(() -> {{"));
                        last.after.insert(0, "});".into());
                    }
                    (Language::Java, "dialog") => last
                        .before
                        .push(format!("{page}.onceDialog(dialog -> dialog.dismiss());")),
                    (Language::CSharp, "download" | "popup") => {
                        last.before.push(format!(
                            "var {alias} = await {page}.RunAndWaitFor{label}Async(async () => {{"
                        ));
                        last.after.insert(0, "});".into());
                    }
                    (Language::CSharp, "dialog") => last.before.push(format!(
                        "{page}.Dialog += async (_, dialog) => await dialog.DismissAsync();"
                    )),
                    _ => {}
                }
            }
            code = last.code();
            if let Some(new_page) = popup
                && !self.overflow
            {
                let child = self.pages.get_mut(new_page).unwrap();
                child.declared = true;
                child.navigation.input();
            }
        }
        json!({"event":"signalAdded","data":data,"code":code})
    }
}

// A picker is selected by the host's panel, never by a page action.
fn picker(mode: &str) -> Option<&'static str> {
    match mode {
        "inspecting" => Some("pick"),
        "assertingVisibility" => Some("assertVisible"),
        "assertingText" => Some("assertText"),
        "assertingValue" => Some("assertValue"),
        "assertingSnapshot" => Some("assertSnapshot"),
        _ => None,
    }
}

fn panel_mode(mode: &str) -> bool {
    matches!(mode, "idle" | "recording") || picker(mode).is_some()
}

impl Store {
    pub(super) fn has_panel(&self, name: &str) -> bool {
        self.active.get(name).is_some_and(|l| l.panel.is_some())
    }
}

impl Store {
    async fn stop_source(
        &mut self,
        browser: &crate::browser::Browser,
        name: &str,
        rows: &mut Vec<(String, String, Value)>,
    ) -> Result<()> {
        let listener = &self.active[name];
        if let Some(registration) = listener.registration {
            let key = listener.key.clone();
            let context = browser
                .contexts
                .get(name)
                .context("context closed")?
                .clone();
            let flush = async {
                if browser.engine() == Engine::WebKit {
                    for t in browser.tabs().into_iter().filter(|t| t.context == context) {
                        if let Ok(page) = browser.page(Some(&t.id)) {
                            let result = browser
                                .wire
                                .call(
                                    &page.session,
                                    "Inspector.flushRecording",
                                    json!({"key":key}),
                                )
                                .await;
                            if browser.page(Some(&t.id)).is_ok() {
                                result?;
                            }
                        }
                    }
                }
                Ok::<_, anyhow::Error>(())
            }
            .await;
            // Detach first, then drain. The renderer cannot append a
            // late input between the drain and the stop acknowledgement.
            let effects = browser.wire.state(|s| s.remove_script(registration));
            let result = Box::pin(browser.dispose_scripts(effects)).await;
            let listener = self.active.get_mut(name).unwrap();
            listener.drain(|tab, event| rows.push((name.to_owned(), tab, event)));
            listener.registration = None;
            listener.last = None;
            let overflow = std::mem::take(&mut listener.overflow);
            if listener.panel.is_none() {
                self.active.remove(name);
            }
            flush?;
            result?;
            ensure!(!overflow, "input recording exceeded the event buffer");
        }
        Ok(())
    }

    async fn change_mode(
        &mut self,
        browser: &crate::browser::Browser,
        run: Uuid,
        name: &str,
        mode: &str,
    ) -> Result<()> {
        let listener = &self.active[name];
        if listener.panel.as_ref().unwrap().view.borrow().mode == mode {
            return Ok(());
        }
        let attribute = listener.feed.attribute.clone();
        Box::pin(self.stop_source(browser, name, &mut Vec::new())).await?;
        let source = Box::pin(self.recorder_source(browser, run, name, &attribute, mode)).await?;
        let listener = self.active.get_mut(name).unwrap();
        (listener.feed, listener.key, listener.registration) = source;
        listener.panel.as_ref().unwrap().view.send_modify(|v| {
            v.hint.clear();
            mode.clone_into(&mut v.mode)
        });
        Ok(())
    }

    // Swapping modes replaces the isolated registration in existing
    // and future frames. Idle panels have no hooks in any target page.
    async fn recorder_source(
        &self,
        browser: &crate::browser::Browser,
        run: Uuid,
        name: &str,
        attribute: &str,
        mode: &str,
    ) -> Result<(Arc<Feed>, String, Option<Uuid>)> {
        let feed = Arc::new(Feed {
            ready: self.ready.clone(),
            batch: Default::default(),
            attribute: attribute.into(),
            picker: picker(mode),
            auto_expect: mode == "recording-expect",
        });
        if mode == "idle" {
            return Ok((feed, String::new(), None));
        }
        let mut recorder = Recording::new("", Some(run));
        recorder.feed = Some(feed.clone());
        let key = recorder.key.clone();
        let id = browser
            .contexts
            .get(name)
            .context("context closed")?
            .clone();
        let script = Registration::for_recorder(id, run, recorder);
        let registration = script.id;
        Box::pin(browser.install_script(script)).await?;
        Ok((feed, key, Some(registration)))
    }

    // Both the native session and a connected peer own their own
    // registration, language state, bounded feed and private window.
    async fn start(
        &mut self,
        browser: &crate::browser::Browser,
        run: Uuid,
        name: &str,
        attribute: &str,
        show: bool,
        p: &Value,
    ) -> Result<()> {
        validate_attribute(attribute)?;
        let mode = p["mode"]
            .as_str()
            .unwrap_or(if show { "idle" } else { "recording" });
        ensure!(
            if show {
                panel_mode(mode)
            } else {
                matches!(
                    mode,
                    "idle" | "recording" | "inspecting" | "recording-expect"
                )
            },
            "invalid inspector mode"
        );
        let panel = if show {
            Some(
                Box::pin(Panel::open(
                    browser,
                    self.controls.sender.clone(),
                    p["omitCallTracking"] != true,
                    mode,
                    program::Program::new(browser.engine(), attribute, p)?,
                ))
                .await?,
            )
        } else {
            None
        };
        let (feed, key, registration) =
            Box::pin(self.recorder_source(browser, run, name, attribute, mode)).await?;
        self.active.insert(
            name.to_owned(),
            Listener {
                panel,
                registration,
                key,
                feed,
                overflow: false,
                last: None,
                next_signal: 0,
                next_page: 0,
                pages: HashMap::new(),
                language: Language::new(&p["language"]),
                portable: p["language"] == "cyberhand",
            },
        );

        Ok(())
    }
}

impl Listener {
    fn drain(&mut self, mut send: impl FnMut(String, Value)) {
        let emit = self.panel.is_none();
        self.collect(|tab, row| {
            if emit {
                send(tab, row);
            }
        });
    }

    // Both a window and an in-process export use the same reducer.
    // Only a subscribed sink gets the individual incremental changes.
    fn collect(&mut self, mut send: impl FnMut(String, Value)) {
        let batch = self.feed.drain();
        if batch.overflow
            && let Some(panel) = &self.panel
        {
            panel
                .view
                .send_modify(|v| v.error = "Input recording exceeded the event buffer.".into());
        }
        self.overflow |= batch.overflow;
        for entry in batch.items {
            let (tab, event) = match entry {
                Entry::Action(observation) => {
                    let tab = observation.tab.clone();
                    let Some(event) = self.action(observation) else {
                        continue;
                    };
                    (tab, event)
                }
                Entry::Navigation(tab, url) => {
                    self.panel_navigation(&tab, &url);
                    continue;
                }
                Entry::Closed(tab) => {
                    self.page_closed(&tab);
                    continue;
                }
                Entry::Signal(tab, kind, popup) => {
                    let event = self.signal(&tab, kind, popup.as_deref());
                    (tab, event)
                }
                Entry::Direct(tab) => {
                    if let Some(page) = self.pages.get_mut(&tab) {
                        page.navigation.direct();
                        page.address = None;
                    }
                    continue;
                }
            };
            if let Some(panel) = &self.panel {
                panel.view.send_modify(|v| v.record(&event));
            }
            send(tab, event);
        }
    }
}

impl Channel {
    pub(super) async fn record_command(
        &mut self,
        object: &Object,
        method: &str,
        p: &Value,
    ) -> Result<Value> {
        let name = &object.scope.context;
        let show = method == "showRecorder";
        if show || method == "startRecording" {
            if show {
                ensure!(
                    p["outputFile"].is_null() && p["saveStorage"].is_null(),
                    "remote inspectors cannot write files on the browser host"
                );
                if self.recorder.has_panel(name) {
                    return Ok(Value::Null);
                }
                ensure!(
                    !self.recorder.active.contains_key(name),
                    "Recording is in progress, stop it before showing the recorder."
                );
                ensure!(
                    self.recorder
                        .active
                        .values()
                        .filter(|l| l.panel.is_some())
                        .count()
                        < 8,
                    "too many inspector windows"
                );
            } else {
                ensure!(
                    !self.recorder.has_panel(name),
                    "Recorder is shown, close it before starting a recording."
                );
                ensure!(
                    !self.recorder.active.contains_key(name),
                    "Recording is already in progress."
                );
            }
            let attribute = p["testIdAttributeName"]
                .as_str()
                .filter(|_| show)
                .or_else(|| object.data["testIdAttributeName"].as_str())
                .unwrap_or("data-testid");
            let recording = json!({"language":p["language"]});
            Box::pin(self.recorder.start(
                &self.browser,
                self.run,
                name,
                attribute,
                show,
                if show { p } else { &recording },
            ))
            .await?;
            if show && p["pauseOnNextStatement"] == true {
                self.inspector_arm(name);
            }
        } else if !self.recorder.has_panel(name) && self.recorder.active.contains_key(name) {
            let mut rows = vec![];
            let result = Box::pin(self.recorder.stop_source(&self.browser, name, &mut rows)).await;
            self.emit_actions(rows);
            result?;
        }
        Ok(Value::Null)
    }

    pub(super) async fn inspector_control(&mut self, command: panel::Command) {
        let Some(name) = self.recorder.active.iter().find_map(|(name, l)| {
            l.panel
                .as_ref()
                .filter(|p| p.id == command.id)
                .map(|_| name.clone())
        }) else {
            return;
        };
        let action = command.action.as_str();
        if action == "close" {
            self.inspector_closed(&name);
            self.forget_recorder(&name);
            return;
        }
        let result = match action {
            "clear" => {
                self.recorder.active.get_mut(&name).unwrap().clear_panel();
                Ok(())
            }
            mode if panel_mode(mode) => {
                Box::pin(
                    self.recorder
                        .change_mode(&self.browser, self.run, &name, action),
                )
                .await
            }
            "requestPause" | "resume" | "next" => self.inspector_step(&name, action),
            _ => return,
        };
        if let Err(error) = result {
            let listener = &self.recorder.active[&name];
            listener.panel.as_ref().unwrap().view.send_modify(|v| {
                if listener.registration.is_none() {
                    v.mode = "idle".into()
                }
                v.error = error.to_string()
            });
        }
    }

    pub(super) fn inspector_debug(&self) {
        for (name, listener) in &self.recorder.active {
            if let Some(panel) = &listener.panel {
                let (paused, armed, call) = self.debug.inspector_state(name);
                panel.update_debug(paused, armed, call);
            }
        }
    }

    pub(super) fn recorder_navigation(&mut self, name: &str, tab: &str, url: &str) {
        if let Some(listener) = self.recorder.active.get_mut(name)
            && listener.panel.is_some()
        {
            // An input or explicit navigation marker can arrive in the
            // same dispatch batch as the document commit.
            listener.drain(|_, _| {});
            listener.panel_navigation(tab, url);
        }
    }

    pub(super) fn recorder_page_closed(&mut self, name: &str, tab: &str) {
        if let Some(listener) = self.recorder.active.get_mut(name) {
            listener.page_closed(tab);
        }
    }

    pub(super) fn forget_recorder(&mut self, name: &str) {
        if let Some(listener) = self.recorder.active.remove(name)
            && let Some(registration) = listener.registration
        {
            let effects = self.browser.wire.state(|s| s.remove_script(registration));
            self.browser.wire.release_all(effects);
        }
    }

    pub(super) fn record_actions(&mut self) {
        let mut rows = vec![];
        for (name, listener) in &mut self.recorder.active {
            listener.drain(|tab, event| rows.push((name.clone(), tab, event)));
        }
        self.emit_actions(rows)
    }

    fn emit_actions(&mut self, rows: Vec<(String, String, Value)>) {
        for (name, tab, mut event) in rows {
            if let (Ok(context), Ok(page)) = (self.context(&name), self.page(&tab)) {
                event["page"] = reference(&page);
                self.emit(&context, "recorderEvent", event);
            }
        }
    }

    pub(super) fn record_signal(&mut self, name: &str, tab: &str, kind: &str, popup: Option<&str>) {
        let Some(listener) = self.recorder.active.get_mut(name) else {
            return;
        };
        if listener.registration.is_none() || listener.feed.picker.is_some() {
            return;
        }
        if listener.panel.is_some() {
            let event = listener.signal(tab, kind, popup);
            listener
                .panel
                .as_ref()
                .unwrap()
                .view
                .send_modify(|v| v.record(&event));
            return;
        }
        let (Ok(context), Ok(page)) = (self.context(name), self.page(tab)) else {
            return;
        };
        let mut event = self
            .recorder
            .active
            .get_mut(name)
            .unwrap()
            .signal(tab, kind, popup);
        event["page"] = reference(&page);
        self.emit(&context, "recorderEvent", event);
    }
}
