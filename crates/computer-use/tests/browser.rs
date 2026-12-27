//! Opt-in browser tests use disposable profiles and self-contained pages.
//! No account, access to the user's running browser or external site is
//! needed. Set CH_TEST_BROWSER to test a particular installed executable.
use anyhow::Result;
use cyberhand_computer_use::browser::{Browser, Launch};
use serde_json::json;
use std::path::PathBuf;

fn launch() -> Launch {
    Launch {
        executable: std::env::var_os("CH_TEST_BROWSER").map(PathBuf::from),
        ..Launch::default()
    }
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn tabs_and_contexts() -> Result<()> {
    let mut b = Browser::launch(launch()).await?;
    let first = b.selected().to_owned();
    let page = b.page(None)?;
    page.goto("data:text/html,<title>One</title><input>")
        .await?;
    assert_eq!(page.title().await?, "One");
    let other = b.new_page(Some("second")).await?;
    b.page(None)?
        .goto("data:text/html,<title>Two</title>")
        .await?;
    assert_eq!(b.page(None)?.title().await?, "Two");
    assert_eq!(b.page(Some(&first))?.title().await?, "One");
    let tabs = b.tabs();
    assert_eq!(tabs.len(), 2);
    assert_ne!(tabs[0].context, tabs[1].context);
    b.close_page(&other).await?;
    assert!(b.page(None).is_err());
    assert!(b.page(Some(&other)).is_err());
    b.close_context("second").await?;
    b.select(&first).await?;
    assert_eq!(b.page(None)?.evaluate("1+2").await?, json!(3));
    b.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn exclusive_profile_and_ownership() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let opts = Launch {
        profile: Some(dir.path().to_owned()),
        ..launch()
    };
    let first = Browser::launch(opts.clone()).await?;
    let tab = first.selected().to_owned();
    assert!(Browser::launch(opts.clone()).await.is_err());
    let second = Browser::launch(launch()).await?;
    assert_ne!(second.id(), first.id());
    assert!(second.page(Some(&tab)).is_err());
    second.close().await?;
    first.close().await?;
    let reopened = Browser::launch(opts).await?;
    assert!(reopened.page(Some(&tab)).is_err());
    reopened.close().await
}

#[tokio::test]
#[ignore = "needs a Chromium browser"]
async fn snapshots_and_queries() -> Result<()> {
    use cyberhand_computer_use::browser::{Locator, SnapshotOptions};
    let b = Browser::launch(launch()).await?;
    let p = b.page(None)?;
    p.goto("data:text/html,<title>Shop</title><main><h1>Products</h1><button>Buy</button><button>Cancel</button><section>One</section><section>Two</section></main><aside>Ignored</aside><iframe srcdoc='<h3>Frame</h3>'></iframe>").await?;
    let options = SnapshotOptions {
        root: Some(Locator::css("main")),
        boxes: true,
        ..Default::default()
    };
    let tree = p.snapshot(options.clone()).await?;
    assert!(!tree.nodes.iter().any(|n| n.name == "Ignored"));
    let buy = tree
        .nodes
        .iter()
        .find(|n| n.name == "Buy" && n.role == "button")
        .unwrap();
    assert!(buy.bounds.unwrap()[2] > 1.);
    let named = Locator::parse("getByRole('button', {name: 'Buy'})")?;
    let exact = Locator::parse(buy.reference.as_ref().unwrap())?;
    assert_eq!(p.text_content(&exact).await?.as_deref(), Some("Buy"));
    assert_eq!(p.count(&named).await?, 1);
    assert_eq!(p.count(&Locator::css("section")).await?, 2);
    assert_eq!(
        p.text_content(&Locator::parse("xpath=//section")?.nth(-1))
            .await?
            .as_deref(),
        Some("Two")
    );
    assert!(p.text_content(&Locator::css("section")).await.is_err());
    let f = p.frame(&Locator::css("iframe")).await?;
    assert_eq!(
        f.text_content(&Locator::css("h3")).await?.as_deref(),
        Some("Frame")
    );
    p.evaluate("document.querySelector('button').textContent='Ordered'")
        .await?;
    let diff = p
        .snapshot(SnapshotOptions {
            since: Some(tree.id.clone()),
            ..options
        })
        .await?;
    assert_eq!(diff.base, Some(tree.id));
    assert!(diff.nodes.iter().any(|n| n.name == "Ordered"));
    assert_eq!(p.count(&named).await?, 0);
    assert_eq!(p.text_content(&exact).await?.as_deref(), Some("Ordered"));
    p.goto("data:text/html,<button>Buy</button>").await?;
    assert!(p.text_content(&exact).await.is_err());
    assert!(p.is_visible(&named).await?);
    b.close().await
}
