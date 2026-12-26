//! Build the hit map during layout. Scrolled-off rows remain in keyboard
//! order but their pointer targets are clipped to the visible viewport.
use super::{
    draw::{Icon, Painter, Rect, r},
    form::{Form, MODES, SERVICE, api_name},
    page::{Action, Geometry, Hit, Page, Scroll},
};
use crate::controls::{Controls, clean};
use cyberhand_config::{Modality, Model};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Primary,
    Plain,
    Quiet,
    Danger,
    Destructive,
}

pub fn paint(p: &mut Painter<'_>, page: &Page, width: f32, height: f32) -> Geometry {
    let side = (width * 0.245).clamp(208., 295.).round();
    let mut ui = Ui {
        p,
        page,
        geo: Geometry::default(),
        width,
        height,
        side,
        area: None,
    };
    ui.p.pix.fill(super::draw::color(ui.p.theme.bg, 255));
    ui.sidebar();
    match &page.form {
        Some(form) => ui.editor(form),
        None => ui.overview(),
    }
    if page.menu.is_some() {
        ui.menu();
    }
    if page.confirm.is_some() {
        ui.confirm();
    }
    ui.geo
}

struct Ui<'a, 'b> {
    page: &'a Page,
    p: &'a mut Painter<'b>,
    geo: Geometry,
    width: f32,
    height: f32,
    side: f32,
    area: Option<usize>,
}

fn initials(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('*')
        .to_uppercase()
        .collect()
}

fn gradient(name: &str) -> (u32, u32) {
    let pairs = [
        (0x2e8ed6, 0x4965d3),
        (0x15858b, 0x2db39a),
        (0x9863d7, 0x6744ab),
        (0x495a9c, 0x243563),
        (0xdd8664, 0xc15279),
    ];
    pairs[name.bytes().fold(0usize, |a, c| {
        a.wrapping_mul(31).wrapping_add(usize::from(c))
    }) % pairs.len()]
}

fn mode_label(i: usize, chinese: bool) -> &'static str {
    if chinese {
        ["文本", "图片", "音频", "视频", "实时音频", "实时视频"][i]
    } else {
        [
            "Text",
            "Image",
            "Audio",
            "Video",
            "Live audio",
            "Live video",
        ][i]
    }
}

impl Ui<'_, '_> {
    fn hit(&mut self, rect: Rect, action: Action) -> (bool, bool) {
        let hot = self.page.hover.as_ref() == Some(&action);
        let focus = self.page.focus.as_ref() == Some(&action);
        self.geo.hits.push(Hit {
            action,
            rect,
            area: self.area,
        });
        (hot, focus)
    }

    fn start(&mut self, i: usize, view: Rect) {
        self.area = Some(i);
        self.p.clip = [view.y, view.y + view.h];
        self.geo.scroll[i].view = view;
    }

    fn end(&mut self, last: f32) {
        let i = self.area.take().unwrap();
        self.p.clip = [0., self.height];
        let view = self.geo.scroll[i].view;
        let content = last + self.page.scroll[i] - view.y;
        let max = (content - view.h).max(0.);
        if max > 0. {
            let len = (view.h * (view.h / content)).max(32.).min(view.h);
            let y = view.y + (view.h - len) * (self.page.scroll[i] / max).clamp(0., 1.);
            let thumb = r(view.x + view.w - 10., y, 6., len);
            self.p
                .shade(thumb, 3., self.p.theme.muted, self.p.theme.muted, 98);
            self.geo.scroll[i] = Scroll { view, max, thumb };
        }
    }

    fn button(&mut self, b: Rect, label: &str, icon: Option<Icon>, style: Style, action: Action) {
        let t = self.p.theme;
        let (hot, focus) = self.hit(b, action);
        let ink = match style {
            Style::Primary => {
                let colors = if hot {
                    (0x3b87ee, 0x5468e5)
                } else {
                    (0x3079db, 0x505ed8)
                };
                self.p.shade(b, 10., colors.0, colors.1, 255);
                0xffffff
            }
            Style::Destructive => {
                self.p.fill(b, 10., 0xb33a45);
                0xffffff
            }
            _ => {
                if hot || style == Style::Plain {
                    self.p.fill(b, 10., if hot { t.hover } else { t.card });
                }
                if style == Style::Plain {
                    self.p.outline(b, 10., t.line, 1.);
                }
                if style == Style::Danger {
                    t.danger
                } else if hot {
                    t.accent
                } else {
                    t.sub
                }
            }
        };
        if focus && self.page.keyboard {
            self.p.outline(b.inset(-2.), 12., t.accent, 1.6);
        }
        if let Some(icon) = icon {
            let w = if label.is_empty() {
                0.
            } else {
                self.p.width(label, 13.) + 7.
            };
            self.p
                .icon(icon, b.x + (b.w - w) * 0.5, b.y + b.h * 0.5, 16., ink);
            if !label.is_empty() {
                self.p
                    .center(r(b.x + 20., b.y, b.w - 20., b.h), label, 13., ink);
            }
        } else {
            self.p.center(b, label, 13., ink);
        }
    }

