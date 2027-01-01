//! Build the hit map during layout. Scrolled-off rows remain in keyboard
//! order but their pointer targets are clipped to the visible viewport.
use super::{
    draw::{Icon, Ink, Lens, Painter, Rect, r},
    form::{Form, MODES, SERVICE, Tier, api_name},
    page::{Action, Geometry, Hit, Menu, Page, Scroll},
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

pub fn paint(
    p: &mut Painter<'_>,
    page: &Page,
    width: f32,
    height: f32,
    traffic_lights: bool,
) -> Geometry {
    let side = (width * 0.245).clamp(208., 295.).round();
    let mut ui = Ui {
        p,
        page,
        geo: Geometry::default(),
        width,
        height,
        side,
        // Reclaim the old right-hand caption for contextual actions.
        // Move the sidebar content below the lights while the footer
        // and the lower edge of its scroll viewport stay anchored.
        sidebar_drop: if traffic_lights { 28. } else { 0. },
        caption_space: if traffic_lights { 0. } else { 112. },
        area: None,
    };
    ui.p.clear();
    ui.sidebar();
    match &page.form {
        Some(form) => ui.editor(form),
        None => ui.overview(),
    }
    // Append the caption after the form in keyboard order. Both kinds
    // of caption must be covered by the menu and dirty-form guard below.
    if traffic_lights {
        ui.traffic_lights();
    } else {
        ui.caption();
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
    sidebar_drop: f32,
    caption_space: f32,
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
            let thumb = r(view.x + view.w - 9., y, 4., len);
            self.p.wash(thumb, 3., 0x1c315b, 117);
            self.p.wash(thumb.inset(1.), 2., 0xe2f3ff, 111);
            self.geo.scroll[i] = Scroll { view, max, thumb };
        }
    }

    fn button(&mut self, b: Rect, label: &str, icon: Option<Icon>, style: Style, action: Action) {
        let (hot, focus) = self.hit(b, action);
        let radius = b.h * 0.5;
        let surface = match style {
            Style::Primary => Some(Lens::Primary),
            Style::Destructive => Some(Lens::Danger),
            Style::Danger if hot => Some(Lens::Danger),
            Style::Plain | Style::Quiet if hot => Some(Lens::Hover),
            Style::Plain => Some(Lens::Clear),
            Style::Danger => Some(Lens::Caution),
            Style::Quiet => None,
        };
        if let Some(material) = surface {
            self.p.lens(b, radius, material);
            if hot && matches!(style, Style::Primary | Style::Destructive) {
                self.p.wash(b, radius, 0xebfaff, 49);
            }
        }
        if focus && self.page.keyboard {
            self.p.focus(b.inset(-2.), radius + 2.);
        }
        let ink = if !hot && style == Style::Quiet {
            Ink::Body
        } else {
            Ink::Strong
        };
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
        let w = self.p.width(text, 11.5) + 19.;
        let b = r(x, y - 11., w, 22.);
        self.p
            .lens(b, 11., if good { Lens::Positive } else { Lens::Hover });
        self.p.center(b, text, 11.5, Ink::Strong);
        w
    }

    fn field(&mut self, b: Rect, key: &'static str, label: &str, hint: &str) {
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
                .title(r(b.x, b.y - 25., b.w, 21.), label, 12.5, Ink::Body);
        }
        let radius = if search { b.h * 0.5 } else { 15. };
        if locked {
            self.p.wash(b, radius, 0x697ba5, 24);
        } else {
            self.p
                .lens(b, radius, if hot { Lens::Hover } else { Lens::Field });
            if focus {
                self.p.focus(b, radius);
            }
        }
        let inner = if search {
            self.p
                .icon(Icon::Search, b.x + 17., b.y + b.h * 0.5, 17., Ink::Hint);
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
                Ink::Hint,
            );
        }
        if focus {
            self.p.field_text(inner, &self.page.edit);
        } else if !value.is_empty() {
            self.p.text(
                inner,
                &value,
                14.,
                if locked { Ink::Body } else { Ink::Strong },
            );
        }
    }

    fn select(&mut self, b: Rect, key: &'static str, label: &str, value: &str) {
        let (hot, focus) = self.hit(b, Action::Select(key));
        self.p
            .title(r(b.x, b.y - 25., b.w, 21.), label, 12.5, Ink::Body);
        self.p
            .lens(b, 15., if hot { Lens::Hover } else { Lens::Clear });
        if focus {
            self.p.focus(b, 15.);
        }
        self.p
            .text(r(b.x + 12., b.y, b.w - 42., b.h), value, 14., Ink::Strong);
        self.p
            .icon(Icon::Down, b.x + b.w - 19., b.y + b.h / 2., 16., Ink::Hint);
    }

    /// Show the selected levels on separate lenses. The summary has the
    /// same bounds for every selection, including on a narrow window
    /// where only the first level and a count fit. The whole row opens
    /// the picker, never a series of tiny delete targets.
    fn tiers(&mut self, b: Rect, f: &Form, tier: Tier) {
        let speed = tier == Tier::Speed;
        let levels = if speed { &f.speeds } else { &f.efforts };
        let tr = |z, e| self.page.lang.tr(z, e);
        if f.drafts.contains_key(&tier) {
            self.field(
                r(b.x, b.y, b.w - 83., b.h),
                tier.field(),
                if speed {
                    tr("自定义速度", "Custom speed")
                } else {
                    tr("自定义等级", "Custom level")
                },
                if speed {
                    tr("速度名称", "Speed ID")
                } else {
                    tr("等级名称", "Level ID")
                },
            );
            for (offset, icon, style, action) in [
                (76., Icon::Check, Style::Primary, Action::AddTier(tier)),
                (36., Icon::Close, Style::Plain, Action::CancelTier(tier)),
            ] {
                self.button(
                    r(b.x + b.w - offset, b.y + 1., 35., 35.),
                    "",
                    Some(icon),
                    style,
                    action,
                );
            }
            return;
        }
        self.select(
            b,
            tier.key(),
            if speed {
                tr("推理速度（多选）", "Speed tiers (multi-select)")
            } else {
                tr("思考强度（多选）", "Effort levels (multi-select)")
            },
            "",
        );
        if levels.is_empty() {
            self.p.text(
                r(b.x + 12., b.y, b.w - 42., b.h),
                if speed {
                    tr("选择支持的速度", "Select supported speeds")
                } else {
                    tr("选择支持的等级", "Select supported levels")
                },
                13.,
                Ink::Hint,
            );
            return;
        }
        let mut left = b.x + 7.;
        let end = b.x + b.w - 33.;
        for (i, id) in levels.iter().enumerate() {
            let label = clean(if speed {
                self.page.lang.speed(id)
            } else {
                self.page.lang.effort(id)
            });
            let remaining = levels.len() - i;
            let count = format!("+{remaining}");
            let keep = if remaining > 1 {
                self.p.width(&count, 12.) + 21.
            } else {
                0.
            };
            let width = self.p.width(&label, 12.) + 18.;
            let overflow = i > 0 && left + width + keep > end;
            let (text, w) = if overflow {
                (
                    count.clone(),
                    (self.p.width(&count, 12.) + 17.).min(end - left),
                )
            } else {
                (label, width.min(end - left - keep))
            };
            if w < 12. {
                break;
            }
            let chip = r(left, b.y + (b.h - 24.) / 2., w, 24.);
            self.p.lens(
                chip,
                12.,
                if overflow {
                    Lens::Hover
                } else {
                    Lens::Selected
                },
            );
            self.p.center(chip.inset(3.), &text, 12., Ink::Strong);
            if overflow {
                break;
            }
            left += w + 4.;
        }
    }

    fn sidebar(&mut self) {
        let tr = |z, e| self.page.lang.tr(z, e);
        let w = self.side;
        let h = self.height;
        // Float a single translucent navigation lens inside the outer
        // silhouette. The headroom also doubles as the window drag area.
        // The shared shader draws the same contact pointer as the bar.
        self.p
            .lens(r(16., 16., w - 16., h - 32.), 23., Lens::Sidebar);
        self.p.title(
            r(69., 25. + self.sidebar_drop, w - 81., 26.),
            "CyberHand",
            17.,
            Ink::Strong,
        );
        self.p.text(
            r(69., 48. + self.sidebar_drop, w - 81., 20.),
            tr("模型配置", "Model settings"),
            12.5,
            Ink::Body,
        );
        self.field(
            r(27., 83. + self.sidebar_drop, w - 38., 37.),
            "search",
            "",
            tr("搜索渠道或模型", "Find providers or models"),
        );
        let catalog = &self.page.catalog;
        let sources = catalog.sources().count();
        self.p.title(
            r(34., 135. + self.sidebar_drop, w - 80., 25.),
            if catalog.inline_file.is_some() {
                tr("模型来源", "Sources")
            } else {
                tr("渠道", "Providers")
            },
            13.,
            Ink::Body,
        );
        self.p.center(
            r(w - 47., 136. + self.sidebar_drop, 30., 25.),
            &sources.to_string(),
            13.,
            Ink::Body,
        );
        self.start(
            0,
            r(
                16.,
                166. + self.sidebar_drop,
                w - 16.,
                h - 245. - self.sidebar_drop,
            ),
        );
        let first = 171. + self.sidebar_drop - self.page.scroll[0];
        let mut y = first;
        let current = catalog.source_for(&self.page.current);
        for name in catalog.sources().filter(|p| self.page.matches(p)) {
            let b = r(25., y, w - 38., 57.);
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
            if selected || hot {
                self.p.lens(
                    b,
                    18.,
                    if selected {
                        Lens::Selected
                    } else {
                        Lens::Hover
                    },
                );
            }
            if focus && self.page.keyboard {
                self.p.focus(b, 18.);
            }
            let (from, to) = gradient(name);
            self.p
                .lens(r(b.x + 11., b.y + 12., 33., 33.), 12., Lens::Gem(from, to));
            if name.is_empty() {
                self.p
                    .icon(Icon::Layers, b.x + 27.5, b.y + 28.5, 22., Ink::Strong);
            } else {
                self.p.center(
                    r(b.x + 11., b.y + 12., 33., 33.),
                    &initials(name),
                    16.,
                    Ink::Strong,
                );
            }
            self.p.title(
                r(b.x + 55., b.y + 6., b.w - 75., 24.),
                &clean(catalog.source_label(name)),
                14.,
                Ink::Strong,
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
            self.p.text(
                r(b.x + 55., b.y + 29., b.w - 70., 20.),
                &meta,
                12.,
                Ink::Hint,
            );
            if current == Some(name) {
                // The open provider can differ from the one in use.
                // A small saturated bead stays distinct on a pale desktop.
                self.p.lens(
                    r(b.x + b.w - 18., b.y + 14., 9., 9.),
                    4.5,
                    Lens::Gem(0x04d8ae, 0x0087a0),
                );
            }
        }
        if y == first {
            self.p.center(
                r(25., y + 4., w - 38., 35.),
                if sources == 0 {
                    tr("暂无渠道", "No providers yet")
                } else {
                    tr("未找到渠道", "No matches")
                },
                13.,
                Ink::Hint,
            );
        }
        self.end(y + 3.);
        if sources == 0 {
            // The empty state already has a primary action. Repeating
            // it in the sidebar would trap Tab on two identical targets.
            return;
        }
        self.button(
            r(28., h - 67., w - 40., 39.),
            tr("添加渠道", "Add provider"),
            Some(Icon::Plus),
            Style::Plain,
            Action::NewProvider,
        );
    }

    // The shader draws the lights directly over the same composited glass.
    // Putting a second icon into the font mask would invert the desktop
    // over the saturated lens and obscure its hover symbol.
    fn traffic_lights(&mut self) {
        use crate::render::traffic::{Light, SETTINGS};
        for (light, action) in [
            (Light::Close, Action::Close),
            (Light::Minimize, Action::Minimize),
            (Light::Zoom, Action::Maximize),
        ] {
            let [x, y, half] = SETTINGS.cell(light);
            self.hit(r(x - half, y - half, half * 2., half * 2.), action);
        }
    }

    fn caption(&mut self) {
        let x = self.width - 127.;
        self.p.lens(r(x, 24., 102., 34.), 17., Lens::Clear);
        for (i, (action, icon)) in [
            (Action::Minimize, Icon::Minimize),
            (
                Action::Maximize,
                if self.p.maximized {
                    Icon::Restore
                } else {
                    Icon::Maximize
                },
            ),
            (Action::Close, Icon::Close),
        ]
        .into_iter()
        .enumerate()
        {
            let b = r(x + i as f32 * 34., 24., 34., 34.);
            let (hot, focus) = self.hit(b, action);
            if hot {
                self.p.lens(
                    b.inset(2.),
                    15.,
                    if i == 2 { Lens::Danger } else { Lens::Hover },
                );
            }
            if focus && self.page.keyboard {
                self.p.focus(b, 17.);
            }
            self.p.icon(icon, b.x + 17., 41., 15., Ink::Body);
        }
    }

    fn overview(&mut self) {
        let tr = |z, e| self.page.lang.tr(z, e);
        let x = self.side + 30.;
        let w = self.width - x - 30.;
        let h = self.height;
        let name = &self.page.provider;
        let c = &self.page.catalog;
        if name.is_empty() && c.inline_file.is_none() {
            let y = (h - 72.) / 2.;
            let cx = x + w / 2.;
            self.p
                .lens(r(cx - 30., y - 104., 60., 60.), 22., Lens::Primary);
            self.p.icon(Icon::Layers, cx, y - 74., 36., Ink::Strong);
            self.p.center(
                r(x, y - 25., w, 34.),
                tr("添加第一个渠道", "Add your first provider"),
                21.,
                Ink::Strong,
            );
            self.p.center(
                r(x, y + 15., w, 25.),
                tr(
                    "先设置服务地址和协议，再添加模型。",
                    "Set a base URL and protocol, then add your models.",
                ),
                14.,
                Ink::Body,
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
            self.p.title(
                r(x, 22., w - 7. - self.caption_space, 39.),
                c.source_label(name),
                24.,
                Ink::Strong,
            );
            self.p.text(
                r(x, 67., w, 26.),
                tr(
                    "内联模型可以直接设为主模型。",
                    "You can select an inline profile as your main model.",
                ),
                14.,
                Ink::Body,
            );
            self.p.text(
                r(x, 95., w, 26.),
                tr(
                    "此处只读。请在文件中编辑 models，然后按 F5 刷新。",
                    "Read-only here. Edit models in this file and press F5 to reload.",
                ),
                13.,
                Ink::Body,
            );
        } else {
            let p = c.provider(name);
            let title = clean(name);
            self.p.title(
                r(x, 22., w - 150. - self.caption_space, 39.),
                &title,
                24.,
                Ink::Strong,
            );
            self.button(
                r(x + w - 132. - self.caption_space, 24., 132., 34.),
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
            self.p.icon(Icon::Link, x + 9., 80., 17., Ink::Hint);
            self.p
                .text(r(x + 26., 67., w - 27., 26.), link, 14., Ink::Body);

            let env = p["api_key_env"].as_str().filter(|k| !k.is_empty());
            let key = c.keys.contains(name);
            let info = match (env, key) {
                (Some(e), true) => format!("{e}  /  {}", tr("本地密钥", "Stored key")),
                (Some(e), _) => e.to_owned(),
                (_, true) => tr("已保存本地密钥", "Local key saved").into(),
                _ => tr("未设置密钥", "No key configured").into(),
            };
            self.p.icon(Icon::Key, x + 9., 108., 17., Ink::Hint);
            self.p
                .text(r(x + 26., 95., w - 26., 26.), &info, 13., Ink::Body);
        }
        self.p.rule(r(x, 139., w, 1.));
        let models = self.page.matching_models(name).collect::<Vec<_>>();
        let label = format!("{}  {}", tr("模型", "Models"), models.len());
        self.p
            .title(r(x, 155., w - 165., 36.), &label, 18., Ink::Strong);
        if !name.is_empty() {
            self.button(
                r(x + w - 126., 155., 126., 36.),
                tr("添加模型", "Add model"),
                Some(Icon::Plus),
                Style::Primary,
                Action::NewModel,
            );
        }

        // At the default height four cards fit between the header and
        // footer. Clip in the gap so a fifth rim cannot touch the rule.
        self.start(
            1,
            r(self.side, 201., self.width - self.side - 12., h - 279.),
        );
        let mut y = 208. - self.page.scroll[1];
        if models.is_empty() {
            let empty = r(x, y, w, 137.);
            self.p.lens(empty, 21., Lens::Clear);
            self.p
                .icon(Icon::Box, x + w / 2., y + 44., 28., Ink::Strong);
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
                Ink::Body,
            );
            y += 148.;
        }
        for (id, m) in models {
            self.model_card(r(x, y, w, 98.), id, m);
            y += 108.;
        }
        self.end(y - 2.);
        self.footer(None);
    }

    fn model_card(&mut self, b: Rect, id: &str, m: &Model) {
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
        self.p.lens(
            b,
            21.,
            if selected {
                Lens::Selected
            } else if hot {
                Lens::Hover
            } else {
                Lens::Clear
            },
        );
        if focus && self.page.keyboard {
            self.p.focus(b, 21.);
        }
        let mark = if selected {
            Lens::Positive
        } else {
            Lens::Hover
        };
        self.p.lens(r(x + 17., y + 16., 38., 38.), 14., mark);
        self.p.icon(
            if selected { Icon::Check } else { Icon::Box },
            x + 36.,
            y + 35.,
            22.,
            Ink::Strong,
        );
        let width = use_button.x - x - 75.;
        let title = clean(if inline { id } else { &m.name });
        self.p
            .title(r(x + 68., y + 11., width, 26.), &title, 16., Ink::Strong);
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
            .text(r(x + 68., y + 36., width, 22.), &detail, 12.5, Ink::Hint);
        let mut left = x + 68.;
        left += self.badge(left, y + 74., &clean(&m.kind), false) + 8.;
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
            r(left, y + 62., (x + w - left - 20.).max(0.), 24.),
            &capabilities,
            12.,
            Ink::Body,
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
                if hot { Ink::Strong } else { Ink::Hint },
            );
        }
    }

    fn editor(&mut self, f: &Form) {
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
        self.p.title(
            r(x + 44., 17., w - 177. - self.caption_space, 43.),
            title,
            21.,
            Ink::Strong,
        );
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
            .text(r(x + 44., 56., w - 50., 22.), &context, 12.5, Ink::Hint);
        if f.model && !new {
            self.button(
                r(x + w - 121. - self.caption_space, 24., 119., 34.),
                tr("复制为新模型", "Duplicate"),
                Some(Icon::Copy),
                Style::Plain,
                Action::Copy,
            );
        }
        self.p.rule(r(x, 86., w, 1.));
        self.start(1, r(self.side, 87., self.width - self.side - 12., h - 157.));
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
        self.p.text(r(x, y + 121., w, 22.), help, 12., Ink::Hint);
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
            Ink::Hint,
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
            self.p.title(r(x, top, 59., 32.), label, 13., Ink::Body);
            let unit = (w - 58. - 5. * 6.) / 6.7;
            let mut left = x + 58.;
            for (i, mode) in MODES.into_iter().enumerate() {
                let width = if i >= 4 { unit * 1.35 } else { unit };
                let b = r(left, top, width, 32.);
                let active = f.has_mode(key, mode);
                let (hot, focus) = self.hit(b, Action::Toggle(key, mode));
                let material = if active {
                    Lens::Selected
                } else if hot {
                    Lens::Hover
                } else {
                    Lens::Clear
                };
                self.p.lens(b, 14., material);
                if focus {
                    self.p.focus(b, 14.);
                }
                let check = active && unit > 78.;
                if check {
                    self.p
                        .icon(Icon::Check, b.x + 13., top + 16., 13., Ink::Strong);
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
                    if active { Ink::Strong } else { Ink::Hint },
                );
                left += width + 6.;
            }
        }

        // Capability and activation live in different places. This form
        // declares support only. The active profile owns the runtime switch.
        // Wrap the last control before an English label could hit its knob.
        let eligible = f.can_offer_persistent();
        let wrap = eligible && w < 510.;
        let column = if eligible && !wrap {
            (w - 32.) / 3.
        } else {
            half
        };
        self.switch(
            r(x, y + 226., column, 32.),
            "tools",
            tr("工具调用", "Tool calling"),
            f.enabled("tools"),
        );
        self.switch(
            r(x + column + 16., y + 226., column, 32.),
            "web_search",
            tr("服务端搜索", "Hosted search"),
            f.enabled("web_search"),
        );
        if eligible {
            let (left, top) = if wrap {
                (x, y + 268.)
            } else {
                (x + 2. * (column + 16.), y + 226.)
            };
            self.switch(
                r(left, top, column, 32.),
                "supports_persistent",
                tr("支持持续模式", "Persistent"),
                f.enabled("supports_persistent"),
            );
        }
        let y = y + if wrap { 42. } else { 0. };
        self.p.rule(r(x, y + 276., w, 1.));
        self.tiers(r(x, y + 315., half, 37.), f, Tier::Effort);
        self.select(
            r(second, y + 315., half, 37.),
            "default_effort",
            tr("默认思考强度", "Default effort"),
            match f.get("default_effort") {
                "" => tr("自动", "Automatic"),
                SERVICE => tr("由服务商决定", "Provider default"),
                s => self.page.lang.effort(s),
            },
        );
        // HTTP-only tiers share the effort chips and keyboard gestures.
        // A voice or realtime deployment never reserves a blank row.
        let y = if f.can_offer_speeds() {
            self.tiers(r(x, y + 389., half, 37.), f, Tier::Speed);
            self.select(
                r(second, y + 389., half, 37.),
                "default_speed",
                tr("默认速度", "Default speed"),
                match f.get("default_speed") {
                    "" => tr("服务商默认", "Provider default"),
                    s => self.page.lang.speed(s),
                },
            );
            y + 74.
        } else {
            y
        };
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
            self.p.lens(b, 14., Lens::Hover);
        }
        if focus {
            self.p.focus(b, 14.);
        }
        self.p.icon(
            if f.advanced { Icon::Down } else { Icon::Right },
            x + 11.,
            y + 464.,
            17.,
            Ink::Strong,
        );
        self.p.title(
            r(x + 29., y + 444., w - 30., 39.),
            tr("高级设置", "Advanced settings"),
            13.,
            Ink::Strong,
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
            Ink::Strong,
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
        let (hot, focus) = self.hit(b, Action::Toggle(key, ""));
        self.p
            .title(r(b.x, b.y, b.w - 53., b.h), label, 13., Ink::Body);
        let slider = r(b.x + b.w - 40., b.y + 5., 40., 22.);
        self.p
            .lens(slider, 11., if on { Lens::Primary } else { Lens::Field });
        let knob = r(
            slider.x + if on { 21. } else { 3. },
            slider.y + 3.,
            16.,
            16.,
        );
        self.p.lens(knob, 8., Lens::Gem(0xffffff, 0xe3ebff));
        if hot || focus {
            self.p.focus(slider.inset(-2.), 13.);
        }
    }

    fn footer(&mut self, form: Option<&Form>) {
        let tr = |z, e| self.page.lang.tr(z, e);
        let x = self.side + 30.;
        let w = self.width - x - 30.;
        let h = self.height;
        let y = h - 70.;
        self.p.rule(r(x, y, w, 1.));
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
            // Glyph color follows the desktop, including inside status
            // messages. Use both shape and tint to distinguish failure
            // from success instead of relying on red or green text.
            let (material, icon) = if *error {
                (Lens::Danger, Icon::Alert)
            } else {
                (Lens::Positive, Icon::Check)
            };
            self.p.lens(r(info, y + 24., 22., 22.), 11., material);
            self.p.icon(icon, info + 11., y + 35., 15., Ink::Strong);
            info += 30.;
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
                    Ink::Strong,
                );
                if long {
                    let b = r(info - 30., y + 14., end - info + 30., 42.);
                    let (hot, focus) = self.hit(b, Action::Details);
                    if hot || focus {
                        self.p.focus(b.inset(-1.), 15.);
                    }
                }
            } else {
                self.p
                    .text(r(info, y + 14., end - info, 42.), msg, 13., Ink::Strong);
            }
        } else if form.is_some() {
            self.p.text(
                r(info, y + 14., end - info, 42.),
                if cfg!(target_os = "macos") {
                    tr("⌘S 保存", "⌘S to save")
                } else {
                    tr("Ctrl+S 保存", "Ctrl+S to save")
                },
                12.,
                Ink::Hint,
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
                .text(r(info, y + 14., end - info, 42.), &name, 13., Ink::Body);
        }
    }

    fn menu(&mut self) {
        let menu = self.page.menu.as_ref().unwrap();
        let a = menu.anchor;
        // Keep the caption and footer clear even at minimum height. The
        // protocol picker fits all eleven rows by tightening their pitch
        // slightly. If neither side is tall enough, center the glass over
        // the field and keep it stationary while the selection changes.
        let top = 66.;
        let bottom = self.height - 74.;
        let rows = menu.items.len().min(Menu::ROWS);
        let pitch = ((bottom - top - 12.) / rows as f32).min(33.);
        let w = a.w.max(232.).min(self.width - 36.);
        let h = rows as f32 * pitch + 12.;
        let x = a.x.min(self.width - w - 18.);
        let y = if a.y + a.h + 6. + h <= bottom {
            a.y + a.h + 6.
        } else if a.y - h - 6. >= top {
            a.y - h - 6.
        } else {
            (a.y + (a.h - h) * 0.5).clamp(top, (bottom - h).max(top))
        };
        let b = r(x, y, w, h);
        // Keep form targets in tab order while a menu is open. Only
        // rows appended after this boundary can receive pointer clicks.
        self.geo.menu_start = Some(self.geo.hits.len());
        self.p.popover(b, 19.);
        let skip = menu.first;
        let multi = matches!(menu.key, "efforts" | "speeds");
        for (i, (val, label)) in menu.items.iter().enumerate().skip(skip).take(rows) {
            let b = r(x + 6., y + 6. + (i - skip) as f32 * pitch, w - 12., pitch);
            let (hot, _) = self.hit(b, Action::Pick(i));
            let checked = self.page.form.as_ref().is_some_and(|f| {
                if menu.key == "speeds" {
                    f.speeds.contains(val)
                } else if multi {
                    f.has_effort(val)
                } else {
                    f.get(menu.key) == val
                }
            });
            if hot || (i == menu.index && (!multi || self.page.keyboard)) {
                self.p
                    .lens(b, 14., if hot { Lens::Hover } else { Lens::Selected });
            }
            if multi && val.is_empty() {
                self.p.rule(r(b.x + 9., b.y, b.w - 18., 1.));
                self.p
                    .icon(Icon::Plus, b.x + 15., b.y + pitch * 0.5, 15., Ink::Strong);
            } else if checked {
                if multi {
                    self.p.lens(
                        r(b.x + 5., b.y + pitch * 0.5 - 10., 20., 20.),
                        10.,
                        Lens::Primary,
                    );
                }
                self.p
                    .icon(Icon::Check, b.x + 15., b.y + pitch * 0.5, 15., Ink::Strong);
            }
            self.p
                .text(r(b.x + 32., b.y, b.w - 43., b.h), label, 13.5, Ink::Strong);
        }
        if menu.items.len() > rows {
            let scale = (h - 24.) / menu.items.len() as f32;
            self.p.wash(
                r(
                    x + w - 8.,
                    y + 12. + skip as f32 * scale,
                    3.,
                    rows as f32 * scale,
                ),
                1.5,
                0x5974ae,
                133,
            );
        }
    }

    fn confirm(&mut self) {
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
        // De-emphasize the inactive form without darkening the
        // translucent dialog or drawing a rectangular desktop scrim.
        for coverage in &mut self.p.fonts.line.mask {
            *coverage /= 3;
        }
        self.p
            .wash(r(0., 0., self.width, self.height), 0., 0x18264a, 28);
        let w = 490.;
        let x = (self.width - w) / 2.;
        let lines = self.p.lines(&clean(note), w - 52., 14.);
        let h = 154. + lines.len() as f32 * 22.;
        let y = (self.height - h) / 2.;
        self.p.popover(r(x, y, w, h), 26.);
        self.p
            .title(r(x + 26., y + 19., w - 52., 35.), title, 19., Ink::Strong);
        for (i, line) in lines.iter().enumerate() {
            self.p.text(
                r(x + 26., y + 62. + 22. * i as f32, w - 52., 22.),
                line,
                14.,
                Ink::Body,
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
