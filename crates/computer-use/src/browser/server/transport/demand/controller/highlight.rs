//! Each frame resolves the locator in its isolated world. Frame locators
//! restrict the search to their owner chain, while a plain selector is
//! useful across all frames in a running application.
use crate::browser::{
    Browser, Locator, Page,
    server::{recorder, selector},
    value,
};
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;

const ARIA: &str = concat!(
    "function(source){\n",
    include_str!("../../../../inspector/nodes.js"),
    "\n",
    include_str!("../../../../aria.js"),
    "\n",
    include_str!("../../../../aria_template.js"),
    "\nconst query=",
    include_str!("../../../../selectors.js"),
    "\n",
    r#"
    const matcher=__chAriaTemplate(source), nodes=new Map()
    const {tree}=collectAria(null,{ai:matcher.mode==="ai",boxes:matcher.boxes,offset:[0,0],
        onNode:(row,node)=>nodes.set(row,node)},query([],"semantics",{}))
    const elements=matcher.select(tree).map(row=>nodes.get(row)).filter(Boolean)
    return query(null,"highlight",{identifier:"debug-controller"},elements)
}"#
);

pub(super) enum Spec {
    Template(String),
    Selector {
        frames: Vec<Locator>,
        target: Locator,
        label: String,
    },
}

// Use the recorder's configured attribute in all nested locators while
// preserving explicit attribute names in raw protocol selector strings.
fn set_test_id(value: &mut Value, attribute: &str) {
    if value["by"] == "testId" && value["options"]["attribute"].is_null() {
        value["options"]["attribute"] = json!(attribute);
    } else if let Some(items) = value.as_array_mut() {
        for item in items {
            set_test_id(item, attribute);
        }
    } else if let Some(map) = value.as_object_mut() {
        for item in map.values_mut() {
            set_test_id(item, attribute);
        }
    }
}

impl Spec {
    pub fn parse(params: &Value, lang: &Value, test_id: Option<&str>) -> Result<Self> {
        if let Some(source) = params["ariaTemplate"].as_str() {
            ensure!(
                !source.is_empty() && source.len() <= 64 << 10,
                "invalid ARIA template length"
            );
            // A malformed quoted name should fail even on an empty
            // endpoint, before the first renderer is available.
            for line in source.lines() {
                let Some(name) = line
                    .trim()
                    .strip_prefix("- ")
                    .and_then(|s| s.split_once(' '))
                    .map(|(_, s)| s.trim_start())
                    .filter(|s| s.starts_with('"'))
                else {
                    continue;
                };
                ensure!(
                    serde_json::Deserializer::from_str(name)
                        .into_iter::<String>()
                        .next()
                        .is_some_and(|v| v.is_ok()),
                    "Unterminated string: {name}"
                );
            }
            return Ok(Self::Template(source.into()));
        }
        let source = params["selector"]
            .as_str()
            .context("expected selector or ARIA template")?;
        let (parts, label) = if let Some(mut spec) = recorder::parse_locator(source)? {
            if let Some(attr) = test_id {
                set_test_id(&mut spec, attr);
            }
            (spec, source.to_owned())
        } else {
            (
                selector::read_portable(source)?,
                recorder::describe(source, lang),
            )
        };
        let frames = parts["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(Locator::from_value)
            .collect::<Result<Vec<_>>>()?;
        let target = Locator::from_value(&parts["target"])?;
        Ok(Self::Selector {
            frames,
            target,
            label,
        })
    }

    async fn apply(&self, mut page: Page<'_>) -> Result<()> {
        match self {
            Self::Template(source) => {
                let call = json!({"executionContextId":page.world(false).await?,
                    "functionDeclaration":ARIA,"arguments":[{"value":source}],"returnByValue":true});
                value(page.call("Runtime.callFunctionOn", call).await?)?;
            }
            Self::Selector {
                frames,
                target,
                label,
            } => {
                for frame in frames {
                    let node = page.resolve(frame, "node", &json!({})).await?;
                    if node.get("frameId").is_none() {
                        return Ok(());
                    }
                    page = page.frame_from_node(&node).await?;
                }
                page.resolve(
                    target,
                    "highlight",
                    &json!({"debugLabel":label,"identifier":"debug-controller"}),
                )
                .await?;
            }
        }
        Ok(())
    }

    pub async fn show(&self, browser: &Browser) -> Result<()> {
        let nested = matches!(self,Self::Selector{frames,..} if !frames.is_empty());
        paint(browser, nested, Some(self), false).await
    }
}

pub(super) async fn clear(browser: &Browser, owned: bool) {
    let _ = paint(browser, false, None, owned).await;
}

async fn paint(browser: &Browser, nested: bool, spec: Option<&Spec>, owned: bool) -> Result<()> {
    let mut jobs = vec![];
    for tab in browser.tabs() {
        let Ok(page) = browser.page(Some(&tab.id)) else {
            continue;
        };
        if !nested {
            jobs.extend(
                page.frames()
                    .into_iter()
                    .filter(|f| f.parent_id.is_some())
                    .map(|f| (page.clone(), Some(f.id))),
            );
        }
        jobs.push((page, None));
    }
    // A detached or unresponsive child must not prevent the other pages
    // from clearing their overlays. Actual query errors remain visible.
    let mut tasks: Vec<futures_util::future::BoxFuture<'_, Result<()>>> = vec![];
    for (page, id) in jobs {
        tasks.push(Box::pin(async move{
        let work=async {
            let page=if let Some(id)=id{
                let Ok(frame)=page.frame_by_id(&id).await else {return Ok(())};
                frame
            }else{page};
            if let Some(spec)=spec{
                Box::pin(spec.apply(page)).await?;
            }else{
                page.call("Runtime.callFunctionOn",json!({"executionContextId":page.world(false).await?,
                    "functionDeclaration":"owned=>globalThis.__chHighlights?.forEach(remove=>{if(!owned||remove.id==='debug-controller')remove()})",
                    "arguments":[{"value":owned}]})).await?;
            }
            Ok::<_,anyhow::Error>(())
        };
        timeout(Duration::from_secs(2),Box::pin(work)).await.unwrap_or(Ok(()))
    }));
    }
    let mut calls = stream::iter(tasks).buffer_unordered(8);
    let mut result = Ok(());
    while let Some(response) = calls.next().await {
        if response.is_err() {
            result = response
        }
    }
    result
}
