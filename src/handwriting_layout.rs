//! Straightens handwritten lines, evens out word spacing and corrects slant.
//!
//! Real handwriting mixes short letters, tall letters (h, l, d), descenders (y, q)
//! and dots, so lines are found by clustering stroke centres and each word's
//! baseline is taken from its lower stroke feet rather than from every stroke.

use crate::canvas::point;
use eframe::egui::{Pos2, Rect, pos2};
use serde_json::{Value, json};

const UNCLEAR: &str = "Select handwriting to adjust.";
const MAX_POINTS: usize = 200_000;

#[derive(Clone, Copy, PartialEq)]
pub struct Options {
    pub spacing: bool,
    pub slant: bool,
    pub baseline: bool,
    /// Even line spacing and aligned margins inside each paragraph.
    pub lines: bool,
    /// Even letter spacing and a common baseline inside each word (not right to left).
    pub letters: bool,
    pub rtl: bool,
    pub strength: f32,
    /// Reflow width as a share of the widest line; 0 keeps the original lines.
    pub reflow: f32,
    /// 0 start, 1 centre, 2 end (start is the right edge for right-to-left writing).
    pub align: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            spacing: true,
            slant: false,
            baseline: true,
            lines: true,
            letters: true,
            rtl: false,
            strength: 0.8,
            reflow: 0.,
            align: 0,
        }
    }
}

struct Stroke {
    bounds: Rect,
    slope: Option<f32>,
    mark: bool,
}

struct Word {
    strokes: Vec<usize>,
    left: f32,
    right: f32,
    /// Baseline in the line's levelled coordinates.
    base: f32,
}

struct Line {
    words: Vec<Word>,
    skew: f32,
    pivot: f32,
    base: f32,
}

impl Line {
    fn level(&self, x: f32, y: f32) -> f32 {
        y - self.skew * (x - self.pivot)
    }
}

pub struct Layout {
    lines: Vec<Line>,
    /// Line indices of each paragraph, top to bottom.
    paragraphs: Vec<Vec<usize>>,
    strokes: Vec<Stroke>,
    height: f32,
}

fn median(values: &mut [f32]) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    let mid = values.len() / 2;
    let right = *values.get(mid)?;
    Some(if values.len().is_multiple_of(2) {
        (values[mid - 1] + right) / 2.
    } else {
        right
    })
}

/// Robust line slope: the median of pairwise slopes ignores tall letters and descenders.
fn skew_of(points: &[(f32, f32)], height: f32) -> f32 {
    if points.len() < 3 {
        return 0.;
    }
    let (left, right) = points
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), p| {
            (low.min(p.0), high.max(p.0))
        });
    let span = right - left;
    if span < height * 3. {
        return 0.;
    }
    let mut slopes = Vec::new();
    for (i, a) in points.iter().enumerate() {
        for b in &points[i + 1..] {
            let dx = b.0 - a.0;
            if dx.abs() >= height * 0.5 {
                slopes.push((b.1 - a.1) / dx);
            }
        }
    }
    let Some(skew) = median(&mut slopes) else {
        return 0.;
    };
    if skew.abs() > 0.6 || skew.abs() * span < height * 0.25 {
        0.
    } else {
        skew
    }
}

/// Slope of the text lines of a whole paragraph, found with a projection profile:
/// the slope at which the strokes pile up into the sharpest rows. Whole-paragraph
/// evidence stays reliable for tilted pages where a line spans more than its height.
fn paragraph_skew(centres: &[Pos2], height: f32) -> f32 {
    if centres.len() < 6 {
        return 0.;
    }
    let (left, right) = centres
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), p| {
            (l.min(p.x), r.max(p.x))
        });
    if right - left < height * 3. {
        return 0.;
    }
    let bin = height * 0.3;
    let score = |slope: f32| {
        let mut rows = std::collections::HashMap::<i32, u32>::new();
        for p in centres {
            *rows
                .entry(((p.y - slope * (p.x - left)) / bin).floor() as i32)
                .or_default() += 1;
        }
        rows.values().map(|&n| (n * n) as f32).sum::<f32>()
    };
    let flat = score(0.);
    let mut best = (flat, 0.);
    let mut slope = -0.35;
    while slope <= 0.35 {
        let s = score(slope);
        if s > best.0 {
            best = (s, slope);
        }
        slope += 0.02;
    }
    // Tilt must clearly sharpen the rows, otherwise the page is already level.
    if best.0 < flat * 1.12 {
        return 0.;
    }
    let mut refined = best;
    for step in -4..=4 {
        let candidate = best.1 + step as f32 * 0.005;
        let s = score(candidate);
        if s > refined.0 {
            refined = (s, candidate);
        }
    }
    refined.1
}

/// Groups stroke centres into text lines, top to bottom, following the page tilt.
/// Each group lists indices into `centres`.
pub fn line_groups(centres: &[Pos2], height: f32) -> Vec<Vec<usize>> {
    let skew = paragraph_skew(centres, height);
    let key = |i: usize| centres[i].y - skew * centres[i].x;
    let mut order: Vec<usize> = (0..centres.len()).collect();
    order.sort_by(|&a, &b| key(a).total_cmp(&key(b)));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut previous = f32::NEG_INFINITY;
    for index in order {
        if key(index) - previous > height * 0.9 || groups.is_empty() {
            groups.push(Vec::new());
        }
        previous = key(index);
        groups.last_mut().expect("a group was pushed").push(index);
    }
    groups
}

