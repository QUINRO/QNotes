//! Logical Unicode scalar-indexed text. Windows UTF-16 indices belong in native_text.
#![allow(dead_code)] // Staged engine; application integration follows feasibility review.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextFormat {
    pub color: String,
    pub font: String,
    /// Canvas pixels at 100% zoom, not Windows points or twips.
    pub size: f32,
}
#[derive(Clone, Debug, Default)]
pub struct TextFormatPatch {
    pub color: Option<String>,
    pub font: Option<String>,
    pub size: Option<f32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FormatRun {
    pub start: usize,
    pub end: usize,
    #[serde(flatten)]
    pub format: TextFormat,
}
#[derive(Clone, Debug, PartialEq)]
pub struct RichText {
    pub text: String,
    pub runs: Vec<FormatRun>,
    pub default_format: TextFormat,
    source: Value,
}
impl RichText {
    pub fn from_item(item: &Value) -> Self {
        let text = item["text"].as_str().unwrap_or_default().to_owned();
        let size = item["size"].as_f64().unwrap_or(22.) as f32;
        let default_format = TextFormat {
            color: item["color"].as_str().unwrap_or("#0f172a").to_owned(),
            font: item["font"].as_str().unwrap_or("sans").to_owned(),
            size: if valid_size(size) { size } else { 22. },
        };
        let len = text.chars().count();
        let mut rich = Self {
            text,
            runs: vec![],
            default_format,
            source: item.clone(),
        };
        if len > 0 {
            rich.runs.push(FormatRun {
                start: 0,
                end: len,
                format: rich.default_format.clone(),
            });
        }
        // Later runs win, gaps inherit the legacy item style, malformed runs are ignored.
        if let Some(runs) = item["runs"].as_array() {
            for value in runs {
                if let Ok(run) = serde_json::from_value::<FormatRun>(value.clone()) {
                    let _ = rich.apply_format(
                        run.start..run.end,
                        TextFormatPatch {
                            color: Some(run.format.color),
                            font: Some(run.format.font),
                            size: Some(run.format.size),
                        },
                    );
                }
            }
        }
        rich
    }
    /// Updates only text/style fields; geometry, IDs and future item fields survive.
    pub fn to_item(&self) -> Value {
        let mut item = if self.source.is_object() {
            self.source.clone()
        } else {
            json!({})
        };
        item["text"] = json!(self.text);
        item["runs"] = json!(self.runs);
        item
    }
    pub fn len(&self) -> usize {
        self.text.chars().count()
    }
    pub fn native_line_endings(mut self) -> Self {
        if !self.text.contains('\r') {
            return self;
        }
        let mut text = String::with_capacity(self.text.len());
        let mut offsets = vec![0];
        let mut previous_cr = false;
        let mut end = 0;
        for ch in self.text.chars() {
            if ch != '\n' || !previous_cr {
                text.push(if ch == '\r' { '\n' } else { ch });
                end += 1;
            }
            offsets.push(end);
            previous_cr = ch == '\r';
        }
        for run in &mut self.runs {
            run.start = offsets[run.start];
            run.end = offsets[run.end];
        }
        self.runs.retain(|run| run.start < run.end);
        self.runs = merge(self.runs);
        self.text = text;
        self
    }
    fn validate_range(&self, range: &Range<usize>) -> Result<(), &'static str> {
        if range.start > range.end || range.end > self.len() {
            Err("text range is out of bounds")
        } else {
            Ok(())
        }
    }
    pub fn apply_format(
        &mut self,
        range: Range<usize>,
        patch: TextFormatPatch,
    ) -> Result<(), &'static str> {
        self.validate_range(&range)?;
        if patch.size.is_some_and(|size| !valid_size(size)) {
            return Err("font size must be finite and positive");
        }
        if range.is_empty() {
            return Ok(());
        }
        let mut runs = Vec::with_capacity(self.runs.len() + 2);
        for run in &self.runs {
            let start = run.start.max(range.start);
            let end = run.end.min(range.end);
            if start >= end {
                runs.push(run.clone());
                continue;
            }
            if run.start < start {
                runs.push(FormatRun {
                    end: start,
                    ..run.clone()
                });
            }
            let mut format = run.format.clone();
            if let Some(color) = &patch.color {
                format.color.clone_from(color);
            }
            if let Some(font) = &patch.font {
                format.font.clone_from(font);
            }
            if let Some(size) = patch.size {
                format.size = size;
            }
            runs.push(FormatRun { start, end, format });
            if end < run.end {
                runs.push(FormatRun {
                    start: end,
                    ..run.clone()
                });
            }
        }
        self.runs = merge(runs);
        Ok(())
    }
    /// Scalar-safe edit. Insertions inherit the left neighbor (first style at offset zero).
    /// Replacements inherit the first replaced character. No grapheme is silently rewritten.
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> Result<(), &'static str> {
        self.validate_range(&range)?;
        let at = if range.is_empty() {
            range.start.saturating_sub(1)
        } else {
            range.start
        };
        let format = self
            .runs
            .iter()
            .find(|r| r.start <= at && at < r.end)
            .map_or(&self.default_format, |r| &r.format)
            .clone();
        let added = text.chars().count();
        let removed = range.end - range.start;
        let mut runs = Vec::with_capacity(self.runs.len() + 1);
        for run in &self.runs {
            if run.start < range.start {
                runs.push(FormatRun {
                    end: run.end.min(range.start),
                    ..run.clone()
                });
            }
        }
        if added > 0 {
            runs.push(FormatRun {
                start: range.start,
                end: range.start + added,
                format,
            });
        }
        for run in &self.runs {
            if run.end > range.end {
                runs.push(FormatRun {
                    start: run.start.max(range.end) - removed + added,
                    end: run.end - removed + added,
                    format: run.format.clone(),
                });
            }
        }
        let start = self
            .text
            .char_indices()
            .nth(range.start)
            .map_or(self.text.len(), |(i, _)| i);
        let end = self
            .text
            .char_indices()
            .nth(range.end)
            .map_or(self.text.len(), |(i, _)| i);
        self.text.replace_range(start..end, text);
        self.runs = merge(runs);
        Ok(())
    }
}
fn valid_size(size: f32) -> bool {
    size.is_finite() && size > 0. && size <= 1638.
}
fn merge(runs: Vec<FormatRun>) -> Vec<FormatRun> {
    let mut merged: Vec<FormatRun> = Vec::with_capacity(runs.len());
    for run in runs {
        if run.start == run.end {
            continue;
        }
        if let Some(last) = merged
            .last_mut()
            .filter(|r| r.end == run.start && r.format == run.format)
        {
            last.end = run.end;
        } else {
            merged.push(run);
        }
    }
    merged
}
#[cfg(test)]
#[path = "rich_text_tests.rs"]
mod tests;
