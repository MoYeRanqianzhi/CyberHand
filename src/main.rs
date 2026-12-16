//! stdout contains one JSON result. CLI diagnostics never enter the event log.
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Args, Parser};
use cyberhand::{
    access,
    config::{self, Config, Detail, Input},
    cursor::{self, Overlay},
    desktop::{Desktop, Takeover},
    operator::{Backend, Operator},
    session::{self, Session},
};
use serde_json::{Value, json};
use std::{env, io::Write, path::Path, time::Duration};
use tokio::sync::Mutex;

#[derive(Parser)]
#[command(version, about)]
enum Cli {
    /// Execute one action, or inspect the current desktop or accessibility tree.
    Direct {
        #[command(flatten)]
        options: Options,
        #[arg(required = true, trailing_var_arg = true)]
        action: Vec<String>,
    },
}

#[derive(Args)]
struct Options {
    #[arg(long, conflicts_with = "resume")]
    session: Option<String>,
    #[arg(long = "continue")]
    resume: bool,
    #[arg(long, value_enum, default_value = "coordinate")]
    input: Input,
    #[arg(long)]
    no_cursor: bool,
    #[arg(long, value_enum)]
    cursor_detail: Option<Detail>,
    /// Set and remember an accessibility cursor color in #RRGGBB format.
    #[arg(long)]
    cursor_color: Option<String>,
    #[arg(long, conflicts_with = "window_id")]
    app: Option<String>,
    #[arg(long)]
    window_id: Option<String>,
}

fn direct_value(mode: Input, args: &[String]) -> Result<Value> {
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let n = |s: &str| s.parse::<i32>();
    Ok(match (mode, words.as_slice()) {
        (Input::Coordinate, [op @ ("move" | "click" | "double"), x, y]) => {
            json!({"type":op,"at":[n(x)?,n(y)?]})
        }
        (Input::Coordinate, ["click", x, y, b]) => {
            json!({"type":"click","at":[n(x)?,n(y)?],"button":b})
        }
        (Input::Coordinate, ["drag", x, y, a, b]) => {
            json!({"type":"drag","at":[n(x)?,n(y)?],"to":[n(a)?,n(b)?]})
        }
        (Input::Coordinate, ["scroll", dx, dy]) => json!({"type":"scroll","dx":n(dx)?,"dy":n(dy)?}),
        (Input::Coordinate, ["press", key]) => json!({"type":"press","key":key}),
        (Input::Coordinate, ["text", text]) => json!({"type":"text","text":text}),
        (Input::Coordinate, ["wait", ms]) => json!({"type":"wait","ms":n(ms)?}),
        (
            Input::Accessibility,
            [
                op @ ("click" | "toggle" | "check" | "uncheck" | "expand" | "collapse"
                | "scroll-to"),
                id,
            ],
        ) => json!({"type":op,"ref":id}),
        (Input::Accessibility, ["set-value", id, text]) => {
            json!({"type":"set-value","ref":id,"text":text})
        }
        (Input::Accessibility, ["scroll", id, direction, amount]) => {
            json!({"type":"scroll","ref":id,"direction":direction,"amount":n(amount)?})
        }
        _ => bail!("invalid action or arguments for selected input mode"),
    })
}

async fn direct(
    operator: &Operator,
    s: &mut Session,
    mode: Input,
    action: &[String],
    out: &mut Value,
) -> Result<()> {
    let name = &action[0];
    let summary = match (mode, name.as_str()) {
        (Input::Coordinate, "screenshot") => {
            ensure!(action.len() <= 2, "expected screenshot [new.jpg]");
            let data = operator.capture().await?;
            if let Some(path) = action.get(1) {
                session::private_file(Path::new(path), true)?.write_all(&data)?;
                out["path"] = json!(path);
            } else {
                out["jpeg_base64"] = json!(STANDARD.encode(data))
            }
            "screenshot".into()
        }
        (Input::Accessibility, "snapshot" | "list-windows") => {
            ensure!(action.len() == 1, "expected snapshot or list-windows");
            out["data"] = if name == "snapshot" {
                operator.observe().await?
            } else {
                operator.controls()?.windows().await?
            };
            name.clone()
        }
        _ => {
            let (summary, data) = operator.act(direct_value(mode, action)?).await?;
            if !data.is_null() {
                out["data"] = data;
            }
            summary
        }
    };
    s.record("direct", &summary)?;
    out["status"] = json!("ok");
    Ok(())
}

