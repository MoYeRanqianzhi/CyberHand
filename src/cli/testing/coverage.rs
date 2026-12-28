//! Aggregate instrumented pages from retained trace attachments. The
//! archive contains the source maps and hit counts needed for every
//! format. Neither source identifiers nor ZIP names become host paths.
use super::{blob, config::Options, report};
use crate::{agent::files, config::FileAccess};
use anyhow::{Context, Result, ensure};
use cyberhand_computer_use::browser::{IstanbulCoverage, IstanbulFileCoverage};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    io::Read,
    path::{Path, PathBuf},
};
use zip::ZipArchive;

fn collect(root: &Path, out: &Value) -> Result<IstanbulCoverage> {
    let mut data = IstanbulCoverage::default();
    let mut seen = BTreeSet::new();
    let mut budget = 256_u64 << 20;
    let attachments = out["tests"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|case| case["results"].as_array().into_iter().flatten())
        .flat_map(|attempt| attempt["attachments"].as_array().into_iter().flatten());
    for item in attachments.filter(|a| a["name"] == "trace") {
        let Some(path) = item["path"].as_str() else {
            continue;
        };
        let (id, input) = files::browser_input(root, FileAccess::Workspace, path)?;
        if !seen.insert(id) {
            continue;
        }
        ensure!(
            seen.len() <= 16384 && input.metadata()?.len() <= blob::RESOURCE_LIMIT,
            "trace archive limit exceeded"
        );
        let mut archive = ZipArchive::new(input).context("invalid coverage trace")?;
        ensure!(archive.len() <= 65536, "too many trace entries");
        // Combined traces can carry one entry per browser context. Other
        // resources (especially screenshots) do not need decompression.
        let mut entries = Vec::new();
        for (index, name) in archive.file_names().enumerate() {
            let name = name?;
            if name == "trace.coverage" || name.ends_with("-trace.coverage") {
                entries.push(index);
            }
        }
        for index in entries {
            let member = archive.by_index(index)?;
            let size = member.size();
            ensure!(
                size <= 48 << 20 && size <= budget,
                "coverage input exceeds size limit"
            );
            budget -= size;
            let mut bytes = Vec::new();
            member.take(size + 1).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 == size, "incomplete coverage entry");
            data.merge(&bytes).context("invalid Istanbul coverage")?;
        }
    }
    Ok(data)
}

#[derive(Default, Clone, Copy)]
struct Metric {
    total: usize,
    covered: usize,
}

impl Metric {
    fn add(&mut self, count: u64) {
        self.total += 1;
        self.covered += usize::from(count != 0);
    }
    fn percent(self) -> f64 {
        if self.total == 0 {
            100.
        } else {
            100. * self.covered as f64 / self.total as f64
        }
    }
    fn label(self) -> String {
        format!("{:.2}% ({}/{})", self.percent(), self.covered, self.total)
    }
}

const HEADERS: [&str; 4] = ["statements", "branches", "functions", "lines"];

// LCOV is line-oriented. Source names and function labels are untrusted
// strings and cannot introduce records or terminal control sequences.
fn label(value: &str) -> String {
    value.replace(char::is_control, " ")
}