/// Paragraphs: consecutive lines whose spacing is not clearly larger than usual.
fn paragraphs_of(lines: &[Line], height: f32) -> Vec<Vec<usize>> {
    let steps: Vec<f32> = lines.windows(2).map(|p| p[1].base - p[0].base).collect();
    let usual = median(
        &mut steps
            .iter()
            .copied()
            .filter(|s| *s > 0.)
            .collect::<Vec<_>>(),
    )
    .unwrap_or(height * 2.4);
    let mut paragraphs: Vec<Vec<usize>> = Vec::new();
    for index in 0..lines.len() {
        let breaks = index > 0 && steps[index - 1] > usual * 1.6 && steps[index - 1] > height * 3.;
        if breaks || paragraphs.is_empty() {
            paragraphs.push(Vec::new());
        }
        paragraphs
            .last_mut()
            .expect("a paragraph was pushed")
            .push(index);
    }
    paragraphs
}
impl Layout {
    pub fn analyze(items: &[Value]) -> Result<Self, &'static str> {
        Self::analyze_with_words(items, None)
    }

    /// `words` optionally lists stroke indices per word, for example from the
    /// handwriting recognizer, which can split words written touching each other.
    pub fn analyze_with_words(
        items: &[Value],
        words: Option<&[Vec<usize>]>,
    ) -> Result<Self, &'static str> {
        if items.len() < 2 {
            return Err("Select at least two handwriting strokes.");
        }
        if items.len() > 2_000 {
            return Err("Select a smaller section of handwriting.");
        }
        let mut strokes = Vec::with_capacity(items.len());
        let mut count = 0usize;
        for item in items {
            if !is_editable_ink(item) {
                return Err("Select editable handwriting by itself.");
            }
            let raw = item["pts"].as_array().ok_or(UNCLEAR)?;
            count = count.saturating_add(raw.len());
            if count > MAX_POINTS {
                return Err("Select a smaller section of handwriting.");
            }
            let points: Vec<_> = raw
                .iter()
                .map(|p| point(p).map(|[x, y, _]| pos2(x, y)))
                .collect::<Option<_>>()
                .ok_or(UNCLEAR)?;
            let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
                return Err(UNCLEAR);
            };
            let delta = last - first;
            let length: f32 = points.windows(2).map(|p| p[0].distance(p[1])).sum();
            let slope = (delta.y.abs() >= 7.
                && delta.x.abs() <= delta.y.abs() * 0.45
                && delta.length() >= length * 0.95)
                .then(|| delta.x / delta.y);
            strokes.push(Stroke {
                bounds: Rect::from_points(&points),
                slope,
                mark: false,
            });
        }
        let height = median(
            &mut strokes
                .iter()
                .map(|stroke| stroke.bounds.height())
                .filter(|h| *h >= 3.)
                .collect::<Vec<_>>(),
        )
        .ok_or(UNCLEAR)?;
        for stroke in &mut strokes {
            stroke.mark = stroke.bounds.width().max(stroke.bounds.height()) < height * 0.45;
        }
        let body: Vec<usize> = (0..strokes.len()).filter(|&i| !strokes[i].mark).collect();
        if body.is_empty() {
            return Err(UNCLEAR);
        }
        if body.iter().any(|&i| {
            let b = strokes[i].bounds;
            b.height() < height * 0.35 && b.width() > height * 1.6
        }) {
            return Err("Long lines or drawings are selected. Select only the writing.");
        }

        // Lines: stroke centres of one line sit close together; a new line starts at a jump.
        let centres: Vec<Pos2> = body.iter().map(|&i| strokes[i].bounds.center()).collect();
        let groups: Vec<Vec<usize>> = line_groups(&centres, height)
            .into_iter()
            .map(|group| group.into_iter().map(|k| body[k]).collect())
            .collect();
        let mut line_of = vec![usize::MAX; strokes.len()];
        let mut lines: Vec<Line> = groups
            .iter()
            .enumerate()
            .map(|(line, members)| {
                let centres: Vec<_> = members
                    .iter()
                    .map(|&i| {
                        line_of[i] = line;
                        let c = strokes[i].bounds.center();
                        (c.x, c.y)
                    })
                    .collect();
                let pivot = centres.iter().map(|c| c.0).sum::<f32>() / centres.len() as f32;
                Line {
                    words: Vec::new(),
                    skew: skew_of(&centres, height),
                    pivot,
                    base: 0.,
                }
            })
            .collect();

        // Words: from the recognizer when available, otherwise from horizontal gaps.
        let mut word_groups: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut taken = vec![false; strokes.len()];
        if let Some(words) = words {
            for group in words {
                let members: Vec<_> = group
                    .iter()
                    .copied()
                    .filter(|&i| i < strokes.len() && !taken[i])
                    .collect();
                let mut votes = vec![0usize; lines.len()];
                for &i in &members {
                    if line_of[i] != usize::MAX {
                        votes[line_of[i]] += 1;
                    }
                }
                let Some((line, _)) = votes
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| **v > 0)
                    .max_by_key(|(_, v)| **v)
                else {
                    continue;
                };
                for &i in &members {
                    taken[i] = true;
                }
                word_groups.push((line, members));
            }
        }
        for (line, members) in groups.iter().enumerate() {
            let mut free: Vec<_> = members.iter().copied().filter(|&i| !taken[i]).collect();
            free.sort_by(|&a, &b| {
                strokes[a]
                    .bounds
                    .left()
                    .total_cmp(&strokes[b].bounds.left())
            });
            // Glyph clusters: strokes whose horizontal extents overlap.
            let mut clusters: Vec<(f32, f32, Vec<usize>)> = Vec::new();
            for i in free {
                let b = strokes[i].bounds;
                match clusters.last_mut() {
                    Some(last) if b.left() - last.1 <= height * 0.08 => {
                        last.1 = last.1.max(b.right());
                        last.2.push(i);
                    }
                    _ => clusters.push((b.left(), b.right(), vec![i])),
                }
            }
            let mut gaps: Vec<f32> = clusters.windows(2).map(|p| p[1].0 - p[0].1).collect();
            gaps.sort_by(f32::total_cmp);
            // Prefer a clear break between letter gaps and word gaps when there is one.
            let threshold = gaps
                .windows(2)
                .filter(|p| p[1] >= height * 0.3 && p[1] >= p[0].max(0.5) * 2.5)
                .map(|p| (p[0].max(0.5) * p[1]).sqrt())
                .next()
                .unwrap_or(height * 0.42);
            let mut current: Option<(f32, Vec<usize>)> = None;
            for (left, right, members) in clusters {
                match current.as_mut() {
                    Some((end, word)) if left - *end <= threshold => {
                        *end = end.max(right);
                        word.extend(members);
                    }
                    _ => {
                        if let Some((_, word)) = current.take() {
                            word_groups.push((line, word));
                        }
                        current = Some((right, members));
                    }
                }
            }
            if let Some((_, word)) = current {
                word_groups.push((line, word));
            }
        }
        for (line, members) in word_groups {
            let body: Vec<_> = members
                .iter()
                .copied()
                .filter(|&i| !strokes[i].mark)
                .collect();
            if body.is_empty() {
                continue;
            }
            let row = &lines[line];
            let mut feet: Vec<_> = body
                .iter()
                .map(|&i| {
                    let b = strokes[i].bounds;
                    row.level(b.center().x, b.bottom())
                })
                .collect();
            feet.sort_by(f32::total_cmp);
            let base = feet[(feet.len() - 1) * 2 / 5];
            let left = body
                .iter()
                .map(|&i| strokes[i].bounds.left())
                .fold(f32::INFINITY, f32::min);
            let right = body
                .iter()
                .map(|&i| strokes[i].bounds.right())
                .fold(f32::NEG_INFINITY, f32::max);
            for &i in &members {
                taken[i] = true;
            }
            lines[line].words.push(Word {
                strokes: members,
                left,
                right,
                base,
            });
        }
        // Dots, accents and other small marks join the word they sit over.
        for index in 0..strokes.len() {
            if taken[index] {
                continue;
            }
            let mark = strokes[index].bounds;
            let centre = mark.center();
            let best = lines
                .iter()
                .enumerate()
                .flat_map(|(l, line)| {
                    line.words.iter().enumerate().map(move |(w, word)| {
                        let dx = (word.left - mark.right())
                            .max(mark.left() - word.right)
                            .max(0.);
                        let y = line.level(centre.x, centre.y);
                        let dy = (word.base - height * 2.2 - y)
                            .max(y - word.base - height * 1.2)
                            .max(0.);
                        (dx + dy * 1.5, l, w)
                    })
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((distance, line, word)) = best else {
                return Err(UNCLEAR);
            };
            // A mark far from every word belongs to something else; leave it where it is.
            if distance > height * 3.5 {
                continue;
            }
            lines[line].words[word].strokes.push(index);
        }
        for line in &mut lines {
            line.words.sort_by(|a, b| a.left.total_cmp(&b.left));
            line.base =
                median(&mut line.words.iter().map(|w| w.base).collect::<Vec<_>>()).unwrap_or(0.);
        }
        let paragraphs = paragraphs_of(&lines, height);
        Ok(Self {
            lines,
            paragraphs,
            strokes,
            height,
        })
    }

    pub fn word_count(&self) -> usize {
        self.lines.iter().map(|line| line.words.len()).sum()
    }

    /// Width of the widest line, the 100% point for reflowing.
    pub fn natural_width(&self) -> f32 {
        self.lines
            .iter()
            .filter_map(|line| Some(line.words.last()?.right - line.words.first()?.left))
            .fold(0., f32::max)
    }

    /// Edit Handwriting: words flow into rows no wider than the chosen width, like
    /// typed text. Each word keeps its shape; lines are levelled and evenly spaced.
    pub fn reflow(&self, items: &[Value], options: Options) -> Vec<Value> {
        let mut output = items.to_vec();
        let h = self.height;
        // Each paragraph flows on its own, so separate paragraphs stay separate.
        let mut words: Vec<(&Line, &Word)> = Vec::new();
        let mut paragraph_starts = std::collections::HashSet::new();
        for paragraph in &self.paragraphs {
            paragraph_starts.insert(words.len());
            for &index in paragraph {
                let line = &self.lines[index];
                let mut ordered: Vec<&Word> = line.words.iter().collect();
                if options.rtl {
                    ordered.reverse();
                }
                words.extend(ordered.into_iter().map(|word| (line, word)));
            }
        }
        if words.is_empty() {
            return output;
        }
        let mut gaps: Vec<f32> = self
            .lines
            .iter()
            .flat_map(|line| line.words.windows(2).map(|p| p[1].left - p[0].right))
            .filter(|gap| *gap > h * 0.15)
            .collect();
        let gap = median(&mut gaps)
            .unwrap_or(h * 0.7)
            .clamp(h * 0.45, h * 1.3);
        let mut steps: Vec<f32> = self
            .lines
            .windows(2)
            .map(|p| p[1].base - p[0].base)
            .filter(|step| *step > h)
            .collect();
        let line_height = median(&mut steps).unwrap_or(h * 2.4);
        let widest_word = words
            .iter()
            .map(|(_, word)| word.right - word.left)
            .fold(0., f32::max);
        let width = (self.natural_width() * options.reflow.clamp(0.1, 1.)).max(widest_word);
        let block_left = words
            .iter()
            .map(|(_, word)| word.left)
            .fold(f32::INFINITY, f32::min);
        let block_right = words
            .iter()
            .map(|(_, word)| word.right)
            .fold(f32::NEG_INFINITY, f32::max);
        let mut rows: Vec<Vec<(&Line, &Word)>> = vec![Vec::new()];
        let mut starts = vec![true];
        let mut used = 0.;
        for (n, (line, word)) in words.into_iter().enumerate() {
            let size = word.right - word.left;
            let paragraph_start = n > 0 && paragraph_starts.contains(&n);
            let empty = rows.last().is_none_or(Vec::is_empty);
            let needed = if empty { size } else { used + gap + size };
            if !empty && (paragraph_start || needed > width + 0.5) {
                rows.push(vec![(line, word)]);
                starts.push(paragraph_start);
                used = size;
            } else if let Some(row) = rows.last_mut() {
                row.push((line, word));
                used = needed;
            }
        }
        let mut gap_below = 0.;
        let first_base = self.lines[0].base;
        let origin = if options.rtl {
            block_right - width
        } else {
            block_left
        };
        for (r, row) in rows.iter().enumerate() {
            if r > 0 && starts[r] {
                gap_below += line_height * 0.8;
            }
            let filled = row
                .iter()
                .map(|(_, word)| word.right - word.left)
                .sum::<f32>()
                + gap * row.len().saturating_sub(1) as f32;
            let free = (width - filled).max(0.);
            let offset = match (options.align, options.rtl) {
                (1, _) => free / 2.,
                (0, false) | (2, true) => 0.,
                _ => free,
            };
            let base = first_base + r as f32 * line_height + gap_below;
            let mut cursor = origin + offset;
            // Right-to-left rows are laid out on screen from their last word.
            let placed: Vec<&(&Line, &Word)> = if options.rtl {
                row.iter().rev().collect()
            } else {
                row.iter().collect()
            };
            for (line, word) in placed {
                let dx = cursor - word.left;
                let dy = base - word.base;
                for &index in &word.strokes {
                    let Some(points) = output[index]["pts"].as_array_mut() else {
                        continue;
                    };
                    for value in points {
                        let Some([x, y, _]) = point(value) else {
                            continue;
                        };
                        value[0] = json!(x + dx);
                        value[1] = json!(line.level(x, y) + dy);
                    }
                }
                cursor += (word.right - word.left) + gap;
            }
        }
        output
    }

    /// Per line `(dx, dy)`: even line spacing and aligned margins inside each
    /// paragraph. The first line of the selection stays put, paragraph breaks keep
    /// their size, and an indent or a bullet (a margin far from the rest) is left.
    fn line_shifts(&self, options: Options) -> Vec<(f32, f32)> {
        let mut shifts = vec![(0., 0.); self.lines.len()];
        if !options.lines || self.lines.len() < 2 {
            return shifts;
        }
        let strength = options.strength.clamp(0., 1.);
        let h = self.height;
        let mut within: Vec<f32> = Vec::new();
        for paragraph in &self.paragraphs {
            within.extend(
                paragraph
                    .windows(2)
                    .map(|p| self.lines[p[1]].base - self.lines[p[0]].base),
            );
        }
        let target = median(&mut within).filter(|s| *s > h);
        let mut corrected = self.lines[0].base;
        for paragraph in &self.paragraphs {
            for (n, &index) in paragraph.iter().enumerate() {
                let line = &self.lines[index];
                if index > 0 {
                    let step = line.base - self.lines[index - 1].base;
                    let wanted = match target {
                        Some(t) if n > 0 => step + (t - step).clamp(-h * 0.6, h * 0.6),
                        _ => step,
                    };
                    corrected += wanted;
                }
                shifts[index].1 = (corrected - line.base) * strength;
            }
            // Margins: the edge where writing starts (right edge for right-to-left).
            let edge = |line: &Line| {
                if options.rtl {
                    line.words.last().map(|w| w.right)
                } else {
                    line.words.first().map(|w| w.left)
                }
            };
            let mut edges: Vec<f32> = paragraph
                .iter()
                .skip(1)
                .filter_map(|&i| edge(&self.lines[i]))
                .collect();
            if edges.len() >= 2
                && let Some(common) = median(&mut edges)
            {
                for &i in paragraph.iter().skip(1) {
                    if let Some(at) = edge(&self.lines[i])
                        && (common - at).abs() < h * 2.5
                    {
                        shifts[i].0 = (common - at) * strength;
                    }
                }
            }
        }
        shifts
    }

    /// Letter clusters of a word, left to right: `(left, right, foot, strokes)`.
    /// The foot is the bottom of the cluster in the levelled coordinates of the line.
    fn word_letters(&self, line: &Line, word: &Word) -> Vec<(f32, f32, f32, Vec<usize>)> {
        let bounds: Vec<[f32; 4]> = word
            .strokes
            .iter()
            .map(|&i| {
                let b = self.strokes[i].bounds;
                [b.left(), b.top(), b.right(), b.bottom()]
            })
            .collect();
        crate::word_split::clusters(&bounds)
            .into_iter()
            .map(|members| {
                let mut left = f32::INFINITY;
                let mut right = f32::NEG_INFINITY;
                let mut bottom = f32::NEG_INFINITY;
                for &k in &members {
                    left = left.min(bounds[k][0]);
                    right = right.max(bounds[k][2]);
                    bottom = bottom.max(bounds[k][3]);
                }
                let foot = line.level((left + right) / 2., bottom);
                (
                    left,
                    right,
                    foot,
                    members.into_iter().map(|k| word.strokes[k]).collect(),
                )
            })
            .collect()
    }

    pub fn preview(&self, items: &[Value], options: Options) -> Vec<Value> {
        if options.reflow > 0. {
            return self.reflow(items, options);
        }
        let mut output = items.to_vec();
        let strength = options.strength.clamp(0., 1.);
        let h = self.height;
        let shifts = self.line_shifts(options);
        for (line_index, line) in self.lines.iter().enumerate() {
            let (line_dx, line_dy) = shifts[line_index];
            let words = &line.words;
            let level = if options.baseline {
                line.skew * strength
            } else {
                0.
            };
            // Letters: even spacing and a common baseline inside each word. Right to
            // left (cursive) writing keeps its letters; only whole words move there.
            let letters: Vec<_> = words
                .iter()
                .map(|word| {
                    if options.letters && !options.rtl {
                        self.word_letters(line, word)
                    } else {
                        Vec::new()
                    }
                })
                .collect();
            let mut letter_gaps: Vec<f32> = letters
                .iter()
                .flat_map(|word| word.windows(2).map(|p| p[1].0 - p[0].1))
                .filter(|g| *g >= -h * 0.05)
                .collect();
            let letter_target = median(&mut letter_gaps);
            let mut stroke_shift = vec![(0f32, 0f32); self.strokes.len()];
            let mut grow = vec![0f32; words.len()];
            for ((word, clusters), grown) in words.iter().zip(&letters).zip(&mut grow) {
                if clusters.len() < 2 {
                    continue;
                }
                let mut dx = 0.;
                for (k, cluster) in clusters.iter().enumerate() {
                    if k > 0 {
                        let gap = cluster.0 - clusters[k - 1].1;
                        if let Some(target) = letter_target
                            && gap >= -h * 0.05
                        {
                            dx += ((target - gap) * 0.6 * strength).clamp(-h * 0.35, h * 0.35);
                        }
                    }
                    let dy = if options.baseline && (cluster.2 - word.base).abs() < h * 0.5 {
                        (word.base - cluster.2) * strength * 0.9
                    } else {
                        0.
                    };
                    for &i in &cluster.3 {
                        stroke_shift[i] = (dx, dy);
                    }
                    *grown = dx;
                }
            }
            let gaps: Vec<f32> = words.windows(2).map(|p| p[1].left - p[0].right).collect();
            let mut offsets = vec![0.; words.len()];
            let target = if options.spacing && !gaps.is_empty() {
                let mut real: Vec<_> = gaps.iter().copied().filter(|g| *g > h * 0.15).collect();
                Some(
                    if real.len() >= 2 {
                        median(&mut real).unwrap_or(h * 0.9)
                    } else {
                        h * 0.9
                    }
                    .clamp(h * 0.8, h * 1.5),
                )
            } else {
                None
            };
            for (i, gap) in gaps.iter().enumerate() {
                let spacing = target.map_or(0., |t| (t - gap) * strength);
                offsets[i + 1] = offsets[i] + grow[i] + spacing;
            }
            if options.rtl && target.is_some() {
                let last = offsets[offsets.len() - 1];
                for offset in &mut offsets {
                    *offset -= last;
                }
            }
            let slope = if options.slant {
                let mut slopes: Vec<_> = words
                    .iter()
                    .flat_map(|word| word.strokes.iter())
                    .filter_map(|&i| self.strokes[i].slope)
                    .collect();
                if slopes.len() >= 3 {
                    median(&mut slopes)
                        .filter(|s| s.abs() >= 0.05)
                        .unwrap_or(0.)
                } else {
                    0.
                }
            } else {
                0.
            };
            for (word, &offset) in words.iter().zip(&offsets) {
                let rise = if options.baseline {
                    (line.base - word.base).clamp(-h * 1.1, h * 1.1) * strength
                } else {
                    0.
                };
                if offset.abs() < 0.001
                    && rise.abs() < 0.001
                    && slope == 0.
                    && level.abs() < 0.0001
                    && line_dx.abs() < 0.001
                    && line_dy.abs() < 0.001
                    && word.strokes.iter().all(|&i| stroke_shift[i] == (0., 0.))
                {
                    continue;
                }
                for &index in &word.strokes {
                    let (letter_dx, letter_dy) = stroke_shift[index];
                    let Some(points) = output[index]["pts"].as_array_mut() else {
                        continue;
                    };
                    for value in points {
                        let Some([x, y, _]) = point(value) else {
                            continue;
                        };
                        let levelled = line.level(x, y);
                        value[0] = json!(
                            x + offset + letter_dx + line_dx
                                - slope * strength * (levelled - word.base)
                        );
                        value[1] = json!(y - level * (x - line.pivot) + rise + line_dy + letter_dy);
                    }
                }
            }
        }
        output
    }
}

