//! Match a single, bounded accessibility snapshot. Descendant predicates
//! propagate their nearest distance to each ancestor in one reverse
//! pass instead of scanning every matching subtree again.
use anyhow::{Result, ensure};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// String selectors match the whole value. Regular expressions use the
/// Rust regex engine and accept the i, m and s matching flags.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AndroidText {
    Exact(String),
    Pattern {
        regex: String,
        #[serde(default)]
        flags: String,
    },
}

/// A structural condition relative to the candidate, excluding the
/// candidate itself. One level is an immediate child.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidRelation {
    pub selector: Box<AndroidSelector>,
    pub max_depth: Option<u32>,
}

/// Conditions are conjunctive. Depth zero is the active window's root.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AndroidSelector {
    pub clazz: Option<AndroidText>,
    pub pkg: Option<AndroidText>,
    pub res: Option<AndroidText>,
    pub desc: Option<AndroidText>,
    pub text: Option<AndroidText>,
    pub depth: Option<u32>,
    pub enabled: Option<bool>,
    pub clickable: Option<bool>,
    pub long_clickable: Option<bool>,
    pub scrollable: Option<bool>,
    pub checkable: Option<bool>,
    pub checked: Option<bool>,
    pub mixed: Option<bool>,
    pub focused: Option<bool>,
    pub focusable: Option<bool>,
    pub selected: Option<bool>,
    pub has_child: Option<AndroidRelation>,
    pub has_descendant: Option<AndroidRelation>,
}

/// Physical screen pixels, including the window's origin.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct AndroidBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A copy of a widget and its visible subtree. Password values are
/// removed on the device before the data reaches the host.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidElementInfo {
    pub bounds: AndroidBounds,
    pub clazz: String,
    pub pkg: String,
    pub res: String,
    pub desc: String,
    pub text: String,
    pub enabled: bool,
    pub clickable: bool,
    pub long_clickable: bool,
    pub scrollable: bool,
    pub checkable: bool,
    pub checked: bool,
    #[serde(default)]
    pub mixed: bool,
    pub focused: bool,
    pub focusable: bool,
    pub selected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Self>,
}

#[derive(Deserialize)]
pub(super) struct Row {
    parent: i32,
    #[serde(flatten)]
    pub info: AndroidElementInfo,
}

pub(super) struct Tree {
    pub rows: Vec<Row>,
    depth: Vec<u32>,
}

impl Tree {
    pub fn new(rows: Vec<Row>) -> Result<Self> {
        ensure!(rows.len() <= 4096, "Android tree too large");
        let mut depth = Vec::<u32>::with_capacity(rows.len());
        for (i, row) in rows.iter().enumerate() {
            ensure!(
                row.info.children.is_empty()
                    && row.info.bounds.width >= 0
                    && row.info.bounds.height >= 0,
                "invalid Android node"
            );
            let d = if i == 0 {
                ensure!(row.parent == -1, "invalid Android root");
                0
            } else {
                ensure!(
                    row.parent >= 0 && (row.parent as usize) < i,
                    "invalid Android parent"
                );
                depth[row.parent as usize] + 1
            };
            ensure!(d <= 64, "Android tree too deep");
            depth.push(d);
        }
        Ok(Self { rows, depth })
    }

    pub fn find(&self, selector: &AndroidSelector) -> Result<Option<usize>> {
        Ok(self.matches(selector, 0)?.into_iter().position(|ok| ok))
    }