    fn badge(&mut self, x: f32, y: f32, text: &str, good: bool) -> f32 {
        let t = self.p.theme;
        let w = self.p.width(text, 11.5) + 19.;
        let b = r(x, y - 11., w, 22.);
        self.p.fill(b, 7., if good { t.good } else { t.selected });
        self.p
            .center(b, text, 11.5, if good { t.green } else { t.accent });
        w
    }

    fn field(&mut self, b: Rect, key: &'static str, label: &str, hint: &str) {
        let t = self.p.theme;
        let search = key == "search";
        let locked = key == "id"
            && self
                .page
                .form
                .as_ref()
                .is_some_and(|f| f.existing.is_some());
        let (hot, focus) = if locked {
            (false, false)
        } else {
            self.hit(b, Action::Field(key))
        };
        if b.clip(self.p.clip).h <= -22. {
            return;
        }
        if !label.is_empty() {
            self.p
                .title(r(b.x, b.y - 25., b.w, 21.), label, 12.5, t.sub);
        }
        self.p.fill(b, 10., if locked { t.hover } else { t.card });
        self.p.outline(
            b,
            10.,
            if focus || hot { t.accent } else { t.line },
            if focus { 1.65 } else { 1. },
        );
        let inner = if search {
            self.p
                .icon(Icon::Search, b.x + 17., b.y + b.h * 0.5, 17., t.muted);
            if !self.page.filter.is_empty() {
                self.button(
                    r(b.x + b.w - 33., b.y + 4., 28., b.h - 8.),
                    "",
                    Some(Icon::Close),
                    Style::Quiet,
                    Action::ClearSearch,
                );
            }
            r(
                b.x + 34.,
                b.y,
                b.w - if self.page.filter.is_empty() {
                    42.
                } else {
                    66.
                },
                b.h,
            )
        } else {
            r(b.x + 12., b.y, b.w - 24., b.h)
        };
        let value = self.page.text(key);
        if value.is_empty() && (!focus || self.page.edit.pending.is_empty()) {
            self.p.text(
                r(inner.x + 2., inner.y, inner.w - 2., inner.h),
                hint,
                13.,
                t.muted,
            );
        }
        if focus {
            self.p.field_text(inner, &self.page.edit);
        } else if !value.is_empty() {
            self.p
                .text(inner, &value, 14., if locked { t.sub } else { t.text });
        }
    }

    fn select(&mut self, b: Rect, key: &'static str, label: &str, value: &str) {
        let t = self.p.theme;
        let (hot, focus) = self.hit(b, Action::Select(key));
        self.p
            .title(r(b.x, b.y - 25., b.w, 21.), label, 12.5, t.sub);
        self.p.fill(b, 10., if hot { t.hover } else { t.card });
        self.p.outline(
            b,
            10.,
            if focus { t.accent } else { t.line },
            if focus { 1.6 } else { 1. },
        );
        self.p
            .text(r(b.x + 12., b.y, b.w - 42., b.h), value, 14., t.text);
        self.p
            .icon(Icon::Down, b.x + b.w - 19., b.y + b.h / 2., 16., t.muted);
    }

