//! Navigation and form state independent of window-system events. Use
//! the same actions and hit geometry for keyboard and pointer navigation.
use super::{
    Language,
    draw::Rect,
    form::{APIS, EFFORTS, Form, KINDS, SERVICE, Tier},
    store::Catalog,
};
use crate::input::Input;
use cyberhand_config::Model;
use zeroize::Zeroize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Provider(String),
    NewProvider,
    EditProvider,
    NewModel,
    Edit(String),
    Use(String),
    Copy,
    Field(&'static str),
    Select(&'static str),
    Pick(usize),
    AddTier(Tier),
    CancelTier(Tier),
    Toggle(&'static str, &'static str),
    ClearKey,
    ClearSearch,
    Advanced,
    Back,
    Save,
    Remove,
    Reload,
    Minimize,
    Maximize,
    Close,
    Confirm,
    Cancel,
    Details,
}

pub enum Effect {
    None,
    Close,
    Save(bool),
    Use(String),
    Reload,
    Paste,
}

pub struct Hit {
    pub rect: Rect,
    pub action: Action,
    pub area: Option<usize>,
}

#[derive(Default, Clone, Copy)]
pub struct Scroll {
    pub view: Rect,
    pub max: f32,
    pub thumb: Rect,
}

#[derive(Default)]
pub struct Geometry {
    pub hits: Vec<Hit>,
    // Separate offsets let a long model list coexist with a long list
    // of channels. The header and save bar are never scroll targets.
    pub scroll: [Scroll; 2],
    pub menu_start: Option<usize>,
}

impl Geometry {
    pub fn hit(&self, point: [f32; 2]) -> Option<Action> {
        self.hits[self.menu_start.unwrap_or(0)..]
            .iter()
            .rev()
            .find(|hit| {
                hit.rect.hit(point) && hit.area.is_none_or(|i| self.scroll[i].view.hit(point))
            })
            .map(|h| h.action.clone())
    }
}

pub struct Menu {
    pub key: &'static str,
    pub items: Vec<(String, String)>,
    pub index: usize,
    pub anchor: Rect,
    // A click toggles a checkmark in place. Centering on the most recent
    // click would make a long custom list jump away from the pointer.
    pub first: usize,
}

impl Menu {
    pub const ROWS: usize = 11;

    pub fn highlight(&mut self, index: usize) {
        self.index = index;
        self.first = self
            .first
            .min(index)
            .max((index + 1).saturating_sub(Self::ROWS));
    }

    // Unlike the arrow keys a wheel scrolls the viewport. Don't cycle a
    // short list, and keep Enter on a visible row after a long scroll.
    pub fn scroll(&mut self, down: bool) {
        self.first = if down {
            (self.first + 1).min(self.items.len().saturating_sub(Self::ROWS))
        } else {
            self.first.saturating_sub(1)
        };
        self.index = self.index.clamp(self.first, self.first + Self::ROWS - 1);
    }
}

pub struct Page {
    pub catalog: Catalog,
    pub lang: Language,
    pub current: String,
    pub provider: String,
    pub filter: String,
    pub form: Option<Form>,
    pub focus: Option<Action>,
    pub hover: Option<Action>,
    pub keyboard: bool,
    pub edit: Input,
    pub menu: Option<Menu>,
    pub confirm: Option<Action>,
    pub notice: Option<(String, bool)>,
    pub scroll: [f32; 2],
    pub target: [f32; 2],
}

impl Page {
    pub fn new(catalog: Catalog, lang: Language, current: &str) -> Self {
        let provider = catalog
            .source_for(current)
            .or_else(|| catalog.sources().next())
            .unwrap_or_default()
            .to_owned();
        Self {
            catalog,
            lang,
            current: current.into(),
            provider,
            filter: String::new(),
            form: None,
            focus: None,
            hover: None,
            keyboard: false,
            edit: Input::default(),
            menu: None,
            confirm: None,
            notice: None,
            scroll: [0.; 2],
            target: [0.; 2],
        }
    }

    pub fn matching_models<'a>(
        &'a self,
        provider: &str,
    ) -> impl Iterator<Item = (&'a str, &'a Model)> {
        let filter = self.filter.trim().to_lowercase();
        let all = filter.is_empty()
            || self
                .catalog
                .source_label(provider)
                .to_lowercase()
                .contains(&filter);
        // The name saved in app.json can differ from both the display
        // name and the wire ID. Make all three searchable on either side.
        self.catalog.models(provider).filter(move |(id, m)| {
            all || id.to_lowercase().contains(&filter)
                || m.name.to_lowercase().contains(&filter)
                || m.id.to_lowercase().contains(&filter)
        })
    }

    pub fn matches(&self, provider: &str) -> bool {
        let filter = self.filter.trim().to_lowercase();
        filter.is_empty()
            || self
                .catalog
                .source_label(provider)
                .to_lowercase()
                .contains(&filter)
            || self.matching_models(provider).next().is_some()
    }

    pub fn first_match(&self) -> Option<String> {
        self.catalog
            .sources()
            .find(|p| self.matches(p))
            .map(str::to_owned)
    }

    pub fn dirty(&self) -> bool {
        self.form.as_ref().is_some_and(Form::dirty)
    }

    pub fn field(&self) -> Option<&'static str> {
        match self.focus {
            Some(Action::Field(key)) if self.confirm.is_none() && self.menu.is_none() => Some(key),
            _ => None,
        }
    }

    pub fn text(&self, key: &str) -> String {
        if key == "search" {
            return self.filter.clone();
        }
        let Some(f) = &self.form else {
            return String::new();
        };
        if key == "secret" {
            return "•".repeat(f.secret.len());
        }
        if let Some(tier) = Tier::from_field(key) {
            return f.drafts.get(&tier).cloned().unwrap_or_default();
        }
        f.get(key).to_string()
    }

    pub fn focus(&mut self, action: Option<Action>, keyboard: bool) {
        self.keyboard = keyboard;
        if self.focus == action {
            return;
        }
        self.focus = action;
        self.edit = Input::default();
        if let Some(key) = self.field() {
            self.edit.fill_text(&self.text(key));
            if keyboard {
                self.edit.place(0, true);
            }
        }
    }

    // Tab navigation and validation must reveal the same row. A user
    // saving from the end of a long form may have scrolled completely
    // past the editor that needs correcting.
    pub fn reveal_focus(&mut self, geo: &Geometry) {
        let Some(hit) = geo
            .hits
            .iter()
            .find(|h| Some(&h.action) == self.focus.as_ref())
        else {
            return;
        };
        if let Some(i) = hit.area {
            let (r, b) = (hit.rect, geo.scroll[i].view);
            let diff = (r.y - b.y - 6.).min(0.) + (r.y + r.h - b.y - b.h + 6.).max(0.);
            self.scroll[i] = (self.scroll[i] + diff).clamp(0., geo.scroll[i].max);
            self.target[i] = self.scroll[i];
        }
    }

    pub fn typed(&mut self) {
        let Some(field) = self.field() else { return };
        self.notice = None;
        if field == "search" {
            self.filter = self.edit.value().to_owned();
            // Filtering a list must never retarget an open model form.
            if self.form.is_none()
                && !self.matches(&self.provider)
                && let Some(name) = self.first_match()
            {
                self.provider = name;
            }
            self.scroll = [0.; 2];
            self.target = [0.; 2];
        } else if field != "secret"
            && let Some(f) = &mut self.form
        {
            if let Some(tier) = Tier::from_field(field) {
                f.drafts.insert(tier, self.edit.value().to_owned());
            } else {
                f.set(field, self.edit.value().to_owned());
            }
        }
    }

    // Never put a real key in the text engine, undo snapshots, glyph
    // cache, clipboard export, event diagnostics or a rendered frame.
    // Header tokens are printable ASCII, one byte per displayed bullet.
    pub fn secret(&mut self, value: &str, delete: Option<bool>) {
        let Some(f) = &mut self.form else {
            return;
        };
        let s = value.trim();
        let width = "•".len();
        let span = self.edit.range();
        let mut range = span.start / width..span.end / width;
        if range.is_empty()
            && let Some(right) = delete
        {
            if right {
                range.end = (range.end + 1).min(f.secret.len());
            } else {
                range.start = range.start.saturating_sub(1);
            }
        }
        if !s.bytes().all(|b| b.is_ascii_graphic())
            || (f.secret.len() - range.len() + s.len()) > 4096
        {
            self.notice = Some((
                self.lang
                    .tr(
                        "密钥应为不含空格的可打印字符",
                        "Use a printable API key without spaces.",
                    )
                    .into(),
                true,
            ));
            return;
        }
        let mut next = String::with_capacity(f.secret.len() - range.len() + s.len());
        next.push_str(&f.secret[..range.start]);
        next.push_str(s);
        next.push_str(&f.secret[range.end..]);
        f.secret.zeroize();
        *f.secret = next;
        f.clear_key = false;
        self.edit = Input::default();
        self.edit.fill_text(&"•".repeat(f.secret.len()));
        self.edit.place((range.start + s.len()) * width, false);
        self.notice = None;
    }

    pub fn reset_body(&mut self) {
        self.scroll[1] = 0.;
        self.target[1] = 0.;
        self.focus(None, false);
        self.hover = None;
        self.menu = None;
        self.confirm = None;
    }

    fn show_form(&mut self, form: Form) {
        let first = if form.existing.is_none() {
            "id"
        } else if form.model {
            "name"
        } else {
            "base_url"
        };
        self.reset_body();
        self.form = Some(form);
        self.focus(Some(Action::Field(first)), true);
    }

    pub fn refresh(&mut self, catalog: Catalog, current: &str, name: &str) {
        let old = self.provider.clone();
        let left = self.scroll[0];
        *self = Self::new(catalog, self.lang, current);
        if self.catalog.sources().any(|p| p == name) {
            self.provider = name.to_owned();
        }
        if self.provider == old {
            self.scroll[0] = left;
            self.target[0] = left;
        }
    }

    fn select(&mut self, k: &'static str, geo: &Geometry) {
        let Some(f) = &self.form else {
            return;
        };
        let Some(h) = geo.hits.iter().find(|h| h.action == Action::Select(k)) else {
            return;
        };
        let tr = |z, e| self.lang.tr(z, e);
        let mut items = Vec::new();
        match k {
            "api" => {
                if f.model {
                    items.push((
                        String::new(),
                        format!("{}  {}", tr("继承", "Inherit"), f.inherited),
                    ));
                }
                items.extend(APIS.map(|v| (v.into(), v.into())));
            }
            "type" => items.extend(KINDS.map(|v| (v.into(), v.into()))),
            "speeds" => {
                // Suggestions document protocol spelling, not support.
                // Loading a model never checks any of them by default.
                let suggested: &[&str] = if f.effective_api() == "anthropic-messages" {
                    &["standard", "fast"]
                } else {
                    &["standard", "fast", "ultrafast", "flex"]
                };
                items.extend(
                    suggested
                        .iter()
                        .map(|&v| (v.into(), self.lang.speed(v).into())),
                );
                for id in &f.speeds {
                    if !suggested.contains(&id.as_str()) {
                        items.push((id.clone(), id.clone()));
                    }
                }
                items.push((String::new(), tr("自定义速度", "Custom speed").into()));
            }
            "default_speed" => {
                items.push((String::new(), tr("服务商默认", "Provider default").into()));
                items.extend(
                    f.speeds
                        .iter()
                        .map(|s| (s.clone(), self.lang.speed(s).into())),
                );
            }
            "efforts" => {
                // Keep custom choices in this menu until it closes, even
                // when unchecked, so a second click can undo the change.
                items.extend(EFFORTS.map(|v| (v.into(), self.lang.effort(v).into())));
                for id in &f.efforts {
                    if !EFFORTS.contains(&id.as_str()) {
                        items.push((id.clone(), crate::controls::clean(id)));
                    }
                }
                // Empty is not a legal level. This row opens an inline
                // single-ID editor without overloading any provider ID.
                items.push((String::new(), tr("自定义等级", "Custom level").into()));
            }
            "default_effort" => {
                items.push((String::new(), tr("自动", "Automatic").into()));
                items.push((
                    SERVICE.into(),
                    tr("由服务商决定", "Provider default").into(),
                ));
                items.extend(
                    f.efforts
                        .iter()
                        .map(|s| (s.clone(), crate::controls::clean(self.lang.effort(s)))),
                );
            }
            _ => return,
        }
        let index = items
            .iter()
            .position(|(v, _)| {
                if k == "speeds" {
                    f.speeds.contains(v)
                } else if k == "efforts" {
                    f.has_effort(v)
                } else {
                    v == f.get(k)
                }
            })
            .unwrap_or_default();
        self.menu = Some(Menu {
            key: k,
            first: index
                .saturating_sub(Menu::ROWS / 2)
                .min(items.len().saturating_sub(Menu::ROWS)),
            items,
            index,
            anchor: h.rect,
        });
    }

    pub fn choose(&mut self, action: Action, geo: &Geometry) -> Effect {
        use Action::*;
        let approved = action == Confirm;
        let action = if approved {
            self.confirm.take().unwrap_or(Cancel)
        } else {
            action
        };
        if action == Cancel {
            self.confirm = None;
            self.menu = None;
            self.focus(None, false);
            return Effect::None;
        }
        // Ctrl+S resolves all visible drafts in form order. Enter, Esc
        // and pointer actions belong to a single row. Never send someone
        // to a hidden field to fix a value the protocol cannot store.
        let targets = match &action {
            Save => &Tier::ALL[..],
            AddTier(tier) | CancelTier(tier) => std::slice::from_ref(tier),
            _ => &[],
        };
        for &tier in targets {
            let Some(f) = self.form.as_mut() else { break };
            let Some(draft) = f.drafts.get(&tier) else {
                continue;
            };
            if tier == Tier::Speed && !f.can_offer_speeds() {
                continue;
            }
            if action == CancelTier(tier) || (action == Save && draft.is_empty()) {
                f.drafts.remove(&tier);
            } else if let Err(error) = f.add_custom_tier(tier, self.lang) {
                self.notice = Some((error.to_string(), true));
                self.focus(Some(Field(tier.field())), true);
                self.reveal_focus(geo);
                return Effect::None;
            }
            self.focus(Some(Select(tier.key())), self.keyboard);
        }
        if !approved
            && (matches!(action, Remove | Details)
                || (matches!(
                    action,
                    Back | Close | Reload | NewProvider | NewModel | Provider(_) | Copy
                ) && self.dirty())
                || (action == Save
                    && self
                        .form
                        .as_ref()
                        .is_some_and(|f| f.clear_key || self.reusing_env(f))))
        {
            self.confirm = Some(action);
            self.menu = None;
            self.focus(Some(Cancel), true);
            return Effect::None;
        }
        self.notice = None;
        match action {
            Provider(p) => {
                self.form = None;
                self.provider = p.clone();
                self.reset_body();
                self.focus(Some(Provider(p)), true);
            }
            NewModel if self.provider.is_empty() => {
                // A fresh installation has no providers. Ctrl+N should
                // always lead to a form that can actually be saved.
                self.show_form(Form::provider(&self.catalog, None));
            }
            NewProvider => self.show_form(Form::provider(&self.catalog, None)),
            EditProvider if !self.provider.is_empty() => {
                self.show_form(Form::provider(&self.catalog, Some(&self.provider)))
            }
            NewModel => self.show_form(Form::model(&self.catalog, &self.provider, None)),
            Edit(id) if !self.provider.is_empty() => {
                if let Some(model) = self.catalog.config.models.get(&id) {
                    self.show_form(Form::model(&self.catalog, &self.provider, Some(model)));
                }
            }
            Copy => {
                if let Some(mut f) = self.form.take() {
                    f.duplicate();
                    self.show_form(f);
                }
            }
            Use(id) => return Effect::Use(id),
            Select(key) => self.select(key, geo),
            Pick(i) => {
                if let Some(mut menu) = self.menu.take()
                    && let Some(f) = &mut self.form
                    && let Some((value, _)) = menu.items.get(i)
                {
                    let key = menu.key;
                    if let Some(tier) = Tier::ALL.into_iter().find(|t| t.key() == key) {
                        if value.is_empty() {
                            f.drafts.entry(tier).or_default();
                            self.focus(Some(Field(tier.field())), true);
                        } else {
                            f.toggle_tier(tier, value);
                            menu.highlight(i);
                            self.menu = Some(menu);
                            self.focus(Some(Select(key)), self.keyboard);
                        }
                    } else {
                        f.set(key, value.clone());
                        self.focus(Some(Select(key)), self.keyboard);
                    }
                }
            }
            ClearKey => {
                if let Some(f) = &mut self.form {
                    f.secret.zeroize();
                    f.clear_key = !f.clear_key;
                }
                self.focus(Some(ClearKey), self.keyboard);
            }
            ClearSearch => {
                self.filter.clear();
                self.focus(None, false);
                self.focus(Some(Field("search")), true);
                self.scroll = [0.; 2];
                self.target = [0.; 2];
            }
            Toggle(k, v) => {
                if let Some(f) = &mut self.form {
                    f.toggle(k, v);
                }
            }
            Advanced => {
                if let Some(f) = &mut self.form {
                    f.advanced = !f.advanced;
                }
            }
            Save | Remove if self.form.is_some() => return Effect::Save(action == Remove),
            Back => {
                self.form = None;
                self.reset_body();
            }
            Reload => return Effect::Reload,
            Close => return Effect::Close,
            _ => {}
        }
        Effect::None
    }

    // Changing a provider can redirect a model's own environment key
    // even when the provider has no key variable of its own. Request
    // confirmation for the resolved destination, without reading a key.
    fn reusing_env(&self, f: &Form) -> bool {
        if !f.destination_changed() {
            return false;
        }
        !f.get("api_key_env").trim().is_empty()
            || (!f.model
                && self.catalog.provider(&self.provider)["models"]
                    .as_array()
                    .is_some_and(|models| {
                        models
                            .iter()
                            .any(|m| m.get("base_url").is_none() && m["api_key_env"].is_string())
                    }))
    }
}