    fn matches(&self, s: &AndroidSelector, level: u32) -> Result<Vec<bool>> {
        ensure!(level < 16, "Android selector too deep");
        let text = [&s.clazz, &s.pkg, &s.res, &s.desc, &s.text];
        let compiled = text
            .iter()
            .map(|field| match field {
                Some(AndroidText::Pattern { regex, flags }) => {
                    ensure!(
                        regex.len() <= 4096 && flags.chars().all(|c| "gimsuy".contains(c)),
                        "invalid Android regular expression"
                    );
                    Ok(Some(
                        RegexBuilder::new(regex)
                            .case_insensitive(flags.contains('i'))
                            .multi_line(flags.contains('m'))
                            .dot_matches_new_line(flags.contains('s'))
                            .size_limit(256 << 10)
                            .build()?,
                    ))
                }
                _ => Ok(None),
            })
            .collect::<Result<Vec<Option<Regex>>>>()?;
        let mut found = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let n = &row.info;
                s.depth.is_none_or(|d| d == self.depth[i])
                    && [
                        (s.enabled, n.enabled),
                        (s.clickable, n.clickable),
                        (s.long_clickable, n.long_clickable),
                        (s.scrollable, n.scrollable),
                        (s.checkable, n.checkable),
                        (s.checked, n.checked),
                        (s.mixed, n.mixed),
                        (s.focused, n.focused),
                        (s.focusable, n.focusable),
                        (s.selected, n.selected),
                    ]
                    .into_iter()
                    .all(|(expected, v)| expected.is_none_or(|b| b == v))
                    && [&n.clazz, &n.pkg, &n.res, &n.desc, &n.text]
                        .into_iter()
                        .enumerate()
                        .all(|(key, value)| match text[key] {
                            None => true,
                            Some(AndroidText::Exact(wanted)) => value == wanted,
                            Some(AndroidText::Pattern { .. }) => {
                                compiled[key].as_ref().unwrap().is_match(value)
                            }
                        })
            })
            .collect::<Vec<_>>();
        for (relation, direct) in [(&s.has_child, true), (&s.has_descendant, false)] {
            let Some(condition) = relation else { continue };
            let max = if direct {
                1
            } else {
                condition.max_depth.unwrap_or(64).min(64)
            };
            let child = self.matches(&condition.selector, level + 1)?;
            let mut nearest = vec![u32::MAX; found.len()];
            for i in (0..found.len()).rev() {
                found[i] &= nearest[i] <= max;
                if i > 0 {
                    let parent = self.rows[i].parent as usize;
                    let distance = if child[i] {
                        1
                    } else {
                        nearest[i].saturating_add(1)
                    };
                    nearest[parent] = nearest[parent].min(distance);
                }
            }
        }
        Ok(found)
    }

    pub fn subtree(mut self, root: usize) -> AndroidElementInfo {
        // Each row moves exactly once. Reverse sibling insertion keeps
        // the final result in Android's original accessibility order.
        for i in ((root + 1)..self.rows.len()).rev() {
            let parent = self.rows[i].parent;
            if parent >= root as i32 {
                let mut info = std::mem::take(&mut self.rows[i].info);
                info.children.reverse();
                self.rows[parent as usize].info.children.push(info);
            }
        }
        let mut result = std::mem::take(&mut self.rows[root].info);
        result.children.reverse();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_distance_order_and_depth() -> Result<()> {
        let tree = Tree::new(
            [(-1, "root"), (0, "outer"), (1, "Label"), (0, "last")]
                .into_iter()
                .map(|(parent, text)| Row {
                    parent,
                    info: AndroidElementInfo {
                        text: text.into(),
                        ..Default::default()
                    },
                })
                .collect(),
        )?;
        let mut condition = serde_json::json!({"depth":0,"hasDescendant":{"selector":{"text":{"regex":"^label","flags":"i"}},"maxDepth":1}});
        assert_eq!(
            tree.find(&serde_json::from_value(condition.clone())?)?,
            None
        );
        condition["hasDescendant"]["maxDepth"] = 2.into();
        assert_eq!(tree.find(&serde_json::from_value(condition)?)?, Some(0));
        let direct = serde_json::json!({"hasChild":{"selector":{"text":"Label"}}});
        assert_eq!(tree.find(&serde_json::from_value(direct)?)?, Some(1));
        let root = tree.subtree(0);
        assert_eq!(root.children[0].children[0].text, "Label");
        assert_eq!(root.children[1].text, "last");
        Ok(())
    }
}