    fn sidebar(&mut self) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let w = self.side;
        let h = self.height;
        let (a, b) = if t.dark {
            (0x1e283b, 0x201f30)
        } else {
            (0xe6f0ff, 0xefedfb)
        };
        self.p.shade(r(0., 0., w, h), 0., a, b, 255);
        self.p.fill(r(w - 1., 0., 1., h), 0., t.line);
        self.p
            .shade(r(20., 23., 36., 36.), 11., 0x1ac1d3, 0x665be5, 255);
        self.p.icon(Icon::Layers, 38., 41., 24., 0xffffff);
        self.p
            .title(r(67., 18., w - 73., 26.), "CyberHand", 17., t.text);
        self.p.text(
            r(67., 41., w - 73., 20.),
            tr("模型配置", "Model settings"),
            12.5,
            t.sub,
        );
        self.field(
            r(16., 82., w - 32., 37.),
            "search",
            "",
            tr("搜索渠道或模型", "Find providers or models"),
        );
        let catalog = &self.page.catalog;
        let sources = catalog.sources().count();
        self.p.title(
            r(22., 136., w - 65., 25.),
            if catalog.inline_file.is_some() {
                tr("模型来源", "Sources")
            } else {
                tr("渠道", "Providers")
            },
            13.,
            t.sub,
        );
        self.p
            .center(r(w - 47., 136., 30., 25.), &sources.to_string(), 13., t.sub);
        self.start(0, r(0., 167., w, h - 245.));
        let mut y = 171. - self.page.scroll[0];
        let current = catalog.source_for(&self.page.current);
        for name in catalog.sources().filter(|p| self.page.matches(p)) {
            let b = r(12., y, w - 26., 57.);
            y += 63.;
            let (hot, focus) = self.hit(b, Action::Provider(name.to_owned()));
            if b.clip(self.p.clip).h <= 0. {
                continue;
            }
            let selected = name == self.page.provider
                && !self
                    .page
                    .form
                    .as_ref()
                    .is_some_and(|f| !f.model && f.existing.is_none());
            if selected {
                self.p
                    .shade(r(b.x, b.y + 2., b.w, b.h), 13., 0x385592, 0x7664bb, 20);
                self.p.fill(b, 13., t.card);
            } else if hot {
                self.p.shade(b, 13., t.card, t.card, 160);
            }
            if focus && self.page.keyboard {
                self.p.outline(b, 13., t.accent, 1.6);
            }
            let (from, to) = gradient(name);
            self.p
                .shade(r(b.x + 11., b.y + 12., 33., 33.), 10., from, to, 255);
            if name.is_empty() {
                self.p
                    .icon(Icon::Layers, b.x + 27.5, b.y + 28.5, 22., 0xffffff);
            } else {
                self.p.center(
                    r(b.x + 11., b.y + 12., 33., 33.),
                    &initials(name),
                    16.,
                    0xffffff,
                );
            }
            self.p.title(
                r(b.x + 55., b.y + 6., b.w - 75., 24.),
                &clean(catalog.source_label(name)),
                14.,
                if selected { t.accent } else { t.text },
            );
            let count = catalog.models(name).count();
            let meta = if name.is_empty() {
                tr("内联模型，只读", "Inline, read-only").into()
            } else if self.page.lang.0 {
                format!("{count} 个模型")
            } else if count == 1 {
                "1 model".into()
            } else {
                format!("{count} models")
            };
            self.p
                .text(r(b.x + 55., b.y + 29., b.w - 70., 20.), &meta, 12., t.muted);
            if current == Some(name) {
                self.p
                    .fill(r(b.x + b.w - 16., b.y + 14., 7., 7.), 3.5, t.green);
            }
        }
        if y == 171. - self.page.scroll[0] {
            self.p.center(
                r(12., y + 4., w - 24., 35.),
                if sources == 0 {
                    tr("暂无渠道", "No providers yet")
                } else {
                    tr("未找到渠道", "No matches")
                },
                13.,
                t.muted,
            );
        }
        self.end(y + 3.);
        if sources == 0 {
            // The empty state already has a primary action. Repeating
            // it in the sidebar would trap Tab on two identical targets.
            return;
        }
        self.button(
            r(16., h - 59., w - 32., 39.),
            tr("添加渠道", "Add provider"),
            Some(Icon::Plus),
            Style::Plain,
            Action::NewProvider,
        );
    }

    fn overview(&mut self) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let x = self.side + 30.;
        let w = self.width - x - 30.;
        let h = self.height;
        let name = &self.page.provider;
        let c = &self.page.catalog;
        if name.is_empty() && c.inline_file.is_none() {
            let y = (h - 72.) / 2.;
            let cx = x + w / 2.;
            self.p.shade(
                r(cx - 30., y - 104., 60., 60.),
                19.,
                0x1ac1d3,
                0x665be5,
                255,
            );
            self.p.icon(Icon::Layers, cx, y - 74., 36., 0xffffff);
            self.p.center(
                r(x, y - 25., w, 34.),
                tr("添加第一个渠道", "Add your first provider"),
                21.,
                t.text,
            );
            self.p.center(
                r(x, y + 15., w, 25.),
                tr(
                    "先设置服务地址和协议，再添加模型。",
                    "Set a base URL and protocol, then add your models.",
                ),
                14.,
                t.sub,
            );
            self.button(
                r(cx - 83., y + 63., 166., 41.),
                tr("添加渠道", "Add provider"),
                Some(Icon::Plus),
                Style::Primary,
                Action::NewProvider,
            );
            self.footer(None);
            return;
        }
        if name.is_empty() {
            self.p
                .title(r(x, 22., w, 39.), c.source_label(name), 24., t.text);
            self.p.text(
                r(x, 67., w, 26.),
                tr(
                    "内联模型可以直接设为主模型。",
                    "You can select an inline profile as your main model.",
                ),
                14.,
                t.sub,
            );
            self.p.text(
                r(x, 95., w, 26.),
                tr(
                    "此处只读。请在文件中编辑 models，然后按 F5 刷新。",
                    "Read-only here. Edit models in this file and press F5 to reload.",
                ),
                13.,
                t.sub,
            );
        } else {
            let p = c.provider(name);
            let title = clean(name);
            self.p.title(r(x, 22., w - 162., 39.), &title, 24., t.text);
            self.button(
                r(x + w - 143., 27., 143., 35.),
                tr("编辑渠道", "Edit provider"),
                Some(Icon::Edit),
                Style::Plain,
                Action::EditProvider,
            );

            let url = p["base_url"].as_str().unwrap_or_default();
            let link = if url.is_empty() {
                tr("由模型指定地址", "Per-model endpoints")
            } else {
                url
            };
            self.p.icon(Icon::Link, x + 9., 80., 17., t.muted);
            self.p.text(r(x + 26., 67., w - 27., 26.), link, 14., t.sub);

            let env = p["api_key_env"].as_str().filter(|k| !k.is_empty());
            let key = c.keys.contains(name);
            let info = match (env, key) {
                (Some(e), true) => format!("{e}  /  {}", tr("本地密钥", "Stored key")),
                (Some(e), _) => e.to_owned(),
                (_, true) => tr("已保存本地密钥", "Local key saved").into(),
                _ => tr("未设置密钥", "No key configured").into(),
            };
            self.p.icon(Icon::Key, x + 9., 108., 17., t.muted);
            self.p
                .text(r(x + 26., 95., w - 26., 26.), &info, 13., t.sub);
        }
        self.p.fill(r(x, 139., w, 1.), 0., t.line);
        let models = self.page.matching_models(name).collect::<Vec<_>>();
        let label = format!("{}  {}", tr("模型", "Models"), models.len());
        self.p.title(r(x, 155., w - 165., 36.), &label, 18., t.text);
        if !name.is_empty() {
            self.button(
                r(x + w - 126., 155., 126., 36.),
                tr("添加模型", "Add model"),
                Some(Icon::Plus),
                Style::Primary,
                Action::NewModel,
            );
        }

        self.start(1, r(self.side, 201., self.width - self.side, h - 264.));
        let mut y = 208. - self.page.scroll[1];
        if models.is_empty() {
            let empty = r(x, y, w, 137.);
            self.p.fill(empty, 15., t.card);
            self.p.outline(empty, 15., t.line, 1.);
            self.p.icon(Icon::Box, x + w / 2., y + 44., 28., t.accent);
            self.p.center(
                r(x + 15., y + 70., w - 30., 26.),
                if self.page.filter.trim().is_empty() {
                    tr(
                        "添加第一个模型以使用此渠道",
                        "Add a model to start using this provider.",
                    )
                } else {
                    tr("没有匹配的模型", "No matching models.")
                },
                14.,
                t.sub,
            );
            y += 148.;
        }
        for (id, m) in models {
            self.model_card(r(x, y, w, 104.), id, m);
            y += 116.;
        }
        self.end(y + 2.);
        self.footer(None);
    }

    fn model_card(&mut self, b: Rect, id: &str, m: &Model) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let (x, y, w) = (b.x, b.y, b.w);
        let selected = id == self.page.current;
        // Inline profiles have no editable row in models.json. Leave the
        // selection button reachable without adding a dead Tab stop.
        let inline = self.page.provider.is_empty();
        let (hot, focus) = if inline {
            (false, false)
        } else {
            self.hit(b, Action::Edit(id.into()))
        };
        let usable = Controls::main_model(m);
        let use_button = r(x + w - if inline { 110. } else { 153. }, y + 17., 89., 34.);
        if b.clip(self.p.clip).h <= 0. {
            if usable && !selected {
                self.hit(use_button, Action::Use(id.into()));
            }
            return;
        }
        self.p
            .shade(r(x, y + 3., w, 104.), 15., 0x304879, 0x304879, 9);
        self.p.fill(b, 15., t.card);
        if selected {
            self.p.shade(b, 15., t.selected, t.card, 125);
        }
        self.p.outline(
            b,
            15.,
            if hot || selected || (focus && self.page.keyboard) {
                t.accent
            } else {
                t.line
            },
            if focus && self.page.keyboard { 2. } else { 1. },
        );
        self.p.fill(r(x + 17., y + 16., 38., 38.), 12., t.selected);
        self.p.icon(Icon::Box, x + 36., y + 35., 22., t.accent);
        let width = use_button.x - x - 75.;
        let title = clean(if inline { id } else { &m.name });
        self.p
            .title(r(x + 68., y + 11., width, 26.), &title, 16., t.text);
        let detail = if inline && m.name != m.id && m.name != id {
            format!(
                "{}   /   {}   /   {}",
                clean(&m.name),
                clean(&m.id),
                api_name(m)
            )
        } else if title == m.id {
            api_name(m)
        } else {
            format!("{}   /   {}", clean(&m.id), api_name(m))
        };
        self.p
            .text(r(x + 68., y + 36., width, 22.), &detail, 12.5, t.muted);
        let mut left = x + 68.;
        left += self.badge(left, y + 78., &clean(&m.kind), false) + 8.;
        let tags = [
            Modality::Text,
            Modality::Image,
            Modality::Audio,
            Modality::Video,
            Modality::LiveAudio,
            Modality::LiveVideo,
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, mode)| m.input.contains(mode))
        .map(|(i, _)| mode_label(i, self.page.lang.0))
        .collect::<Vec<_>>()
        .join(" / ");
        let mut capabilities = format!("{}  {tags}", tr("输入", "Input"));
        if m.tools {
            capabilities.push_str(tr("     工具调用", "     Tools"));
        }
        if let Some(n) = m.context_window {
            capabilities.push_str(&format!("     {} {n}", tr("上下文", "Context")));
        }
        self.p.text(
            r(left, y + 66., (x + w - left - 20.).max(0.), 24.),
            &capabilities,
            12.,
            t.sub,
        );
        if selected {
            self.badge(use_button.x + 2., y + 35., tr("当前主模型", "In use"), true);
        } else if usable {
            self.button(
                use_button,
                tr("设为主模型", "Use model"),
                None,
                Style::Plain,
                Action::Use(id.into()),
            );
        }
        if !inline {
            self.p.icon(
                Icon::Edit,
                x + w - 34.,
                y + 34.,
                17.,
                if hot { t.accent } else { t.muted },
            );
        }
    }

    fn editor(&mut self, f: &Form) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let x = self.side + 30.;
        let w = self.width - x - 30.;
        let h = self.height;
        let new = f.existing.is_none();
        self.button(
            r(x - 6., 23., 36., 36.),
            "",
            Some(Icon::Back),
            Style::Plain,
            Action::Back,
        );
        let title = match (f.model, new) {
            (false, true) => tr("添加渠道", "Add provider"),
            (false, false) => tr("编辑渠道", "Edit provider"),
            (true, true) => tr("添加模型", "Add model"),
            (true, false) => tr("编辑模型", "Edit model"),
        };
        self.p
            .title(r(x + 44., 17., w - 180., 43.), title, 21., t.text);
        let context = if f.model {
            format!("{}   /   {}", clean(&self.page.provider), f.effective_api())
        } else {
            tr(
                "渠道中的模型可单独覆盖默认设置",
                "Individual models can override the provider defaults.",
            )
            .into()
        };
        self.p
            .text(r(x + 44., 52., w - 50., 22.), &context, 12.5, t.muted);
        if f.model && !new {
            self.button(
                r(x + w - 119., 26., 119., 35.),
                tr("复制为新模型", "Duplicate"),
                Some(Icon::Copy),
                Style::Plain,
                Action::Copy,
            );
        }
        self.p.fill(r(x, 86., w, 1.), 0., t.line);
        self.start(1, r(self.side, 87., self.width - self.side, h - 157.));
        let y = 130. - self.page.scroll[1];
        let bottom = if f.model {
            self.model_fields(f, x, y, w)
        } else {
            self.provider_fields(f, x, y, w)
        };
        self.end(bottom + 24.);
        self.footer(Some(f));
    }

    fn provider_fields(&mut self, f: &Form, x: f32, y: f32, w: f32) -> f32 {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let half = (w - 18.) * 0.5;
        let second = x + half + 18.;
        self.field(
            r(x, y, half, 38.),
            "id",
            tr("渠道 ID", "Provider ID"),
            "my-provider",
        );
        self.select(
            r(second, y, half, 38.),
            "api",
            tr("默认协议", "Default protocol"),
            f.effective_api(),
        );
        let hint = endpoint_hint(f.effective_api());
        self.field(
            r(x, y + 79., w, 38.),
            "base_url",
            tr("服务地址", "Base URL"),
            hint,
        );
        let help = match f.effective_api() {
            "anthropic-messages" => tr(
                "填服务根地址，自动追加 /v1/messages",
                "Use the service root. Harness appends /v1/messages.",
            ),
            "qwen-realtime" => tr(
                "使用完整 WSS 路径，模型参数由客户端追加",
                "Use the full WSS path without the model parameter.",
            ),
            _ => tr(
                "保留网关要求的路径前缀，本机服务可以使用 HTTP",
                "Keep the gateway path prefix. Loopback services can use HTTP.",
            ),
        };
        self.p.text(r(x, y + 121., w, 22.), help, 12., t.muted);
        let key = f
            .existing
            .as_ref()
            .is_some_and(|id| self.page.catalog.keys.contains(id));
        let label = if f.clear_key {
            tr(
                "保存后清除本地密钥",
                "The local key will be cleared on save.",
            )
        } else if key {
            tr(
                "已保存，留空保留原密钥",
                "Saved. Leave blank to keep the key.",
            )
        } else {
            tr(
                "可选，仅保存到本机 auth.json",
                "Optional. Stored only in local auth.json.",
            )
        };
        self.field(
            r(x, y + 171., w - if key { 117. } else { 0. }, 38.),
            "secret",
            tr("API 密钥", "API key"),
            label,
        );
        if key {
            self.button(
                r(x + w - 106., y + 171., 106., 38.),
                if f.clear_key {
                    tr("撤销清除", "Undo clear")
                } else {
                    tr("清除密钥", "Clear key")
                },
                None,
                Style::Plain,
                Action::ClearKey,
            );
        }
        self.field(
            r(x, y + 248., w, 38.),
            "api_key_env",
            tr("密钥环境变量", "API key environment variable"),
            "MODEL_API_KEY",
        );
        self.p.text(
            r(x, y + 290., w, 23.),
            tr(
                "变量已设置时优先使用。无需认证时，密钥和变量均可留空。",
                "Environment variables take priority. Leave both blank for an unauthenticated service.",
            ),
            12.,
            t.muted,
        );
        self.field(
            r(x, y + 351., w, 38.),
            "session_header",
            tr("会话请求头（可选）", "Session header (optional)"),
            "X-Session-ID",
        );
        y + 389.
    }

    fn model_fields(&mut self, f: &Form, x: f32, y: f32, w: f32) -> f32 {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let half = (w - 18.) * 0.5;
        let second = x + half + 18.;
        self.field(
            r(x, y, half, 37.),
            "id",
            tr("模型 ID", "Model ID"),
            "model-id",
        );
        self.field(
            r(second, y, half, 37.),
            "name",
            tr("显示名称", "Display name"),
            tr("默认使用模型 ID", "Defaults to model ID"),
        );
        self.select(
            r(x, y + 73., half, 37.),
            "type",
            tr("模型类型", "Model type"),
            f.get("type"),
        );
        let api = if f.get("api").is_empty() {
            format!("{}  {}", tr("继承", "Inherit"), f.inherited)
        } else {
            f.get("api").into()
        };
        self.select(
            r(second, y + 73., half, 37.),
            "api",
            tr("协议", "Protocol"),
            &api,
        );

        for (row, key) in ["input", "output"].into_iter().enumerate() {
            let top = y + 133. + 45. * row as f32;
            let label = if row == 0 {
                tr("输入", "Input")
            } else {
                tr("输出", "Output")
            };
            self.p.title(r(x, top, 59., 32.), label, 13., t.sub);
            let unit = (w - 58. - 5. * 6.) / 6.7;
            let mut left = x + 58.;
            for (i, mode) in MODES.into_iter().enumerate() {
                let width = if i >= 4 { unit * 1.35 } else { unit };
                let b = r(left, top, width, 32.);
                let active = f.has_mode(key, mode);
                let (hot, focus) = self.hit(b, Action::Toggle(key, mode));
                self.p.fill(
                    b,
                    9.,
                    if active {
                        t.selected
                    } else if hot {
                        t.hover
                    } else {
                        t.card
                    },
                );
                self.p.outline(
                    b,
                    9.,
                    if focus || hot {
                        t.accent
                    } else if active {
                        t.selected
                    } else {
                        t.line
                    },
                    if focus { 1.7 } else { 1. },
                );
                let check = active && unit > 78.;
                if check {
                    self.p
                        .icon(Icon::Check, b.x + 13., top + 16., 13., t.accent);
                }
                let text = if check {
                    r(b.x + 14., b.y, b.w - 16., b.h)
                } else {
                    b
                };
                self.p.center(
                    text,
                    mode_label(i, self.page.lang.0),
                    12.5,
                    if active { t.accent } else { t.muted },
                );
                left += width + 6.;
            }
        }

        self.switch(
            r(x, y + 226., half, 32.),
            "tools",
            tr("工具调用", "Tool calling"),
            f.enabled("tools"),
        );
        self.switch(
            r(second, y + 226., half, 32.),
            "web_search",
            tr("服务端搜索", "Hosted search"),
            f.enabled("web_search"),
        );
        self.p.fill(r(x, y + 276., w, 1.), 0., t.line);
        self.field(
            r(x, y + 315., half, 37.),
            "efforts",
            tr("思考强度（逗号分隔）", "Effort levels (comma-separated)"),
            "low, medium, high",
        );
        self.select(
            r(second, y + 315., half, 37.),
            "default_effort",
            tr("默认思考强度", "Default effort"),
            match f.get("default_effort") {
                "" => tr("自动", "Automatic"),
                SERVICE => tr("由服务商决定", "Provider default"),
                s => s,
            },
        );
        let third = (w - 32.) / 3.;
        for (i, (key, label)) in [
            ("context_window", tr("上下文窗口", "Context window")),
            ("max_tokens", tr("最大输出", "Max output tokens")),
            (
                "cache_ttl_minutes",
                tr("缓存时长（分钟）", "Cache TTL (min)"),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            self.field(
                r(x + i as f32 * (third + 16.), y + 389., third, 37.),
                key,
                label,
                tr("未指定", "Not set"),
            );
        }
        let b = r(x, y + 444., w, 39.);
        let (hot, focus) = self.hit(b, Action::Advanced);
        if hot {
            self.p.fill(b, 9., t.hover);
        }
        if focus {
            self.p.outline(b, 9., t.accent, 1.4);
        }
        self.p.icon(
            if f.advanced { Icon::Down } else { Icon::Right },
            x + 11.,
            y + 464.,
            17.,
            t.accent,
        );
        self.p.title(
            r(x + 29., y + 444., w - 30., 39.),
            tr("高级设置", "Advanced settings"),
            13.,
            t.accent,
        );
        if !f.advanced {
            return y + 483.;
        }
        let provider = self.page.catalog.provider(&self.page.provider);
        self.field(
            r(x, y + 521., w, 37.),
            "base_url",
            tr("模型独立地址", "Model base URL"),
            provider["base_url"]
                .as_str()
                .unwrap_or_else(|| endpoint_hint(f.effective_api())),
        );
        self.field(
            r(x, y + 596., half, 37.),
            "api_key_env",
            tr("模型密钥环境变量", "Model key variable"),
            tr("单独地址需独立指定", "Required for private destinations"),
        );
        self.field(
            r(second, y + 596., half, 37.),
            "session_header",
            tr("会话请求头", "Session header"),
            tr("继承渠道", "Inherit from provider"),
        );
        self.switch(
            r(x, y + 652., half, 32.),
            "supports_skydive",
            "Skydive",
            f.enabled("supports_skydive"),
        );
        self.field(
            r(x, y + 721., half, 37.),
            "skydive_url",
            tr("Skydive 流地址", "Skydive URL"),
            "https://",
        );
        self.field(
            r(second, y + 721., half, 37.),
            "jpeg_stream_url",
            tr("JPEG 流地址", "JPEG stream URL"),
            "wss://",
        );
        self.p.title(
            r(x, y + 781., w, 26.),
            tr("每百万 Token 价格", "Price per million tokens"),
            14.,
            t.text,
        );
        for (i, (key, label)) in [
            ("cost_input", tr("输入", "Input")),
            ("cost_output", tr("输出", "Output")),
            ("cost_read", tr("读取缓存", "Cache read")),
            ("cost_write", tr("写入缓存", "Cache write")),
        ]
        .into_iter()
        .enumerate()
        {
            let width = (w - 36.) / 4.;
            self.field(
                r(x + i as f32 * (width + 12.), y + 836., width, 37.),
                key,
                label,
                tr("未知", "Unknown"),
            );
        }
        y + 873.
    }

    fn switch(&mut self, b: Rect, key: &'static str, label: &str, on: bool) {
        let t = self.p.theme;
        let (hot, focus) = self.hit(b, Action::Toggle(key, ""));
        self.p.title(r(b.x, b.y, b.w - 53., b.h), label, 13., t.sub);
        let slider = r(b.x + b.w - 40., b.y + 5., 40., 22.);
        self.p.fill(
            slider,
            11.,
            if on {
                0x4574e2
            } else if t.dark {
                0x495369
            } else {
                0xc7d0e1
            },
        );
        self.p.fill(
            r(
                slider.x + if on { 21. } else { 3. },
                slider.y + 3.,
                16.,
                16.,
            ),
            8.,
            0xffffff,
        );
        if hot || focus {
            self.p.outline(slider.inset(-2.), 13., t.accent, 1.4);
        }
    }

    fn footer(&mut self, form: Option<&Form>) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let x = self.side + 30.;
        let w = self.width - x - 30.;
        let h = self.height;
        let y = h - 70.;
        self.p
            .fill(r(self.side, y, self.width - self.side, 1.), 0., t.line);
        let mut info = x;
        let end = if let Some(f) = form {
            if f.existing.is_some() {
                self.button(
                    r(x - 8., y + 17., 94., 36.),
                    tr("删除", "Delete"),
                    Some(Icon::Trash),
                    Style::Danger,
                    Action::Remove,
                );
                info += 96.;
            }
            self.button(
                r(x + w - 189., y + 16., 78., 38.),
                tr("取消", "Cancel"),
                None,
                Style::Quiet,
                Action::Back,
            );
            self.button(
                r(x + w - 104., y + 16., 104., 38.),
                tr("保存", "Save"),
                Some(Icon::Check),
                Style::Primary,
                Action::Save,
            );
            x + w - 200.
        } else {
            self.button(
                r(x + w - 102., y + 17., 102., 36.),
                tr("刷新", "Reload"),
                Some(Icon::Reload),
                Style::Quiet,
                Action::Reload,
            );
            x + w - 105.
        };
        if let Some((msg, error)) = &self.page.notice {
            if *error {
                // A validation reason must be readable even on small
                // screens. The detail popover can be dismissed with Esc.
                let msg = clean(msg);
                let short = tr("查看详细信息", "View details");
                let long = self.p.width(&msg, 12.5) > end - info;
                self.p.text(
                    r(info, y + 14., end - info, 42.),
                    if long { short } else { &msg },
                    12.5,
                    t.danger,
                );
                if long {
                    self.hit(r(info, y + 14., end - info, 42.), Action::Details);
                }
            } else {
                self.p
                    .text(r(info, y + 14., end - info, 42.), msg, 13., t.green);
            }
        } else if form.is_some() {
            self.p.text(
                r(info, y + 14., end - info, 42.),
                tr("Ctrl+S 保存", "Ctrl+S to save"),
                12.,
                t.muted,
            );
        } else {
            let name = if self.page.current.is_empty() {
                tr("未选择主模型", "No main model selected").into()
            } else {
                format!(
                    "{}   {}",
                    tr("当前主模型", "In use"),
                    clean(&self.page.current)
                )
            };
            self.p
                .text(r(info, y + 14., end - info, 42.), &name, 13., t.sub);
        }
    }

    fn menu(&mut self) {
        let menu = self.page.menu.as_ref().unwrap();
        let t = self.p.theme;
        let a = menu.anchor;
        let rows = menu
            .items
            .len()
            .min(((self.height - 40.) / 33.) as usize)
            .min(11);
        let w = a.w.max(232.).min(self.width - 24.);
        let h = rows as f32 * 33. + 12.;
        let x = a.x.min(self.width - w - 12.);
        let y = if a.y + a.h + 6. + h < self.height {
            a.y + a.h + 6.
        } else {
            (a.y - h - 6.).max(10.)
        };
        let b = r(x, y, w, h);
        // Keep form targets in tab order while a menu is open. Only
        // rows appended after this boundary can receive pointer clicks.
        self.geo.menu_start = Some(self.geo.hits.len());
        self.p.shade(
            r(x - 4., y + 1., w + 8., h + 7.),
            15.,
            0x162d53,
            0x162d53,
            25,
        );
        self.p.fill(b, 12., t.card);
        self.p.outline(b, 12., t.line, 1.);
        let skip = menu
            .index
            .saturating_sub(rows / 2)
            .min(menu.items.len() - rows);
        for (i, (val, label)) in menu.items.iter().enumerate().skip(skip).take(rows) {
            let b = r(x + 6., y + 6. + (i - skip) as f32 * 33., w - 12., 33.);
            let (hot, _) = self.hit(b, Action::Pick(i));
            if i == menu.index || hot {
                self.p.fill(b, 7., if hot { t.hover } else { t.selected });
            }
            if self
                .page
                .form
                .as_ref()
                .is_some_and(|f| f.get(menu.key) == val)
            {
                self.p
                    .icon(Icon::Check, b.x + 15., b.y + 16., 15., t.accent);
            }
            self.p
                .text(r(b.x + 32., b.y, b.w - 43., b.h), label, 13.5, t.text);
        }
    }

    fn confirm(&mut self) {
        let t = self.p.theme;
        let tr = |z, e| self.page.lang.tr(z, e);
        let f = self.page.form.as_ref();
        let detail = matches!(self.page.confirm, Some(Action::Details));
        let (title, note, ok) = match self.page.confirm {
            Some(Action::Details) => (
                tr("请检查配置", "Check settings"),
                self.page
                    .notice
                    .as_ref()
                    .map(|(s, _)| s.as_str())
                    .unwrap_or(""),
                tr("知道了", "OK"),
            ),
            Some(Action::Remove) if f.is_some_and(|f| f.model) => (
                tr("删除模型？", "Remove this model?"),
                tr(
                    "仅移除模型配置，历史会话保持不变。",
                    "Existing conversations will be kept.",
                ),
                tr("删除", "Remove"),
            ),
            Some(Action::Remove) => (
                tr("删除渠道？", "Remove this provider?"),
                tr(
                    "此渠道的所有模型和本地密钥也会被删除。",
                    "This also removes its models and locally stored key.",
                ),
                tr("删除", "Remove"),
            ),
            Some(Action::Save) if f.is_some_and(|f| f.clear_key) => (
                tr("清除本地密钥？", "Clear the stored key?"),
                tr(
                    "保存后仍可使用指定的环境变量。",
                    "Configured environment variables will still take priority.",
                ),
                tr("清除并保存", "Clear and save"),
            ),
            Some(Action::Save) => (
                tr("确认新服务地址", "Confirm new endpoint"),
                tr(
                    "保存后，密钥环境变量将用于新的服务地址。",
                    "The key variable will be used at the new endpoint.",
                ),
                tr("确认保存", "Save changes"),
            ),
            _ => (
                tr("放弃未保存的修改？", "Discard unsaved changes?"),
                tr(
                    "返回编辑可继续完成当前表单。",
                    "Go back to keep editing this form.",
                ),
                tr("放弃修改", "Discard"),
            ),
        };
        self.geo.hits.clear();
        self.p.shade(
            r(0., 0., self.width, self.height),
            0.,
            0x111c32,
            0x111c32,
            100,
        );
        let w = 490.;
        let x = (self.width - w) / 2.;
        let lines = self.p.lines(&clean(note), w - 52., 14.);
        let h = 154. + lines.len() as f32 * 22.;
        let y = (self.height - h) / 2.;
        self.p.fill(r(x, y, w, h), 20., t.card);
        self.p
            .title(r(x + 26., y + 19., w - 52., 35.), title, 19., t.text);
        for (i, line) in lines.iter().enumerate() {
            self.p.text(
                r(x + 26., y + 62. + 22. * i as f32, w - 52., 22.),
                line,
                14.,
                t.sub,
            );
        }
        if !detail {
            self.button(
                r(x + w - 250., y + h - 62., 90., 38.),
                tr("返回编辑", "Go back"),
                None,
                Style::Plain,
                Action::Cancel,
            );
        }
        self.button(
            r(x + w - 150., y + h - 62., 125., 38.),
            ok,
            None,
            if detail || matches!(self.page.confirm, Some(Action::Save)) {
                Style::Primary
            } else {
                Style::Destructive
            },
            if detail {
                Action::Cancel
            } else {
                Action::Confirm
            },
        );
    }
}

fn endpoint_hint(api: &str) -> &'static str {
    // A protocol determines the URL shape, never a vendor or destination.
    // These placeholders are illustrative and cannot become form values.
    match api {
        "qwen-realtime" => "wss://example.com/realtime",
        api if api.starts_with("openai-") => "https://api.example.com/v1",
        _ => "https://api.example.com",
    }
}
