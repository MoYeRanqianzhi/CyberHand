// Appended to the recording copy of delivery.rs. The capture has two
// phases. The first is only invoked by reply.py on a private loopback
// connection. The second renders the previously recorded presentation
// with the actual Document layout. No user account or window is opened.
#[tokio::test(flavor = "current_thread")]
#[ignore = "only run through the isolated tutorial reply recorder"]
async fn course_receive() -> Result<()> {
    use anyhow::ensure;
    use cyberhand::agent::{
        self, Message, Part,
        interaction::{Event, Interaction},
    };
    let home = std::path::PathBuf::from(std::env::var_os("CYBERHAND_HOME").context("home")?);
    let receipt = home.join("presentation.json");
    ensure!(!receipt.exists());
    let prompt = std::fs::read_to_string(home.join("prompt.txt"))?;
    let (_control, ui) = Interaction::new(false, move |event| {
        match event {
            Event::Ready { accept, .. } => {
                let _ = accept.send(Ok(()));
            }
            Event::Present(item) => {
                let card = item.card.context("no visual response")?;
                ensure!(card.image.is_none() && card.files.is_empty());
                ensure!(!item.wait_for_reply && card.options.is_empty() && card.table.is_empty());
                ensure!(!receipt.exists(), "more than one presentation");
                std::fs::write(&receipt, serde_json::to_vec(&card)?)?;
                let _ = item.reply.send(Ok(Answer::Delivered));
            }
            Event::PresentationCancelled | Event::Stopped => {}
        }
        Ok(())
    });
    // reply.py writes the course catalogue and the CLI default together.
    // Keep the model chosen there. A separate hardcoded ID would silently
    // override it for the Harness and make the two captures disagree.
    let config = cyberhand::config::Config::read(&home)?;
    ensure!(config.agent.model.starts_with("studio/"), "unexpected course provider");
    let task = agent::run_interactive(
        home.clone(),
        config,
        agent::Options { no_shell: true, ..Default::default() },
        Message { voice: false, content: vec![Part::Text { text: prompt }] },
        ui.with_harness_skill(),
    );
    tokio::time::timeout(Duration::from_secs(200), task).await??;
    ensure!(home.join("presentation.json").is_file(), "no show card was sent");
    Ok(())
}

#[cfg(test)]
pub(crate) fn course_document(value: &serde_json::Value, zh: bool, scale: f32) -> Result<(Line, Frame)> {
    let card: Card = serde_json::from_value(value.clone())?;
    anyhow::ensure!(card.files.is_empty() && card.image.is_none() && !card.wait_for_reply);
    let mut line = Line::new((WIDTH * scale) as u32, scale);
    line.chinese = zh;
    let mut page = Document::new(&mut line, scale, &card, false, 0., 700.);
    let pages = Pages { index: 0, count: 1 };
    page.header(&mut line, scale, pages);
    let mut frame = Frame {
        scale,
        pages,
        info: [page.first, 0.],
        exhibit: [-1., 0., 0., 0.],
        gesture: [page.rows as f32, page.submit, 0., 0.],
        ..Frame::default()
    };
    page.caption(&mut line, &frame);
    page.paint(&mut line, &mut frame);
    Ok((line, frame))
}