pub fn bounds(items: &[Value]) -> Rect {
    items
        .iter()
        .filter_map(|item| item["pts"].as_array())
        .flatten()
        .filter_map(point)
        .map(|[x, y, _]| Pos2::new(x, y))
        .fold(Rect::NOTHING, |mut bounds, point| {
            bounds.extend_with(point);
            bounds
        })
}

/// True for a pen stroke that handwriting adjustment may move.
pub fn is_editable_ink(item: &Value) -> bool {
    item["type"] == "stroke"
        && item["locked"] != true
        && !matches!(item["tool"].as_str(), Some("highlighter" | "pixel"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stem(x: f32, bottom: f32) -> Value {
        json!({"type":"stroke","tool":"ballpoint","color":"#223344","opacity":0.6,
            "pts":[[x,bottom-20.,0.18],[x+2.5,bottom-10.,0.53],[x+5.,bottom,0.92]]})
    }

    /// Letters with an x-height of 20: tall letters reach 40, descenders 18 below,
    /// and an `i` gets a separate dot, like real handwriting.
    fn letter(x: f32, base: f32, kind: char) -> Vec<Value> {
        let (top, bottom) = match kind {
            'h' | 'l' | 'd' | 't' => (base - 40., base),
            'y' | 'q' | 'g' => (base - 20., base + 18.),
            _ => (base - 20., base),
        };
        let mut strokes = vec![json!({"type":"stroke","tool":"ballpoint",
            "pts":[[x,top,0.5],[x+4.,bottom,0.5],[x+8.,top+6.,0.5],[x+12.,bottom,0.5]]})];
        if kind == 'i' {
            strokes.push(json!({"type":"stroke","tool":"ballpoint",
                "pts":[[x+6.,base-30.,0.5],[x+6.5,base-29.,0.5]]}));
        }
        strokes
    }

    /// Writes `words` with the given gaps after each word, drifting `drift` px per px.
    fn sentence(words: &[(&str, f32)], top: f32, drift: f32) -> (Vec<Value>, Vec<Vec<usize>>) {
        let mut items = Vec::new();
        let mut groups = Vec::new();
        let mut x = 0.;
        for (word, gap) in words {
            let mut group = Vec::new();
            for c in word.chars() {
                for stroke in letter(x, top + drift * x, c) {
                    group.push(items.len());
                    items.push(stroke);
                }
                x += 14.;
            }
            groups.push(group);
            x += gap;
        }
        (items, groups)
    }

    fn all(strength: f32) -> Options {
        Options {
            spacing: true,
            slant: false,
            baseline: true,
            lines: false,
            letters: false,
            rtl: false,
            strength,
            reflow: 0.,
            align: 0,
        }
    }

    fn word_gaps(items: &[Value], groups: &[Vec<usize>]) -> Vec<f32> {
        let spans: Vec<_> = groups
            .iter()
            .map(|g| {
                let members: Vec<_> = g.iter().map(|&i| items[i].clone()).collect();
                let b = bounds(&members);
                (b.left(), b.right())
            })
            .collect();
        spans.windows(2).map(|p| p[1].0 - p[0].1).collect()
    }

    #[test]
    fn real_handwriting_with_tall_letters_descenders_and_dots_is_accepted() {
        let words = [
            ("hello", 30.),
            ("world", 8.),
            ("my", 40.),
            ("name", 12.),
            ("is", 26.),
            ("qu", 0.),
        ];
        let (items, groups) = sentence(&words, 100., 0.);
        let layout = Layout::analyze(&items).expect("ordinary handwriting is adjustable");
        assert_eq!(layout.lines.len(), 1);
        assert_eq!(layout.word_count(), 6);
        let adjusted = layout.preview(&items, all(1.));
        let gaps = word_gaps(&adjusted, &groups);
        let (low, high) = gaps
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), g| (a.min(*g), b.max(*g)));
        assert!(high - low < 1., "gaps should be even: {gaps:?}");
        // Descenders stay below the line: the word "my" is not lifted.
        let foot = |items: &[Value], i: usize| items[i]["pts"][1][1].as_f64().unwrap();
        let my = groups[2][0];
        assert_eq!(foot(&adjusted, my), foot(&items, my));
    }

    #[test]
    fn a_drifting_line_is_levelled_and_its_dots_follow() {
        let words = [("hello", 16.), ("world", 16.), ("in", 16.), ("time", 0.)];
        let (items, groups) = sentence(&words, 100., 0.21);
        let layout = Layout::analyze(&items).expect("a drifting line is adjustable");
        assert_eq!(layout.lines.len(), 1);
        let levelled = layout.preview(&items, all(1.));
        let base_of = |items: &[Value], group: &[usize]| {
            items[group[group.len() - 1]]["pts"][1][1].as_f64().unwrap()
        };
        let bases: Vec<_> = groups.iter().map(|g| base_of(&levelled, g)).collect();
        let spread = bases.iter().copied().fold(f64::MIN, f64::max)
            - bases.iter().copied().fold(f64::MAX, f64::min);
        assert!(spread < 1.5, "baselines still spread {spread}: {bases:?}");
        let before: Vec<_> = groups.iter().map(|g| base_of(&items, g)).collect();
        assert!(before[3] - before[0] > 40.);
        // The dot of the "i" in "in" moves with its stem.
        let stem = groups[2][0];
        let dot = groups[2][1];
        let dy = |i: usize| {
            levelled[i]["pts"][0][1].as_f64().unwrap() - items[i]["pts"][0][1].as_f64().unwrap()
        };
        assert!((dy(stem) - dy(dot)).abs() < 1.5);
    }

    #[test]
    fn words_written_touching_are_split_when_the_recognizer_names_them() {
        let words = [("hello", 1.), ("world", 1.), ("my", 1.), ("name", 0.)];
        let (items, groups) = sentence(&words, 100., 0.);
        let geometry = Layout::analyze(&items).unwrap();
        assert_eq!(geometry.word_count(), 1);
        let layout = Layout::analyze_with_words(&items, Some(&groups)).unwrap();
        assert_eq!(layout.word_count(), 4);
        let spaced = layout.preview(&items, all(1.));
        assert!(word_gaps(&spaced, &groups).iter().all(|g| *g >= 9.));
    }

    #[test]
    fn reflow_wraps_words_into_rows_and_aligns_them() {
        let words = [("hello", 16.), ("world", 16.), ("my", 16.), ("name", 0.)];
        let (items, groups) = sentence(&words, 100., 0.);
        let layout = Layout::analyze(&items).unwrap();
        let natural = layout.natural_width();
        let narrow = |align| {
            layout.preview(
                &items,
                Options {
                    reflow: 0.45,
                    align,
                    ..Options::default()
                },
            )
        };
        let left = narrow(0);
        let span = |items: &[Value], group: &[usize]| {
            let members: Vec<_> = group.iter().map(|&i| items[i].clone()).collect();
            bounds(&members)
        };
        // "world" no longer fits beside "hello", so it starts the second row, and "my" follows it.
        let hello = span(&left, &groups[0]);
        let world = span(&left, &groups[1]);
        let my = span(&left, &groups[2]);
        assert!(
            world.top() > hello.bottom() - 25.,
            "rows: {hello:?} {world:?}"
        );
        assert!(world.center().y > hello.center().y + 20.);
        assert!((world.left() - hello.left()).abs() < 1.);
        assert!(my.left() > world.right());
        for group in &groups {
            assert!(span(&left, group).right() <= hello.left() + natural * 0.45 + 1.);
        }
        // Right alignment pushes the shorter second row to the right edge.
        let right = narrow(2);
        assert!(span(&right, &groups[1]).left() > span(&left, &groups[1]).left() + 5.);
        // Arabic starts from the right: the first word sits at the right edge.
        let rtl = layout.preview(
            &items,
            Options {
                reflow: 0.45,
                rtl: true,
                ..Options::default()
            },
        );
        let block_right = bounds(&items).right();
        assert!((span(&rtl, &groups[3]).right() - block_right).abs() < 1.);
    }

    /// A paragraph: each line is `(top, left, drift)` of "hello world".
    fn paragraph(lines: &[(f32, f32, f32)]) -> Vec<Value> {
        let mut items = Vec::new();
        for &(top, left, drift) in lines {
            let (mut line, _) = sentence(&[("hello", 20.), ("world", 0.)], top, drift);
            for item in &mut line {
                for p in item["pts"].as_array_mut().unwrap() {
                    p[0] = json!(p[0].as_f64().unwrap() + f64::from(left));
                }
            }
            items.extend(line);
        }
        items
    }

    /// Bottom of each line's strokes, grouped by the line they were written in.
    fn line_bottoms(items: &[Value], per_line: usize) -> Vec<f32> {
        items
            .chunks(per_line)
            .map(|chunk| {
                let mut ys: Vec<f32> = chunk
                    .iter()
                    .flat_map(|i| i["pts"].as_array().unwrap().iter())
                    .map(|p| p[1].as_f64().unwrap() as f32)
                    .collect();
                ys.sort_by(f32::total_cmp);
                ys[ys.len() / 2]
            })
            .collect()
    }

    fn lefts(items: &[Value], per_line: usize) -> Vec<f32> {
        items.chunks(per_line).map(|c| bounds(c).left()).collect()
    }

    fn lined(strength: f32) -> Options {
        Options {
            lines: true,
            spacing: false,
            baseline: false,
            ..all(strength)
        }
    }

    #[test]
    fn a_tilted_paragraph_is_read_as_separate_lines() {
        let items = paragraph(&[(100., 0., 0.3), (170., 0., 0.3), (240., 0., 0.3)]);
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(layout.lines.len(), 3);
        assert_eq!(layout.paragraphs.len(), 1);
    }

    #[test]
    fn uneven_line_spacing_is_evened_and_paragraph_breaks_are_kept() {
        let items = paragraph(&[
            (100., 0., 0.),
            (172., 0., 0.),
            (240., 0., 0.),
            (380., 0., 0.),
            (449., 0., 0.),
        ]);
        let per_line = items.len() / 5;
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(
            layout.paragraphs.len(),
            2,
            "the big gap is a paragraph break"
        );
        let out = layout.preview(&items, lined(1.));
        let before = line_bottoms(&items, per_line);
        let after = line_bottoms(&out, per_line);
        let step = |v: &[f32], i: usize| v[i + 1] - v[i];
        assert!((step(&after, 0) - step(&after, 1)).abs() < 1., "{after:?}");
        assert!(
            (step(&after, 2) - step(&before, 2)).abs() < 8.,
            "break kept"
        );
        assert_eq!(after[0], before[0], "the first line stays put");
    }

    #[test]
    fn margins_align_but_an_indent_or_bullet_is_left_alone() {
        let items = paragraph(&[
            (100., 40., 0.),
            (170., 0., 0.),
            (240., 6., 0.),
            (310., -4., 0.),
            (380., 90., 0.),
        ]);
        let per_line = items.len() / 5;
        let layout = Layout::analyze(&items).unwrap();
        let out = layout.preview(&items, lined(1.));
        let (before, after) = (lefts(&items, per_line), lefts(&out, per_line));
        assert!((after[0] - before[0]).abs() < 0.5, "indent kept");
        assert!((after[1] - after[2]).abs() < 1. && (after[2] - after[3]).abs() < 1.);
        assert!(
            (after[4] - before[4]).abs() < 0.5,
            "a far-off line is not pulled in"
        );
    }

    #[test]
    fn letters_get_even_spacing_and_a_common_baseline() {
        let xs = [0., 13., 31., 46., 65., 82.];
        let bases = [100., 106., 96., 103., 99., 108.];
        let mut items = Vec::new();
        let mut spans = Vec::new();
        for ((c, &x), &b) in "hellow".chars().zip(&xs).zip(&bases) {
            let strokes = letter(x, b, c);
            spans.push(items.len()..items.len() + strokes.len());
            items.extend(strokes);
        }
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(layout.word_count(), 1);
        let measure = |items: &[Value]| {
            let boxes: Vec<_> = spans.iter().map(|s| bounds(&items[s.clone()])).collect();
            let gaps: Vec<f32> = boxes
                .windows(2)
                .map(|p| p[1].left() - p[0].right())
                .collect();
            let feet: Vec<f32> = boxes.iter().map(|b| b.bottom()).collect();
            let spread = |v: &[f32]| {
                v.iter().copied().fold(f32::MIN, f32::max)
                    - v.iter().copied().fold(f32::MAX, f32::min)
            };
            (spread(&gaps), spread(&feet))
        };
        let out = layout.preview(
            &items,
            Options {
                letters: true,
                ..all(1.)
            },
        );
        let (gap_before, foot_before) = measure(&items);
        let (gap_after, foot_after) = measure(&out);
        assert!(
            gap_after < gap_before * 0.7,
            "gaps {gap_before} -> {gap_after}"
        );
        assert!(
            foot_after < foot_before * 0.3,
            "feet {foot_before} -> {foot_after}"
        );
        // Off: nothing moves inside the word.
        assert_eq!(layout.preview(&items, all(1.)), items);
    }

    #[test]
    fn a_dense_page_of_writing_is_no_longer_refused() {
        let items: Vec<Value> = (0..12)
            .flat_map(|row| (0..45).map(move |n| stem(n as f32 * 15., 40. + row as f32 * 70.)))
            .collect();
        assert!(items.len() > 400);
        assert!(Layout::analyze(&items).is_ok());
    }

    #[test]
    fn a_mark_far_from_every_word_stays_where_it_is() {
        let (mut items, _) = sentence(&[("hello", 20.), ("world", 0.)], 100., 0.);
        let far =
            json!({"type":"stroke","tool":"ballpoint","pts":[[400.,-900.,0.5],[401.,-899.,0.5]]});
        items.push(far.clone());
        let layout = Layout::analyze(&items).unwrap();
        let out = layout.preview(&items, all(1.));
        assert_eq!(
            out.last().unwrap(),
            &far,
            "the distant dot is not dragged along"
        );
    }

    #[test]
    fn reflow_keeps_two_paragraphs_apart() {
        let mut items = paragraph(&[
            (100., 0., 0.),
            (170., 0., 0.),
            (360., 0., 0.),
            (430., 0., 0.),
        ]);
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(layout.paragraphs.len(), 2);
        let wide = Options {
            reflow: 1.,
            ..all(1.)
        };
        let out = layout.reflow(&items, wide);
        items.clear();
        let per_line = out.len() / 4;
        let rows: Vec<f32> = out
            .chunks(per_line)
            .map(|chunk| bounds(chunk).center().y)
            .collect();
        // The gap between the second and third lines (a paragraph break) stays larger
        // than the gaps inside a paragraph.
        assert!(rows[2] - rows[1] > (rows[1] - rows[0]) * 1.3, "{rows:?}");
    }
    #[test]
    fn two_lines_are_adjusted_separately() {
        let (mut items, _) = sentence(&[("hello", 30.), ("you", 6.), ("all", 0.)], 100., 0.);
        let (second, _) = sentence(&[("again", 16.), ("here", 0.)], 180., 0.);
        items.extend(second);
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(layout.lines.len(), 2);
        assert_eq!(layout.word_count(), 5);
    }

    #[test]
    fn english_spacing_slant_and_baseline_are_independent_across_lines() {
        let items = vec![
            stem(0., 20.),
            stem(15., 23.),
            stem(40., 20.),
            stem(0., 56.),
            stem(15., 56.),
            stem(40., 56.),
        ];
        let layout = Layout::analyze(&items).unwrap();
        assert_eq!(layout.lines.len(), 2);
        let adjust = |spacing, slant, baseline| {
            layout.preview(
                &items,
                Options {
                    spacing,
                    slant,
                    baseline,
                    lines: false,
                    letters: false,
                    rtl: false,
                    strength: 1.,
                    reflow: 0.,
                    align: 0,
                },
            )
        };
        let spacing = adjust(true, false, false);
        let slant = adjust(false, true, false);
        let baseline = adjust(false, false, true);
        assert!(spacing[1]["pts"][0][0].as_f64().unwrap() > 15.);
        assert_eq!(spacing[1]["pts"][0][1], items[1]["pts"][0][1]);
        assert_eq!(slant[1]["pts"][0][0], slant[1]["pts"][2][0]);
        assert_eq!(slant[1]["pts"][0][1], items[1]["pts"][0][1]);
        assert_eq!(baseline[1]["pts"][2][1], items[0]["pts"][2][1]);
        assert_eq!(baseline[1]["pts"][0][0], items[1]["pts"][0][0]);
        assert_eq!(baseline[4], items[4]);
        for changed in [spacing, slant, baseline] {
            for (original, revised) in items.iter().zip(changed) {
                assert_eq!(original["opacity"], revised["opacity"]);
                assert_eq!(original["pts"][1][2], revised["pts"][1][2]);
            }
        }
    }

    #[test]
    fn arabic_word_spacing_keeps_dots_with_their_connected_stroke() {
        let word = |x| {
            json!({"type":"stroke","tool":"brush",
            "pts":[[x,20.,0.4],[x+4.,0.,0.6],[x+8.,18.,0.8],[x+12.,20.,0.5]]})
        };
        let items = vec![
            word(0.),
            word(24.),
            word(56.),
            json!({"type":"stroke","tool":"brush","pts":[[30.,-5.,0.7]]}),
        ];
        let layout = Layout::analyze(&items).unwrap();
        let preview = layout.preview(
            &items,
            Options {
                rtl: true,
                strength: 1.,
                ..Options::default()
            },
        );
        assert_eq!(preview[2], items[2]);
        let dx = |i: usize| {
            preview[i]["pts"][0][0].as_f64().unwrap() - items[i]["pts"][0][0].as_f64().unwrap()
        };
        assert!(dx(1).abs() > 3.);
        assert!((dx(1) - dx(3)).abs() < 0.001);
        assert_eq!(preview[3]["pts"][0][2], items[3]["pts"][0][2]);
    }

    #[test]
    fn rejects_a_fraction_bar_but_keeps_stray_dots() {
        let mut items = vec![stem(0., 20.), stem(15., 20.), stem(40., 20.)];
        items.push(json!({"type":"stroke","pts":[[0.,-4.,0.5],[45.,-4.,0.5]]}));
        assert!(Layout::analyze(&items).is_err());
        items.pop();
        items.push(json!({"type":"stroke","pts":[[70.,-5.,0.7]]}));
        assert!(Layout::analyze(&items).is_ok());
    }
}
