//! Keep the user's raw definitions and the resolved catalog separate.
//! Only the former can be saved without baking inherited defaults into
//! individual models. Opening a form never contacts a provider.
use super::{
    Language,
    form::{APIS, Form},
    jsonc,
};
use crate::{
    controls::{AppSettings, Controls},
    settings::{Setting, document::File},
    transcription::Transcription,
};
use anyhow::{Context, Result, bail, ensure};
use cyberhand_config::{Config, Model};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const EMPTY: &str = "{\n  \"providers\": {}\n}\n";
const NO_KEYS: &str = "{}\n";

pub struct Catalog {
    home: PathBuf,
    file: File,
    auth: File,
    local: Value,
    pub names: BTreeSet<String>,
    // Only user-defined providers belong to names. The inline section points
    // to a separate document which this editor never writes or deletes.
    pub inline_file: Option<&'static str>,
    pub keys: BTreeSet<String>,
    pub config: Config,
}

fn row<'a>(root: &'a Value, name: &str, id: &str) -> Option<&'a Value> {
    root["providers"][name]["models"]
        .as_array()?
        .iter()
        .find(|m| m["id"] == id)
}

fn base(provider: &Value) -> &str {
    provider["base_url"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
}

fn credentials(text: &str) -> Result<Value> {
    // Malformed credential files can contain a key in any position.
    // None of the decoder's errors are safe to return to the window.
    let msg = "Check auth.json or auth.jsonc";
    let value = jsonc::parse(text).map_err(|_| anyhow::anyhow!(msg))?;
    let entries = value.as_object().context(msg)?;
    ensure!(
        entries
            .values()
            .all(|v| v.as_object().is_some_and(|o| o.len() == 1) && v["api_key"].is_string()),
        "{msg}"
    );
    Ok(value)
}

fn address(url: &str, ws: bool, lang: Language) -> Result<()> {
    ensure!(
        crate::voice::endpoint(url, ws).is_ok_and(|(u, _)| u.query().is_none()),
        "{}",
        if ws {
            lang.tr(
                "请填写 WSS 地址，本机可用 WS，勿含密钥或查询参数",
                "Use WSS or local WS without credentials or a query.",
            )
        } else {
            lang.tr(
                "请填写 HTTPS 地址，本机可用 HTTP，勿含密钥或查询参数",
                "Use HTTPS or local HTTP without credentials or a query.",
            )
        }
    );
    Ok(())
}

impl Catalog {
    pub fn check(&self) -> Result<()> {
        self.file.check()?;
        self.auth.check()
    }

    pub fn open(home: &Path) -> Result<Self> {
        let file = File::open(home, "models")?;
        let auth = File::open(home, "auth")?;
        let local =
            jsonc::parse(file.source(EMPTY)).context("Check models.json or models.jsonc")?;
        let config = Config::with_catalog(home, local.clone())?;
        let inline_file = if config.models.keys().any(|id| !id.contains('/')) {
            Some(if home.join("config.jsonc").try_exists()? {
                "config.jsonc"
            } else {
                "config.json"
            })
        } else {
            None
        };
        let names = local["providers"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.keys().cloned())
            .collect();
        let keys = credentials(auth.source(NO_KEYS))?
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        Ok(Self {
            home: home.to_owned(),
            file,
            auth,
            local,
            names,
            inline_file,
            keys,
            config,
        })
    }

    pub fn provider(&self, name: &str) -> &Value {
        &self.local["providers"][name]
    }

    pub fn api(&self, name: &str) -> &str {
        self.provider(name)["api"].as_str().unwrap_or(APIS[0])
    }

    pub fn definition(&self, name: &str, id: &str) -> &Value {
        row(&self.local, name, id).unwrap_or(&Value::Null)
    }

    // Provider IDs cannot be empty. An empty selection means there is
    // no editable provider, including when viewing the inline file. Its
    // filename stays a label so a real channel may use the same name.
    pub fn sources(&self) -> impl Iterator<Item = &str> {
        self.names
            .iter()
            .map(String::as_str)
            .chain(self.inline_file.map(|_| ""))
    }

    pub fn source_label<'a>(&self, name: &'a str) -> &'a str {
        if name.is_empty() {
            self.inline_file.unwrap_or_default()
        } else {
            name
        }
    }

    pub fn source_for(&self, id: &str) -> Option<&str> {
        self.config.models.get(id).map(|m| {
            if id.contains('/') {
                m.provider.as_str()
            } else {
                ""
            }
        })
    }

    pub fn models<'a>(&'a self, name: &str) -> impl Iterator<Item = (&'a str, &'a Model)> {
        // Qualified names use only the first slash as a separator. A
        // router may itself publish models such as vendor/model-v2.
        let inline = name.is_empty();
        let prefix = if inline {
            String::new()
        } else {
            format!("{name}/")
        };
        self.config
            .models
            .range(prefix.clone()..)
            .take_while(move |(k, _)| k.starts_with(&prefix))
            .filter(move |(k, _)| !inline || !k.contains('/'))
            .map(|(k, m)| (k.as_str(), m))
    }

    fn proposal(&self, name: &str, form: &Form, remove: bool, lang: Language) -> Result<Value> {
        let id = form.get("id").trim();
        let mut next = self.local.clone();
        let providers = next
            .as_object_mut()
            .context("Expected a catalog object")?
            .entry("providers")
            .or_insert(json!({}))
            .as_object_mut()
            .context("Expected providers")?;
        // IDs are stable references in journals, profiles, and speech
        // settings. A copy gets a new ID and never rewrites those links.
        ensure!(
            form.existing.as_deref().is_none_or(|key| key == id),
            "ID changed"
        );
        if remove {
            ensure!(
                form.existing.is_some() && self.names.contains(name),
                "Nothing to remove"
            );
            if form.model {
                let p = providers.get_mut(name).unwrap();
                let models = p["models"].as_array_mut().unwrap();
                models.retain(|m| m["id"] != id);
                if models.is_empty() {
                    p.as_object_mut().unwrap().remove("models");
                }
            } else {
                providers.remove(name);
            }
        } else if form.model {
            ensure!(self.names.contains(name), "Unknown provider");
            ensure!(
                form.existing.is_some()
                    || !self.config.models.contains_key(&format!("{name}/{id}")),
                "{}",
                lang.tr("这个模型 ID 已存在", "This model ID is already in use.")
            );
            let raw = row(&self.local, name, id).cloned().unwrap_or_default();
            let fields = form.fields(raw, lang)?;
            let provider = providers.get_mut(name).unwrap().as_object_mut().unwrap();
            let models = provider
                .entry("models")
                .or_insert(json!([]))
                .as_array_mut()
                .unwrap();
            if let Some(existing) = models.iter_mut().find(|m| m["id"] == id) {
                *existing = fields;
            } else {
                models.push(fields);
            }
        } else {
            ensure!(
                form.existing.is_some() || !self.names.contains(name),
                "{}",
                lang.tr("这个渠道 ID 已存在", "This provider ID is already in use.")
            );
            ensure!(
                form.existing.is_some() || !self.keys.contains(name),
                "{}",
                lang.tr(
                    "auth.json 中已有同名密钥，请换一个渠道 ID",
                    "A stored key already uses this ID. Choose another ID."
                )
            );
            let old = providers.get(name).cloned().unwrap_or_default();
            let fields = form.fields(old, lang)?;
            let url = form.get("base_url").trim();
            ensure!(
                !url.is_empty()
                    || (form.existing.is_some() && base(self.provider(name)).is_empty()),
                "{}",
                lang.tr("请填写服务地址", "Enter a base URL.")
            );
            if !url.is_empty() {
                address(url, form.effective_api() == "qwen-realtime", lang)?;
            }
            providers.insert(name.into(), fields);
        }
        Ok(next)
    }

    // A stale selection can prevent the first load from populating the
    // picker. Validate a replacement against the new catalog, including
    // all other app settings, before persisting this one explicit choice.
    pub(super) fn recover_selection(&self, id: &str) -> Result<()> {
        self.check()?;
        let mut app: AppSettings = cyberhand_config::read_jsonc(&self.home, "app")?;
        app.model = Some(id.to_owned());
        // Inline profiles live outside the two editable files. They may
        // have disappeared since the catalog window was opened.
        let config = Config::read(&self.home)?;
        let replacement = Controls::profiles_for(&self.home, &config, &app)?;
        ensure!(
            replacement.selected == id
                && !id.is_empty()
                && config.models.get(id) == self.config.models.get(id),
            "unknown or incompatible main model"
        );
        Setting::Model(id.to_owned()).save(&self.home)
    }

    // Validate both the on-disk selection and the one in use. They
    // differ after an S-only choice. Never drop a recording, quietly
    // switch models or rewrite references to make a deletion succeed.
    pub(super) fn check_profiles(
        &self,
        config: &Config,
        live: &Controls,
        lang: Language,
    ) -> Result<Option<Controls>> {
        let app: AppSettings = cyberhand_config::read_jsonc(&self.home, "app")?;
        let tr = |z, e| lang.tr(z, e);
        for id in [app.model.as_deref(), Some(&live.selected)]
            .into_iter()
            .flatten()
        {
            if self.config.models.get(id).is_some_and(Controls::main_model) {
                ensure!(
                    config.models.get(id).is_some_and(Controls::main_model),
                    "{}",
                    tr("请先切换 Harness 主模型", "Switch the Harness model first.")
                );
            }
        }
        if let Some(speech) = &app.speech {
            let valid = |c: &Config| {
                c.models.get(&speech.model).is_some_and(|m| {
                    cyberhand::model_api::Speech::validate(m, &speech.voice).is_ok()
                })
            };
            ensure!(
                !valid(&self.config) || valid(config),
                "{}",
                tr(
                    "请先更改 app.json 的 speech 设置",
                    "Change speech in app.json first."
                )
            );
        }
        if let Some(service @ Transcription::Model { .. }) = &app.transcription {
            ensure!(
                service.validate_profile(&self.config).is_err()
                    || service.validate_profile(config).is_ok(),
                "{}",
                tr(
                    "请先更改 app.json 的 transcription 设置",
                    "Change transcription in app.json first."
                )
            );
        }
        for (role, id, effort, speed) in [
            (
                "agent.model",
                &config.agent.model,
                &config.agent.effort,
                &config.agent.speed,
            ),
            (
                "exec.model",
                &config.exec.model,
                &config.exec.effort,
                &config.exec.speed,
            ),
        ] {
            if id.is_empty() || !self.config.models.contains_key(id) {
                continue;
            }
            let used = lang.tr(
                "请先更改引用或保留模型能力",
                "Switch this profile first or keep its capabilities.",
            );
            let old = &self.config.models[id];
            let m = config
                .models
                .get(id)
                .with_context(|| format!("{role}  {used}"))?;
            ensure!(
                !Controls::main_model(old) || Controls::main_model(m),
                "{role}  {used}"
            );
            if let Some(tier) = speed {
                ensure!(
                    !old.speeds.contains(tier) || m.speeds.contains(tier),
                    "{role}  {used}"
                );
            }
            if let Some(level) = effort {
                ensure!(
                    !old.efforts.contains(level) || m.efforts.contains(level),
                    "{role}  {used}"
                );
            }
        }
        // Do not silently replace an explicitly saved speed with the
        // provider default. Users can reset it before removing support.
        for (id, speed) in &app.speeds {
            if let (Some(tier), Some(model), Some(old)) =
                (speed, config.models.get(id), self.config.models.get(id))
            {
                ensure!(
                    !old.speeds.contains(tier) || model.speeds.contains(tier),
                    "{}",
                    lang.tr(
                        "请先在 /speed 重置已选速度",
                        "Reset the saved speed in /speed first."
                    )
                );
            }
        }
        for (id, level) in &app.efforts {
            if let (Some(level), Some(model), Some(old)) =
                (level, config.models.get(id), self.config.models.get(id))
            {
                ensure!(
                    !old.efforts.contains(level) || model.efforts.contains(level),
                    "{}",
                    lang.tr(
                        "请先在 /effort 重置已选强度",
                        "Reset the saved level in /effort first."
                    )
                );
            }
        }
        let hint = lang.tr(
            "请检查使用中的主模型、强度、速度或语音服务",
            "Check the selected model, effort, speed and speech services.",
        );
        let saved = Controls::profiles_for(&self.home, config, &app).context(hint)?;
        if live.failed {
            // A provider and its first model are separate writes. When
            // the saved reference was already broken, permit the first
            // write, but keep the failed runtime inactive until all of
            // its references resolve. Never invent a fallback model.
            if !saved.valid() && !Controls::profiles_for(&self.home, &self.config, &app)?.valid() {
                return Ok(None);
            }
            ensure!(saved.valid(), "{hint}");
            return Ok(Some(saved));
        }
        // A pre-existing stale reference may need several edits before
        // it resolves. Do not suppress a valid replacement list meanwhile.
        ensure!(
            saved.valid() || !Controls::profiles_for(&self.home, &self.config, &app)?.valid(),
            "{hint}"
        );
        live.refreshed(&self.home, config).map(Some).context(hint)
    }

    pub fn save(
        &self,
        provider: &str,
        form: &Form,
        remove: bool,
        live: &Controls,
        lang: Language,
    ) -> Result<(String, Option<Controls>)> {
        let name = if form.model {
            provider
        } else {
            form.get("id").trim()
        };
        let next = self.proposal(name, form, remove, lang)?;
        let config = Config::with_catalog(&self.home, next.clone())?;
        // The draft can only edit providers. Resolving it also reads
        // config.json, whose inline routes and defaults may have changed
        // after the editor opened. Compare those inputs before writing
        // either document. F5 explicitly adopts a newer catalog.
        fn inline(config: &Config) -> impl Iterator<Item = (&String, &Model)> {
            config.models.iter().filter(|(id, _)| !id.contains('/'))
        }
        ensure!(
            (live.failed || live.loaded.matches_catalog(&self.config))
                && self.config.exec == config.exec
                && self.config.agent.model == config.agent.model
                && self.config.agent.effort == config.agent.effort
                && self.config.agent.speed == config.agent.speed
                && self.config.agent.ultrahand == config.agent.ultrahand
                && self.config.agent.persistent == config.agent.persistent
                && inline(&self.config).eq(inline(&config)),
            "{}",
            lang.tr(
                "模型配置已变更，请按 F5 刷新后再编辑",
                "Model settings changed. Press F5 to reload before editing."
            )
        );
        if !remove {
            // Inline aliases also populate Model.provider. Only qualified
            // keys refer to deployments owned by the edited provider.
            for (_, model) in config.models.iter().filter(|(k, m)| {
                k.contains('/')
                    && m.provider == name
                    && (!form.model || m.id == form.get("id").trim())
            }) {
                if !model.base_url.is_empty()
                    || (form.model
                        && model.skydive_url.is_empty()
                        && model.jpeg_stream_url.is_empty())
                {
                    address(
                        &model.base_url,
                        model.api
                            == cyberhand_config::Api::Language(
                                cyberhand_config::LanguageApi::QwenRealtime,
                            ),
                        lang,
                    )?;
                }
                if !model.skydive_url.is_empty() {
                    address(&model.skydive_url, false, lang)?;
                }
                if !model.jpeg_stream_url.is_empty() {
                    address(&model.jpeg_stream_url, true, lang)?;
                }
                ensure!(
                    !model.supports_skydive
                        || (model.input.contains(&cyberhand_config::Modality::Video)
                            && !model.skydive_url.is_empty()),
                    "{}",
                    lang.tr(
                        "Skydive 需要视频输入和流地址",
                        "Skydive needs video input and a stream URL."
                    )
                );
            }
        }
        let profiles = self.check_profiles(&config, live, lang)?;
        let stored = self.keys.contains(name);
        let deleting = remove && !form.model;
        let clear = stored && (deleting || (!remove && form.clear_key));
        let new_key = !remove && !form.secret.is_empty();
        if !form.model && !remove {
            let url = form.get("base_url").trim();
            let moved = base(self.provider(name)) != url.trim_end_matches('/');
            ensure!(
                !stored || clear || !moved,
                "{}",
                lang.tr(
                    "更改地址前请清除旧密钥",
                    "Clear the previous key before changing the address."
                )
            );
            if new_key {
                ensure!(
                    !clear
                        && !form.secret.trim().is_empty()
                        && http::HeaderValue::from_str(&form.secret).is_ok(),
                    "{}",
                    lang.tr("请检查密钥格式", "Check the API key format.")
                );
            }
        }
        let doc = (self.local != next)
            .then(|| jsonc::edit(self.file.source(EMPTY), &next))
            .transpose()?;
        let keys = if clear || new_key {
            let mut auth = credentials(self.auth.source(NO_KEYS))?;
            if clear {
                auth.as_object_mut().unwrap().remove(name);
            } else {
                auth[name] = json!({"api_key":form.secret.as_str()});
            }
            Some(
                jsonc::edit(self.auth.source(NO_KEYS), &auth)
                    .map_err(|_| anyhow::anyhow!("Check auth.json or auth.jsonc"))?,
            )
        } else {
            None
        };

        self.check()?;
        // Revoke before changing a destination. Conversely, install a new
        // credential only after its intended endpoint is on disk. There
        // is no atomic rename across two files, so a second-file failure
        // can at worst leave a key missing, never routed to an old URL.
        let write = |file: &File, value: &Option<Zeroizing<String>>| -> Result<()> {
            if let Some(s) = value {
                file.replace(s)?;
            }
            Ok(())
        };
        if clear {
            write(&self.auth, &keys)?;
            if let Err(e) = write(&self.file, &doc) {
                bail!(
                    "{}  {e}",
                    lang.tr(
                        "密钥已清除，目录未写入，请刷新",
                        "Key cleared. Catalog unchanged. Reload."
                    )
                );
            }
        } else {
            write(&self.file, &doc)?;
            if let Err(e) = write(&self.auth, &keys) {
                bail!(
                    "{}  {e}",
                    lang.tr(
                        "密钥未保存，请刷新检查渠道",
                        "Key not saved. Reload and check the provider."
                    )
                );
            }
        }
        Ok((name.into(), profiles))
    }
}
