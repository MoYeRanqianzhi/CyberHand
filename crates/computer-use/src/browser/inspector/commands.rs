//! Browser, page and trusted input calls. A command without an inspector
//! equivalent fails at the boundary with the precise operation name.
use super::{Client, Scope, fields, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

// Juggler persists preferences in user profiles. Always send both
// WebMCP flags, even when disabled, so a later controller does not
// inherit testing permissions. An explicit WebMCP grant sets both.
pub(super) fn firefox_preferences(options: &super::Launch) -> Vec<Value> {
    let mut prefs = options.firefox_user_prefs.clone();
    for flag in [
        "dom.modelcontext.enabled",
        "dom.modelcontext.testing.enabled",
    ] {
        if options.webmcp || !prefs.contains_key(flag) {
            prefs.insert(
                flag.to_owned(),
                super::super::BrowserPreference::Flag(options.webmcp),
            );
        }
    }
    prefs
        .into_iter()
        .map(|(name, value)| json!({"name":name,"value":value}))
        .collect()
}

// Inputs arrive with the same mask as the Chromium transport. Juggler
// orders the bits Alt, Control, Shift, Meta. The WebKit port uses Shift,
// Control, Alt, Meta for both keyboard and pointer events.
fn input_modifiers(p: &Value, firefox: bool) -> Value {
    let modifiers = p["modifiers"].as_u64().unwrap_or_default();
    let bits = if firefox { [1, 2, 8, 4] } else { [4, 2, 8, 1] };
    json!(
        bits.into_iter()
            .enumerate()
            .filter(|(n, _)| modifiers & (1 << n) != 0)
            .map(|(_, v)| v)
            .sum::<u32>()
    )
}

impl Client {
    async fn enable(&self) -> Result<Value> {
        if !self.firefox {
            return self.root("Playwright.enable", json!({})).await;
        }
        let prefs = self.state(|s| std::mem::take(&mut s.user_prefs));
        let options = json!({"attachToDefaultContext":true,"userPrefs":prefs});
        self.root("Browser.enable", options).await?;
        if let Some(proxy) = &self.proxy {
            self.root("Browser.setBrowserProxy", proxy.firefox_options())
                .await?;
        }
        Ok(json!({}))
    }

    pub(super) async fn webkit_world(&self, scope: Scope<'_>, name: &str) -> Result<()> {
        // Worlds are registered for the whole WebKit process. A popup
        // sharing its opener's process still needs its own network, event
        // and script setup after the first page has created this world.
        if let Err(error) = self
            .send(scope, "Page.createUserWorld", json!({"name":name}))
            .await
            && error.root_cause().to_string() != "World with the given name already exists"
        {
            return Err(error);
        }
        Ok(())
    }

    async fn webkit_target(&self, sid: &str, target: &str, provisional: bool) -> Result<()> {
        let scope = Scope::Renderer(sid, target);
        self.send(scope, "Page.enable", json!({})).await?;
        let tree = self.send(scope, "Page.getResourceTree", json!({})).await?;
        if !provisional {
            self.state(|s| s.tree(sid, &tree["frameTree"]))?;
        } else {
            self.page(sid, |page| {
                let messages = page
                    .provisional
                    .get_mut(target)
                    .context("provisional page closed")?;
                // The provisional resource tree has a root identity but
                // no committed URL. Map its early network events to this
                // page without satisfying waitForNavigation prematurely.
                let root = text(&tree["frameTree"]["frame"], "id")?;
                messages.insert(
                    0,
                    json!({"method":"Page.frameAttached","params":{"frameId":root}}),
                );
                Ok(())
            })?;
        }
        self.send(scope, "Runtime.enable", json!({})).await?;
        if !self.webview {
            self.webkit_world(scope, "CyberHand").await?;
        }
        for (method, params) in [
            ("Console.enable", json!({})),
            ("Worker.enable", json!({})),
            ("Network.enable", json!({})),
            // A retained response can be read after navigation. Keep it
            // in WebKit's bounded inspector cache without replaying HTTP.
            (
                "Network.setClearResourceDataOnNavigate",
                json!({"clearResourceDataOnNavigate":false}),
            ),
            (
                "Page.setInterceptFileChooserDialog",
                json!({"enabled":true}),
            ),
        ] {
            if !self.webview || method != "Page.setInterceptFileChooserDialog" {
                self.send(scope, method, params).await?;
            }
        }
        if provisional {
            self.restore_webkit_settings(sid, target).await?;
            self.restore_webkit_scripts(sid, target).await?;
            if let Some(headers) = self.page(sid, |page| Ok(page.network.headers.clone()))? {
                self.send(scope, "Network.setExtraHTTPHeaders", headers)
                    .await?;
            }
            if self.page(sid, |page| Ok(page.network.intercept))? {
                self.webkit_interception(scope, true).await?;
            }
        }
        Ok(())
    }

    async fn initialize(&self, sid: &str) -> Result<Value> {
        if self.firefox {
            // A named script materializes a separate realm on every
            // frame, independent of page changes to the JS prototypes.
            self.render(
                sid,
                "Page.setInitScripts",
                json!({"scripts":[{"script":"void 0","worldName":"CyberHand"}]}),
            )
            .await?;
            self.render(
                sid,
                "Page.setInterceptFileChooserDialog",
                json!({"enabled":true}),
            )
            .await?;
        } else {
            if self.webview {
                // Stock inspectors acquire the Target domain only after
                // the initial target notification. Resume provisional
                // pages after their network and script setup is ready.
                self.proxy(sid, "Target.setPauseOnStart", json!({"pauseOnStart":true}))
                    .await?;
            } else {
                self.proxy(sid, "Dialog.enable", json!({})).await?;
                // Give each automated page a focused document even when a
                // sibling was created last. This does not foreground an OS
                // window or direct keyboard input at the user's desktop.
                self.proxy(sid, "Emulation.setActiveAndFocused", json!({"active":true}))
                    .await?;
            }
            let target = self.page(sid, |p| Ok(p.target.clone()))?;
            self.webkit_target(sid, &target, false).await?;
        }
        Ok(json!({}))
    }

    async fn command_root(&self, method: &str, p: &Value) -> Result<Value> {
        if self.webview && method != "Target.getTargetInfo" {
            return self.view_root(method, p).await;
        }
        let ff = self.firefox;
        let mut options = fields(p, &["browserContextId"]);
        if options["browserContextId"] == "" {
            options = json!({})
        }
        match method {
            "Browser.getVersion" => {
                let data = self
                    .root(
                        if ff {
                            "Browser.getInfo"
                        } else {
                            "Playwright.getInfo"
                        },
                        json!({}),
                    )
                    .await?;
                Ok(
                    json!({"product":data["version"].as_str().unwrap_or("WebKit"),"userAgent":data["userAgent"]}),
                )
            }
            "Target.setAutoAttach" => self.enable().await,
            "Emulation.setDeviceMetricsOverride" if ff => {
                self.firefox_viewport(None, p, false).await
            }
            "Emulation.setGeolocationOverride"
            | "Emulation.setLocaleOverride"
            | "Emulation.setTimezoneOverride"
            | "Emulation.setUserAgentOverride"
            | "Emulation.setTouchEmulationEnabled"
            | "Page.setBypassCSP"
            | "Emulation.setScriptExecutionDisabled"
            | "Network.emulateNetworkConditions" => self.emulate_context(method, p, options).await,
            "Browser.grantPermissions" | "Browser.resetPermissions" if ff => {
                self.root(method, p.clone()).await
            }
            "Browser.setInitScripts" if ff => {
                options["scripts"] = p["scripts"].clone();
                self.root(method, options).await
            }
            "Inspector.auth" if ff => self.root("Browser.setHTTPCredentials", p.clone()).await,
            "Target.createBrowserContext" => {
                let data = if ff {
                    self.root(
                        "Browser.createBrowserContext",
                        json!({"removeOnDetach":true}),
                    )
                    .await?
                } else {
                    options = fields(p, &["proxyServer", "proxyBypassList"]);
                    #[cfg(windows)]
                    if options["proxyServer"].is_string() {
                        return Box::pin(self.isolated_context(options)).await;
                    }
                    self.root("Playwright.createContext", options).await?
                };
                let id = text(&data, "browserContextId")?;
                if ff && let Some(mut proxy) = p.get("proxy").cloned() {
                    proxy["browserContextId"] = json!(id);
                    if let Err(error) = self.root("Browser.setContextProxy", proxy).await {
                        let _ = self
                            .root(
                                "Browser.removeBrowserContext",
                                json!({"browserContextId":id}),
                            )
                            .await;
                        return Err(error);
                    }
                }
                self.state(|s| s.contexts.insert(id.to_owned()));
                Ok(data)
            }
            "Target.disposeBrowserContext" => {
                #[cfg(windows)]
                if !ff && let Some(child) = super::webkit_process::owner(&p["browserContextId"]) {
                    return Box::pin(self.close_isolated(child, options)).await;
                }
                let result = self
                    .root(
                        if ff {
                            "Browser.removeBrowserContext"
                        } else {
                            "Playwright.deleteContext"
                        },
                        options,
                    )
                    .await?;
                self.state(|s| {
                    s.contexts
                        .remove(p["browserContextId"].as_str().unwrap_or_default())
                });
                Ok(result)
            }
            "Target.createTarget" => {
                ensure!(p["url"] == "about:blank", "new pages must start blank");
                if p["background"] == true {
                    options["background"] = json!(true)
                }
                let data = self
                    .root(
                        if ff {
                            "Browser.newPage"
                        } else {
                            "Playwright.createPage"
                        },
                        options,
                    )
                    .await?;
                Ok(json!({"targetId":data[if ff{"targetId"}else{"pageProxyId"}]}))
            }
            "Target.getTargetInfo" => {
                let (id, context) = self
                    .state(|s| {
                        s.pages
                            .values()
                            .find(|page| p["targetId"] == page.native)
                            .map(|page| (page.native.clone(), page.context.clone()))
                    })
                    .context("browser tab closed")?;
                Ok(json!({"targetInfo":{"type":"page","targetId":id,"browserContextId":context}}))
            }
            "Target.closeTarget" => {
                if ff {
                    let sid = self
                        .state(|s| {
                            s.pages
                                .iter()
                                .find(|(_, page)| p["targetId"] == page.native)
                                .map(|(sid, _)| sid.clone())
                        })
                        .context("browser tab closed")?;
                    self.render(&sid, "Page.close", json!({})).await
                } else {
                    self.root("Playwright.closePage", json!({"pageProxyId":p["targetId"]}))
                        .await
                }
            }
            "Browser.close" => {
                #[cfg(windows)]
                if !ff {
                    Box::pin(self.close_children()).await;
                }
                self.root(
                    if ff {
                        "Browser.close"
                    } else {
                        "Playwright.close"
                    },
                    json!({}),
                )
                .await
            }
            "Browser.setDownloadBehavior" => {
                if ff {
                    let mut downloads =
                        json!({"behavior":if p["behavior"]=="deny"{"cancel"}else{"saveToDisk"}});
                    if let Some(path) = p.get("downloadPath") {
                        downloads["downloadsDir"] = path.clone()
                    }
                    options["downloadOptions"] = downloads;
                    self.root("Browser.setDownloadOptions", options).await
                } else {
                    options["behavior"] = json!(if p["behavior"] == "deny" {
                        "deny"
                    } else {
                        "allow"
                    });
                    if let Some(path) = p.get("downloadPath") {
                        options["downloadPath"] = path.clone()
                    }
                    self.root("Playwright.setDownloadBehavior", options).await
                }
            }
            "Browser.cancelDownload" => {
                self.root(
                    if ff {
                        "Browser.cancelDownload"
                    } else {
                        "Playwright.cancelDownload"
                    },
                    json!({"uuid":p["guid"]}),
                )
                .await
            }
            "Storage.getCookies" => self.read_cookies(options, &Value::Null).await,
            "Storage.clearCookies" => {
                self.root(
                    if ff {
                        "Browser.clearCookies"
                    } else {
                        "Playwright.deleteAllCookies"
                    },
                    options,
                )
                .await
            }
            "Storage.setCookies" => self.write_cookies(options, &p["cookies"]).await,
            _ => bail!(
                "{} does not support {method}",
                if ff { "Firefox" } else { "WebKit" }
            ),
        }
    }

    async fn navigate(&self, sid: &str, p: &Value) -> Result<Value> {
        if self.webview {
            return self.view_navigate(sid, p).await;
        }
        let (id, raw) = self.page(sid, |page| {
            let frame = p["frameId"].as_str().unwrap_or(&page.native);
            Ok((frame.to_owned(), page.raw_frame(frame)?.to_owned()))
        })?;
        if self.firefox {
            let mut options = json!({"url":p["url"],"frameId":raw});
            if let Some(value) = p.get("referrer") {
                options["referer"] = value.clone();
            }
            let data = self.render(sid, "Page.navigate", options).await?;
            Ok(json!({"frameId":id,"loaderId":data["navigationId"]}))
        } else {
            let mut options = json!({"pageProxyId":sid,"url":p["url"]});
            if let Some(value) = p.get("referrer") {
                options["referrer"] = value.clone();
            }
            if p["frameId"].is_string() {
                options["frameId"] = json!(raw)
            }
            let data = self.root("Playwright.navigate", options).await?;
            Ok(json!({"frameId":id,"loaderId":data["loaderId"]}))
        }
    }

    // A synthetic redirect is either not interceptable (Firefox) or
    // interrupts the load (WebKit). Start a real navigation in the
    // original frame. Mark the handoff before sending the command: a
    // cancellation for the superseded loader can precede the new ID.
    async fn redirect_navigation(&self, sid: &str, p: &Value) -> Result<Value> {
        let loader = text(p, "loaderId")?;
        let notify = |mut params: Value| {
            params["loaderId"] = json!(loader);
            self.state(|s| {
                s.events
                    .push_back(super::events::event(sid, "Page.navigationRedirect", params))
            });
        };
        notify(json!({"pending":true}));
        let result = self.navigate(sid, p).await;
        notify(match &result {
            Ok(data) => json!({"replacement":data["loaderId"]}),
            Err(e) => json!({"errorText":e.to_string()}),
        });
        result
    }

    pub(super) async fn command(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        if sid.is_empty() {
            return self.command_root(method, p).await;
        }
        let ff = self.firefox;
        match method {
            // A page-scoped close runs unload checks. The unconditional
            // Target.closeTarget path remains available for teardown.
            "Page.close" if self.webview=>self.close_view(sid).await,
            "Inspector.resumeTarget" if self.webview=>self.proxy(sid,"Target.resume",json!({"targetId":p["targetId"]})).await,
            "Page.close" if ff => self.render(sid,"Page.close",json!({"runBeforeUnload":true})).await,
            "Page.close"=> {
                let id=self.page(sid,|page|Ok(page.native.clone()))?;
                self.root("Playwright.closePage",json!({"pageProxyId":id,"runBeforeUnload":true})).await
            }
            "Inspector.initialize" => self.initialize(sid).await,
            "Inspector.worker" => self.initialize_worker(sid).await,
            "Inspector.positionUnavailable" | "Browser.grantPermissions" | "Browser.resetPermissions" if !ff => self.script(sid,method,p).await,
            "Inspector.startRecorder" | "Inspector.readRecording" | "Inspector.readBinding" if !ff => self.queue_event(sid,method,p).await,
            "Inspector.flushRecording" if !ff => self.flush_recording(sid, text(p,"key")?).await,
            "Runtime.addBinding" | "Runtime.removeBinding" | "Page.addScriptToEvaluateOnNewDocument" | "Page.removeScriptToEvaluateOnNewDocument" | "Inspector.retireScripts" => self.script(sid,method,p).await,
            "Inspector.auth" if !ff => self.proxy(sid, "Emulation.setAuthCredentials", p.clone()).await,
            "Inspector.provisional" => {
                let target = text(p, "targetId")?;
                if let Err(error) = self.webkit_target(sid, target, true).await {
                    if !self.state(|s| s.pages.get(sid).is_some_and(|page| page.provisional.contains_key(target))) {
                        return Ok(json!({}));
                    }
                    return Err(error);
                }
                if p["isPaused"] == true {
                    self.proxy(sid, "Target.resume", json!({"targetId":target})).await?;
                }
                Ok(json!({}))
            }
            "Runtime.runIfWaitingForDebugger" => {
                let (target, paused) = self.page(sid, |page| Ok((page.target.clone(), std::mem::take(&mut page.paused))))?;
                if paused {
                    return self.proxy(sid, "Target.resume", json!({"targetId":target})).await;
                }
                Ok(json!({}))
            }
            "Page.getFrameTree" => self.page(sid, |page| {
                let mut tree = json!({"frame":page.frames.get(&page.root).context("frame has no active document")?});
                let mut stack = vec![(&mut tree, 0)];
                while let Some((node, depth)) = stack.pop() {
                    ensure!(depth < 128, "invalid frame tree");
                    let children = page
                        .frames
                        .values()
                        .filter(|f| f["parentId"] == node["frame"]["id"])
                        .map(|frame| json!({"frame":frame}))
                        .collect::<Vec<_>>();
                    if !children.is_empty() {
                        node["childFrames"] = Value::Array(children);
                        stack.extend(node["childFrames"].as_array_mut().unwrap().iter_mut().map(|c| (c, depth + 1)));
                    }
                }
                Ok(json!({"frameTree":tree}))
            }),
            "Page.navigate" => self.navigate(sid, p).await,
            "redirectNavigationRequest" => self.redirect_navigation(sid, p).await,
            "Page.goBack" | "Page.goForward" if self.webview=>self.view_history(sid,method).await,
            "Page.goBack" | "Page.goForward" => {
                let options = if ff { json!({"frameId":self.page(sid,|page|Ok(page.root.clone()))?}) } else { json!({}) };
                self.render(sid, method, options).await
            }
            "Page.reload" => self.render(sid, method, if ff { json!({}) } else { p.clone() }).await,
            "Page.bringToFront" if self.webview=>self.render(sid,"Runtime.evaluate",json!({"expression":"window.focus()","emulateUserGesture":true})).await,
            "Page.bringToFront" => {
                if ff {
                    return self.render(sid, method, json!({})).await;
                }
                let target = self.page(sid, |page| Ok(page.target.clone()))?;
                self.proxy(sid, "Target.activate", json!({"targetId":target})).await
            }
            "Page.handleJavaScriptDialog" => {
                if ff {
                    let mut params = p.clone();
                    params["dialogId"] = json!(self.page(sid, |page| page.dialog.clone().context("dialog closed"))?);
                    self.render(sid, "Page.handleDialog", params).await
                } else {
                    self.proxy(sid, "Dialog.handleJavaScriptDialog", p.clone()).await
                }
            }
            "Emulation.setDefaultBackgroundColorOverride" if !ff => {
                self.render(sid,"Page.setDefaultBackgroundColorOverride",p.clone()).await
            }
            "Page.startScreencast" | "Page.stopScreencast" | "Page.screencastFrameAck" if self.webview =>
                bail!("Web Inspector has no native screencast transport"),
            "Page.startScreencast" | "Page.stopScreencast" | "Page.screencastFrameAck" =>
                Box::pin(self.cast(sid,method,p)).await,
            "Page.captureScreenshot" => {
                // Both inspector engines require a rectangle even for a
                // full viewport. Preserve scrolling for the first and
                // final frame of a recording.
                let mut clip = if p["clip"].is_object() {
                    fields(&p["clip"], &["x", "y", "width", "height"])
                } else {
                    let layout=Box::pin(self.runtime(sid,"Page.getLayoutMetrics",&json!({}))).await?;
                    let v=&layout["cssLayoutViewport"];
                    json!({"x":v["pageX"],"y":v["pageY"],"width":v["clientWidth"],"height":v["clientHeight"]})
                };
                let css = p["clip"]["scale"].as_f64().is_some_and(|scale| scale != 1.);
                if ff {
                    let mut options = json!({"clip":clip,"omitDeviceScaleFactor":css,"mimeType":format!("image/{}",text(p,"format")?)});
                    if p["quality"].is_number() {
                        options["quality"] = p["quality"].clone()
                    }
                    return self.render(sid, "Page.screenshot", options).await;
                }
                for key in ["x", "y", "width", "height"] {
                    clip[key] = json!(clip[key].as_f64().context("invalid clip")?.round() as i64)
                }
                clip["coordinateSystem"] = json!("Page");
                let size = if self.webview {
                    let width = clip["width"].as_i64().unwrap();
                    let height = clip["height"].as_i64().unwrap();
                    ensure!((1..=32767).contains(&width) && (1..=32767).contains(&height), "invalid Web Inspector snapshot size");
                    css.then_some((width as u32,height as u32))
                } else {
                    clip["omitDeviceScaleFactor"] = json!(css);
                    clip["format"] = p["format"].clone();
                    if p["quality"].is_number() {
                        clip["quality"] = p["quality"].clone()
                    }
                    None
                };
                let data = self.render(sid, "Page.snapshotRect", clip).await?;
                let (header, bytes) = text(&data, "dataURL")?.split_once(',').context("invalid screenshot")?;
                if self.webview {
                    ensure!(header.eq_ignore_ascii_case("data:image/png;base64"),"Web Inspector did not return a PNG");
                    return super::super::capture::view_snapshot(bytes,p,size).await;
                }
                Ok(json!({"data":bytes}))
            }
            _ if self.webview && method.starts_with("Input.")=> self.view_input(sid,method,p).await,
            "Input.insertText" => self.render(sid, "Page.insertText", p.clone()).await,
            "Input.dispatchKeyEvent" => {
                if ff {
                    let mut params = fields(p, &["key", "code", "location", "text"]);
                    params["keyCode"] = p["windowsVirtualKeyCode"].clone();
                    // Juggler commits text different from the key as an
                    // IME composition. Enter already inserts its newline.
                    if p["key"] == "Enter" {
                        params["text"] = json!("");
                    }
                    if let Some(code) = p["code"].as_str().and_then(|s|s.strip_prefix("AudioVolume")) {
                        params["code"] = json!(format!("Volume{code}"));
                        params["keyCode"] = json!(p["windowsVirtualKeyCode"].as_u64().context("missing volume key code")? + 8);
                    }
                    params["repeat"] = json!(p["autoRepeat"] == true);
                    params["type"] = json!(if p["type"] == "keyUp" { "keyup" } else { "keydown" });
                    self.render(sid, "Page.dispatchKeyEvent", params).await
                } else {
                    let mut params = p.clone();
                    params.as_object_mut().unwrap().remove("location");
                    params["modifiers"] = input_modifiers(p, false);
                    // WebKit derives the DOM location for modifiers
                    // from the left or right Windows virtual key code.
                    if let Some(key) = match p["code"].as_str() {
                        Some("ShiftLeft") => Some(160),
                        Some("ShiftRight") => Some(161),
                        Some("ControlLeft") => Some(162),
                        Some("ControlRight") => Some(163),
                        Some("AltLeft") => Some(164),
                        Some("AltRight") => Some(165),
                        _ => None,
                    } {
                        params["windowsVirtualKeyCode"] = json!(key);
                    }
                    if params["type"] == "rawKeyDown" {
                        params["type"] = json!("keyDown")
                    }
                    self.proxy(sid, method, params).await
                }
            }
            "Input.dispatchTapEvent" | "Input.dispatchMouseEvent" => self.pointer(sid, method, p).await,
            "Emulation.setEmulatedMedia" => self.media(sid, p).await,
            "Emulation.clearDeviceMetricsOverride" => {
                if ff {
                    return self.firefox_viewport(Some(sid), p, true).await;
                }
                self.proxy(sid, method, json!({})).await?;
                self.proxy(sid,"Emulation.setOrientationOverride",json!({})).await?;
                self.webkit_override(sid, "screen", "Page.setScreenSizeOverride", json!({})).await?;
                Ok(json!({}))
            }
            "Emulation.setDeviceMetricsOverride" => {
                if ff {
                    self.firefox_viewport(Some(sid), p, false).await
                } else {
                    let mut options = fields(p, &["width", "height", "deviceScaleFactor"]);
                    options["fixedLayout"] = p["mobile"].clone();
                    self.proxy(sid, method, options).await?;
                    let orientation = if p["mobile"]==true {
                        json!({"angle":if p["width"].as_u64()>p["height"].as_u64(){90}else{0}})
                    } else {json!({})};
                    self.proxy(sid,"Emulation.setOrientationOverride",orientation).await?;
                    self.webkit_override(sid,"screen","Page.setScreenSizeOverride",json!({"width":p["screenWidth"],"height":p["screenHeight"]})).await?;
                    Ok(json!({}))
                }
            }
            "Emulation.setTouchEmulationEnabled" | "Emulation.setScriptExecutionDisabled"
            | "Emulation.setUserAgentOverride" | "Emulation.setTimezoneOverride"
            | "Page.setBypassCSP" | "Network.emulateNetworkConditions" if !ff=>self.webkit_emulate(sid,method,p).await,
            "Inspector.chooser" => {
                // Closing the input or its tab during interception is normal.
                let _ = self.dom(sid, method, p).await;
                Ok(json!({}))
            }
            _ if method.starts_with("Network.") || method.starts_with("Fetch.") || method == "Page.getResourceContent" => self.network(sid, method, p).await,
            "Inspector.snapshot" => self.dom(sid, method, p).await,
            _ if method.starts_with("DOM.") => self.dom(sid, method, p).await,
            _ => self.runtime(sid, method, p).await,
        }
    }
    pub(super) fn context(&self, sid: &str) -> Result<Value> {
        self.page(sid, |page| {
            Ok(if page.context.is_empty() {
                json!({})
            } else {
                json!({"browserContextId":page.context})
            })
        })
    }
    async fn pointer(&self, sid: &str, method: &str, p: &Value) -> Result<Value> {
        let mut params = p.clone();
        let ff = self.firefox;
        params["modifiers"] = input_modifiers(p, ff);
        for axis in ["x", "y"] {
            params[axis] = json!(
                p[axis]
                    .as_f64()
                    .context("invalid pointer position")?
                    .round() as i64
            )
        }
        if method == "Input.dispatchTapEvent" {
            return if ff {
                self.render(sid, "Page.dispatchTapEvent", params).await
            } else {
                self.proxy(sid, method, params).await
            };
        }
        if p["type"] == "mouseWheel" {
            let mut params = fields(&params, &["x", "y", "modifiers", "deltaX", "deltaY"]);
            return if ff {
                params["deltaZ"] = json!(0);
                self.render(sid, "Page.dispatchWheelEvent", params).await
            } else {
                self.proxy(sid, "Input.dispatchWheelEvent", params).await
            };
        }
        let kind = match text(p, "type")? {
            "mouseMoved" => "move",
            "mousePressed" => "down",
            "mouseReleased" => "up",
            _ => bail!("unknown mouse event"),
        };
        if ff {
            params["type"] = json!(format!("mouse{kind}"));
            params["button"] = json!(match p["button"].as_str() {
                Some("middle") => 1,
                Some("right") => 2,
                Some("back") => 3,
                Some("forward") => 4,
                _ => 0,
            });
            params["buttons"] = json!(p["buttons"].as_u64().unwrap_or_default());
            self.render(sid, "Page.dispatchMouseEvent", params).await
        } else {
            params["type"] = json!(kind);
            self.proxy(sid, method, params).await
        }
    }
}
