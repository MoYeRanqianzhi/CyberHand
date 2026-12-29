//! The Playwright examples use path and URL helpers to name fixtures.
//! These modules transform strings only. In particular a path that looks
//! absolute grants no access to the file it describes.
use super::SOURCE_BYTES;
use anyhow::{Context, Result, bail, ensure};
use psychoscript::HostValue;
use reqwest::Url;
use std::{
    fmt::Write,
    path::{Component, MAIN_SEPARATOR as SEP, MAIN_SEPARATOR_STR, Path, PathBuf},
};

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
pub(crate) enum Library {
    Buffer,
    Path,
    Url,
}

impl Library {
    pub fn named(name: &str) -> Option<Self> {
        match name.strip_prefix("node:").unwrap_or(name) {
            "buffer" => Some(Self::Buffer),
            "path" => Some(Self::Path),
            "url" => Some(Self::Url),
            _ => None,
        }
    }

    pub fn binding(self) -> &'static str {
        match self {
            Self::Buffer => "__chBufferLib",
            Self::Path => "__chPathLib",
            Self::Url => "__chUrlLib",
        }
    }

    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Buffer => &["Buffer"],
            Self::Path => &[
                "join",
                "resolve",
                "normalize",
                "relative",
                "basename",
                "extname",
                "dirname",
                "isAbsolute",
                "parse",
                "format",
                "sep",
                "delimiter",
            ],
            Self::Url => &["URL", "URLSearchParams", "fileURLToPath", "pathToFileURL"],
        }
    }

    // Link once per program, above user scopes. The default and namespace
    // imports must use the same constructors as require() and dynamic import.
    pub fn declare(self, code: &mut String, base: &Path) -> Result<()> {
        let binding = self.binding();
        write!(code, "const {binding}={{")?;
        match self {
            Self::Buffer => code.push_str("Buffer"),
            Self::Path => {
                let delim = if cfg!(windows) { ";" } else { ":" };
                write!(
                    code,
                    "sep:{},delimiter:'{delim}',",
                    serde_json::to_string(&SEP)?
                )?;
                for &key in self.fields() {
                    match key {
                        "sep" | "delimiter" => {}
                        "format" => code.push_str("format(p){const d=p.dir||p.root||'',e=p.ext||'',b=p.base||((p.name||'')+(e&&!e.startsWith('.')?'.':'')+e);return d&&d!==p.root?d+__chPathLib.sep+b:d+b},"),
                        "relative" | "resolve" => write!(code, "{key}:(...a)=>__chNativePath('{key}',{},...a),", serde_json::to_string(base)?)?,
                        _ => write!(code, "{key}:(...a)=>__chNativePath('{key}',...a),")?,
                    }
                }
            }
            Self::Url => {
                code.push_str("URL,URLSearchParams,fileURLToPath:u=>__chNativePath('fileURLToPath',u instanceof URL?u.href:u),");
                write!(
                    code,
                    "pathToFileURL:p=>new URL(__chNativePath('pathToFileURL',{},p))",
                    serde_json::to_string(base)?
                )?;
            }
        }
        write!(
            code,
            "}};Object.defineProperty({binding},'default',{{get:()=>{binding}}});"
        )?;
        Ok(())
    }
}

// Do not call canonicalize, inspect the working directory or consult
// per-drive environment variables. Keep leading '..' on relative paths.
fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for item in path.components() {
        match item {
            Component::CurDir => {}
            Component::ParentDir => {
                if result.file_name().is_some() {
                    result.pop();
                } else if !result.has_root() {
                    result.push("..");
                }
            }
            _ => result.push(item.as_os_str()),
        }
    }
    if result.as_os_str().is_empty() {
        result.push(".");
    }
    result
}

fn resolve(parts: &[&str]) -> PathBuf {
    let mut result = PathBuf::new();
    for part in parts.iter().filter(|p| !p.is_empty()) {
        result.push(part);
    }
    normalize(&result)
}