async fn execute(cli: Cli, out: &mut Value) -> Result<()> {
    let Cli::Direct {
        options: opts,
        action,
    } = &cli;
    let home = config::home()?;
    let mut cfg = Config::read(&home)?;
    let visible = cfg.cursor.visible(opts.no_cursor)?;
    if let Some(detail) = opts.cursor_detail {
        cfg.cursor.detail = detail
    }
    let physical = opts.input == Input::Coordinate;
    ensure!(
        !physical || opts.cursor_color.is_none(),
        "coordinate cursor is always black; --cursor-color requires accessibility"
    );
    ensure!(
        !physical || opts.app.is_none() && opts.window_id.is_none(),
        "--app and --window-id require accessibility"
    );
    let requested = opts
        .cursor_color
        .as_deref()
        .map(cursor::parse_color)
        .transpose()?;
    let _lease = if physical {
        Some(session::coordinate_lock()?)
    } else {
        None
    };
    let id = opts.session.clone().or_else(|| {
        if opts.resume {
            None
        } else {
            env::var("CYBERHAND_SESSION").ok().filter(|s| !s.is_empty())
        }
    });
    let mut s = Session::open(
        &home,
        id,
        opts.resume,
        session::caller(|k| env::var(k).ok()),
        session::directory()?,
    )?;
    out["session"] = json!(s.id);
    out["input"] = json!(if physical {
        "coordinate"
    } else {
        "accessibility"
    });
    let backend = if physical {
        let d = Desktop::open()?;
        let [w, h] = d.size();
        out["width"] = json!(w);
        out["height"] = json!(h);
        Backend::Coordinate(Box::new(d))
    } else {
        Backend::Accessibility(
            access::Client::new(&s.id, opts.app.as_deref(), opts.window_id.as_deref()).await?,
        )
    };
    let color = if physical || !visible && requested.is_none() {
        0
    } else {
        cursor::assign(&home, &s.id, requested)?
    };
    let ui = Overlay::start(
        &home,
        &s.id,
        opts.input,
        &cfg.cursor,
        visible,
        color,
        s.goal(""),
    )?;
    out["cursor"] = json!(visible);
    if visible {
        out["cursor_color"] = json!(format!("#{color:06x}"))
    }
    let mut operator = Operator {
        backend,
        ui: Mutex::new(ui),
    };
    // A screenshot never injects input. Human movement during a read-only
    // capture must not turn a file error into a successful handoff.
    let watch = physical && action[0] != "screenshot";
    let monitor = async {
        if watch {
            operator.desktop()?.monitor().await
        } else {
            std::future::pending().await
        }
    };
    let result = tokio::select! {
        biased;
        _=tokio::signal::ctrl_c()=>Err(anyhow::anyhow!("interrupted")),
        err=monitor=>err,
        result=direct(&operator,&mut s,opts.input,action,out)=>result,
    };
    let takeover = result.as_ref().err().is_some_and(|e| e.is::<Takeover>());
    if takeover {
        out["status"] = json!("handoff");
        out["message"] = json!(Takeover.to_string());
        s.record("handoff", &Takeover.to_string())?;
        operator.ui.get_mut().show(None, "已交还控制", false)?;
        // Stop injection immediately; let the user see the cursor continue
        // to track their hand briefly before restoring the native pointer.
        tokio::time::sleep(Duration::from_millis(180)).await;
    }
    operator.ui.get_mut().finish()?;
    if takeover { Ok(()) } else { result }
}

fn main() {
    let args: Vec<_> = env::args().collect();
    if args.len() == 4 && args[1] == "_cursor" {
        if let Err(err) = cursor::helper(&args[2], &args[3]) {
            println!("{err:#}");
            std::process::exit(1)
        }
        return;
    }
    let mut out = json!({"cursor":false});
    let result = match Cli::try_parse() {
        Ok(cli) => tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(execute(cli, &mut out))),
        Err(e) if !e.use_stderr() => {
            let _ = e.print();
            return;
        }
        Err(e) => Err(anyhow::anyhow!(e.to_string())),
    };
    if let Err(e) = &result {
        out["status"] = json!("error");
        out["error"] = json!(format!("{e:#}"))
    }
    println!("{out}");
    if result.is_err() {
        std::process::exit(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinate_arguments() {
        let args = |a: &str| a.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        for cmd in [
            "drag 3 1 5 8",
            "click 0 0 right",
            "scroll 0 -1",
            "press ctrl+l",
            "text value",
        ] {
            let value = direct_value(Input::Coordinate, &args(cmd)).unwrap();
            serde_json::from_value::<cyberhand::desktop::Action>(value).unwrap();
        }
        assert!(direct_value(Input::Accessibility, &args("click 2 3")).is_err());
        assert!(
            Cli::try_parse_from(["cyberhand", "direct", "--skydive", "click", "0", "0"]).is_err()
        );
    }
}