fn render_file(
    path: &str,
    file: &IstanbulFileCoverage,
    lcov: &mut String,
    html: &mut String,
) -> [Metric; 4] {
    let mut statements = Metric::default();
    let mut branches = Metric::default();
    let mut functions = Metric::default();
    let mut lines = Metric::default();
    let mut by_line = BTreeMap::<u64, u64>::new();
    for (id, range) in &file.statement_map {
        let count = file.statements.get(id).copied().unwrap_or(0);
        statements.add(count);
        // Multiple statements can start on one line. Istanbul treats the
        // most frequently executed statement as the line's hit count.
        if let Some(line) = range["start"]["line"].as_u64() {
            let hits = by_line.entry(line).or_default();
            *hits = (*hits).max(count);
        }
    }
    writeln!(lcov, "SF:{}", label(path)).unwrap();
    for (id, item) in &file.fn_map {
        let name = label(item["name"].as_str().unwrap_or("(anonymous)"));
        let line = item["decl"]["start"]["line"]
            .as_u64()
            .or_else(|| item["line"].as_u64())
            .unwrap_or_default();
        let count = file.functions.get(id).copied().unwrap_or_default();
        functions.add(count);
        writeln!(lcov, "FN:{line},{name}\nFNDA:{count},{name}").unwrap();
    }
    writeln!(lcov, "FNF:{}\nFNH:{}", functions.total, functions.covered).unwrap();
    for (block, (id, branch)) in file.branch_map.iter().enumerate() {
        let block = id.parse::<usize>().unwrap_or(block);
        let fallback = branch["loc"]["start"]["line"]
            .as_u64()
            .or_else(|| branch["line"].as_u64())
            .unwrap_or_default();
        let hits = file.branches.get(id);
        for (index, location) in branch["locations"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let line = location["start"]["line"].as_u64().unwrap_or(fallback);
            let count = hits
                .and_then(|counts| counts.get(index))
                .copied()
                .unwrap_or_default();
            branches.add(count);
            writeln!(lcov, "BRDA:{line},{block},{index},{count}").unwrap();
        }
    }
    writeln!(lcov, "BRF:{}\nBRH:{}", branches.total, branches.covered).unwrap();
    let mut missed = Vec::new();
    for (line, count) in by_line {
        lines.add(count);
        if count == 0 {
            missed.push(line.to_string());
        }
        writeln!(lcov, "DA:{line},{count}").unwrap();
    }
    writeln!(
        lcov,
        "LF:{}\nLH:{}\nend_of_record",
        lines.total, lines.covered
    )
    .unwrap();
    let metrics = [statements, branches, functions, lines];
    write!(html, "<tr><th>{}", report::escape(path)).unwrap();
    if !missed.is_empty() {
        write!(
            html,
            "<details><summary>Uncovered lines</summary>{}</details>",
            missed.join(", ")
        )
        .unwrap();
    }
    html.push_str("</th>");
    cells(html, metrics);
    metrics
}

fn cells(html: &mut String, metrics: [Metric; 4]) {
    for metric in metrics {
        write!(
            html,
            "<td><meter min=0 max=100 value=\"{:.2}\"></meter>{}</td>",
            metric.percent(),
            metric.label()
        )
        .unwrap();
    }
    html.push_str("</tr>");
}

pub(super) fn write(
    options: &Options,
    out: &mut Value,
    settings: &Value,
) -> Result<Option<PathBuf>> {
    let data = collect(&options.root, out)?;
    if data.files().is_empty() {
        let message = "No code coverage was collected. Instrument the application with Istanbul and keep traces with coverage enabled.";
        if !options.quiet {
            eprintln!("{message}")
        }
        out["coverage"] = json!({"files":0,"warning":message});
        return Ok(None);
    }
    let mut totals = [Metric::default(); 4];
    let mut lcov = String::new();
    let mut html = String::from(
        r#"<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>Code coverage</title>
<style>body{font:16px system-ui;margin:3rem auto;max-width:78rem;padding:0 1rem;color:#192a3d}table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:1rem;border-bottom:1px solid #ccd6e2;vertical-align:top;overflow-wrap:anywhere}td{white-space:nowrap;font-variant-numeric:tabular-nums}meter{display:block;width:100%}tfoot{background:#eef4fb;font-weight:bold}details{margin-top:.5rem;color:#982d19;font-weight:400}summary{cursor:pointer}</style>
<h1>Code coverage</h1><p><a href="coverage-final.json">Istanbul JSON</a> · <a href="lcov.info">LCOV</a></p>
<table><thead><tr><th>Source</th><th>Statements</th><th>Branches</th><th>Functions</th><th>Lines</th></tr></thead><tbody>"#,
    );
    for (path, file) in data.files() {
        for (total, metric) in totals
            .iter_mut()
            .zip(render_file(path, file, &mut lcov, &mut html))
        {
            total.covered += metric.covered;
            total.total += metric.total;
        }
    }
    html.push_str("</tbody><tfoot><tr><th>All files</th>");
    cells(&mut html, totals);
    html.push_str("</tfoot></table></html>");
    let dir = Path::new(settings["outputDir"].as_str().unwrap_or("coverage"));
    let json = report::publish(
        &options.root,
        &dir.join("coverage-final.json"),
        &serde_json::to_vec(&data)?,
    )?;
    let lcov = report::publish(&options.root, &dir.join("lcov.info"), lcov.as_bytes())?;
    let index = report::publish(&options.root, &dir.join("index.html"), html.as_bytes())?;
    let files = data.files().len();
    out["coverage"] = json!({"files":files,"json":json,"lcov":lcov,"html":index});
    if !options.quiet {
        eprintln!("Code coverage ({files} files)")
    }
    for (name, metric) in HEADERS.into_iter().zip(totals) {
        out["coverage"][name] = json!({"covered":metric.covered,"total":metric.total,"percent":(metric.percent()*100.).round()/100.});
        if !options.quiet {
            eprintln!("  {name}: {}", metric.label())
        }
    }
    Ok(Some(index))
}