fn relative(from: &Path, to: &Path) -> PathBuf {
    let common = from
        .components()
        .zip(to.components())
        .take_while(|(a, b)| {
            a == b || cfg!(windows) && a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
        })
        .count();
    if common == 0 && (from.has_root() || to.has_root()) {
        return to.to_owned();
    }
    let mut result = PathBuf::new();
    for component in from.components().skip(common) {
        if component != Component::CurDir {
            result.push("..");
        }
    }
    result.extend(
        to.components()
            .skip(common)
            .filter(|c| *c != Component::CurDir),
    );
    result
}

fn string(path: &Path) -> Result<&str> {
    path.to_str().context("invalid path text")
}

pub(super) fn call(args: &[HostValue]) -> Result<HostValue> {
    let mut budget = SOURCE_BYTES;
    let parts = args
        .iter()
        .map(|value| {
            let HostValue::String(s) = value else {
                bail!("expected path string")
            };
            let text = s.as_str().context("invalid path text")?;
            budget = budget
                .checked_sub(text.len() + 1)
                .context("path arguments exceed 128 KiB")?;
            Ok(text)
        })
        .collect::<Result<Vec<_>>>()?;
    let (method, parts) = parts.split_first().context("expected path operation")?;
    let value = match (*method, parts) {
        ("join", parts) | ("normalize", parts @ [_]) => {
            let joined = parts
                .iter()
                .copied()
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
                .join(MAIN_SEPARATOR_STR);
            let mut name = string(&normalize(Path::new(&joined)))?.to_owned();
            if joined.ends_with(std::path::is_separator) && !name.ends_with(SEP) {
                name.push(SEP);
            }
            name
        }
        ("resolve", [_, ..]) => string(&resolve(parts))?.to_owned(),
        ("relative", [base, a, b]) => {
            string(&relative(&resolve(&[base, a]), &resolve(&[base, b])))?.to_owned()
        }
        ("fileURLToPath", [url]) => {
            let url = Url::parse(url)?;
            let path = url.path().to_ascii_lowercase();
            ensure!(
                !path.contains("%2f") && !(cfg!(windows) && path.contains("%5c")),
                "encoded path separator"
            );
            string(
                &url.to_file_path()
                    .ok()
                    .context("expected a local file URL")?,
            )?
            .to_owned()
        }
        ("pathToFileURL", [_, _]) => Url::from_file_path(resolve(parts))
            .ok()
            .context("expected absolute file path")?
            .to_string(),
        ("isAbsolute", [name]) => return Ok(HostValue::Bool(Path::new(name).has_root())),
        ("parse" | "dirname" | "basename" | "extname", [name] | [name, _]) => {
            let path = Path::new(name);
            let root: PathBuf = path
                .components()
                .take_while(|v| matches!(v, Component::Prefix(_) | Component::RootDir))
                .collect();
            // A normalized root can differ in spelling from the input.
            // Work on components so no byte offset can split a Unicode name.
            let base = match path.components().next_back() {
                Some(Component::Normal(part)) => part.to_str().context("invalid path text")?,
                Some(Component::CurDir) => ".",
                Some(Component::ParentDir) => "..",
                _ => "",
            };
            let dir = path.parent().unwrap_or(&root);
            let ext = match base.rfind('.') {
                Some(i) if i > 0 && base != ".." => &base[i..],
                _ => "",
            };
            match *method {
                "dirname" => {
                    if dir.as_os_str().is_empty() {
                        ".".to_owned()
                    } else {
                        string(dir)?.to_owned()
                    }
                }
                "basename" => parts
                    .get(1)
                    .and_then(|suffix| base.strip_suffix(*suffix))
                    .unwrap_or(base)
                    .to_owned(),
                "extname" => ext.to_owned(),
                _ => {
                    return Ok(HostValue::from_json(&serde_json::json!({
                        "root":root,"dir":dir,"base":base,"ext":ext,"name":&base[..base.len()-ext.len()]
                    })));
                }
            }
        }
        _ => bail!("invalid path operation or arguments"),
    };
    Ok(HostValue::from(value))
}
