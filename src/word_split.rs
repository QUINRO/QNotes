//! Splits handwriting written without gaps ("helloworld") into words.
//!
//! Neither pen gaps nor the Windows recognizer say where a word ends when the
//! writing is continuous. Each letter is recognized on its own, with its
//! alternatives, and the best way to cut the sequence into dictionary words wins.

use std::collections::HashMap;
use std::sync::OnceLock;

const LONGEST_WORD: usize = 16;
/// Cost of a cluster that belongs to no known word.
const UNKNOWN: f32 = 3.;
/// Cost of preferring a letter's n-th alternative over its first.
const ALTERNATIVE: f32 = 0.9;

fn dictionary() -> &'static HashMap<&'static str, usize> {
    static WORDS: OnceLock<HashMap<&'static str, usize>> = OnceLock::new();
    WORDS.get_or_init(|| {
        let mut map = HashMap::new();
        for word in include_str!("words_en.txt").split_whitespace() {
            let rank = map.len();
            // One letter words are only "a" and "i"; other single letters are noise.
            if word.len() > 1 || matches!(word, "a" | "i") {
                map.entry(word).or_insert(rank);
            }
        }
        map
    })
}

/// Bounding boxes `[x0, y0, x1, y1]` of strokes to letter clusters, left to
/// right. Strokes that overlap horizontally form one letter; dots join the
/// nearest letter.
pub fn clusters(bounds: &[[f32; 4]]) -> Vec<Vec<usize>> {
    let mut heights: Vec<f32> = bounds
        .iter()
        .map(|b| b[3] - b[1])
        .filter(|h| *h >= 3.)
        .collect();
    heights.sort_by(f32::total_cmp);
    let unit = heights.get(heights.len() / 2).copied().unwrap_or(10.);
    let tiny = |b: &[f32; 4]| b[2] - b[0] < unit * 0.25 && b[3] - b[1] < unit * 0.25;
    let mut order: Vec<usize> = (0..bounds.len()).filter(|&i| !tiny(&bounds[i])).collect();
    order.sort_by(|&a, &b| bounds[a][0].total_cmp(&bounds[b][0]));
    let mut groups: Vec<(f32, f32, Vec<usize>)> = Vec::new();
    for i in order {
        let [x0, _, x1, _] = bounds[i];
        match groups.last_mut() {
            Some((gx0, gx1, members))
                if (gx1.min(x1) - gx0.max(x0)) > 0.4 * (x1 - x0).min(*gx1 - *gx0) =>
            {
                *gx0 = gx0.min(x0);
                *gx1 = gx1.max(x1);
                members.push(i);
            }
            _ => groups.push((x0, x1, vec![i])),
        }
    }
    if groups.is_empty() {
        return Vec::new();
    }
    for i in (0..bounds.len()).filter(|&i| tiny(&bounds[i])) {
        let centre = (bounds[i][0] + bounds[i][2]) / 2.;
        let gap = |g: &(f32, f32, Vec<usize>)| (centre.clamp(g.0, g.1) - centre).abs();
        let nearest = (0..groups.len())
            .min_by(|&a, &b| gap(&groups[a]).total_cmp(&gap(&groups[b])))
            .unwrap_or(0);
        groups[nearest].2.push(i);
    }
    groups.into_iter().map(|g| g.2).collect()
}

/// Lengths of consecutive clusters that form words. `letters[i]` lists what
/// cluster `i` may be, best first. A single length means no split was found.
pub fn split(letters: &[Vec<char>]) -> Vec<usize> {
    let n = letters.len();
    if n == 0 {
        return Vec::new();
    }
    let words = dictionary();
    // best[end] = (cost, start of the last piece, whether that piece is a word)
    let mut best = vec![(f32::INFINITY, 0usize, false); n + 1];
    best[0].0 = 0.;
    for end in 1..=n {
        best[end] = (best[end - 1].0 + UNKNOWN, end - 1, false);
        for start in end.saturating_sub(LONGEST_WORD)..end {
            if let Some(cost) = word_cost(&letters[start..end], words) {
                let total = best[start].0 + cost;
                if total < best[end].0 {
                    best[end] = (total, start, true);
                }
            }
        }
    }
    let mut pieces = Vec::new();
    let mut end = n;
    let mut known = 0;
    while end > 0 {
        let (_, start, word) = best[end];
        if word {
            known += end - start;
        }
        pieces.push((end - start, word));
        end = start;
    }
    pieces.reverse();
    // Neighbouring unknown clusters are one unknown word.
    let mut lengths: Vec<usize> = Vec::new();
    let mut unknown_runs: Vec<usize> = Vec::new();
    let mut previous_unknown = false;
    for (length, word) in pieces {
        match lengths.last_mut() {
            Some(last) if !word && previous_unknown => {
                *last += length;
                if let Some(run) = unknown_runs.last_mut() {
                    *run += length;
                }
            }
            _ => {
                lengths.push(length);
                if !word {
                    unknown_runs.push(length);
                }
            }
        }
        previous_unknown = !word;
    }
    // A cut is only trusted when most of it was understood and no single
    // stray letter is left over; a bad cut breaks words, so doubt means no cut.
    if known * 10 < n * 7 || unknown_runs.contains(&1) {
        return vec![n];
    }
    lengths
}

/// Handwriting letters that are easily taken for each other, most likely first.
pub fn confusable(letter: char) -> &'static str {
    match letter {
        'a' => "od",
        'b' => "hl",
        'c' => "eo",
        'd' => "ajq",
        'e' => "co",
        'f' => "t",
        'g' => "qy",
        'h' => "nbl",
        'i' => "lj",
        'j' => "id",
        'k' => "h",
        'l' => "it",
        'm' => "nw",
        'n' => "hmru",
        'o' => "ae",
        'p' => "b",
        'q' => "g",
        'r' => "nv",
        't' => "lf",
        'u' => "vn",
        'v' => "ruw",
        'w' => "vn",
        'y' => "gv",
        _ => "",
    }
}

/// Cost of reading `letters` as one dictionary word, if the dictionary has one
/// that every cluster can be.
fn word_cost(letters: &[Vec<char>], words: &HashMap<&str, usize>) -> Option<f32> {
    let mut best: Option<f32> = None;
    for (word, &rank) in words.iter().filter(|(w, _)| w.len() == letters.len()) {
        let mut penalty = 0.;
        let fits = word.chars().zip(letters).all(|(c, options)| {
            options.iter().position(|&o| o == c).is_some_and(|k| {
                penalty += ALTERNATIVE * k as f32;
                true
            })
        });
        if fits {
            // A lone letter is a word only when nothing else explains it.
            let lone = if letters.len() == 1 { 2.5 } else { 0. };
            let cost = 1. + lone + penalty + 0.5 * (1. + rank as f32).ln() / 7.;
            best = Some(best.map_or(cost, |b| b.min(cost)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letters(text: &str) -> Vec<Vec<char>> {
        text.chars().map(|c| vec![c]).collect()
    }

    #[test]
    fn splits_a_glued_sentence_into_words() {
        assert_eq!(split(&letters("helloworldmynameis")), [5, 5, 2, 4, 2]);
    }

    #[test]
    fn unknown_names_stay_together_next_to_known_words() {
        assert_eq!(split(&letters("helloworldmynameisqu")), [5, 5, 2, 4, 2, 2]);
    }

    #[test]
    fn a_wrong_first_guess_is_fixed_by_an_alternative() {
        let mut text = letters("helloworld");
        text[7] = vec!['a', 'r'];
        assert_eq!(split(&text), [5, 5]);
    }

    #[test]
    fn poorly_read_writing_is_not_cut_inside_words() {
        // "he" is a word but the rest of "hello" was misread: cutting would break it.
        let mut text = letters("helloworldmynameis");
        text[2] = vec!['x'];
        text[3] = vec!['z'];
        text[4] = vec!['q'];
        text[7] = vec!['x'];
        assert_eq!(split(&text), [18]);
        // One stray unreadable letter between known words is not trusted either.
        let mut stray = letters("helloworldmy");
        stray[5] = vec!['x'];
        assert_eq!(split(&stray), [12]);
    }
    #[test]
    fn unreadable_writing_is_not_cut() {
        assert_eq!(split(&letters("xqzvkjwx")), [8]);
    }

    #[test]
    fn strokes_group_into_letters_and_dots_join_the_nearest() {
        // t (stem and bar), i (stem and dot above), o
        let bounds = [
            [10., 0., 13., 30.],
            [4., 10., 20., 13.],
            [26., 10., 28., 30.],
            [26., 2., 28., 4.],
            [34., 12., 46., 30.],
        ];
        let groups = clusters(&bounds);
        assert_eq!(groups.len(), 3);
        assert!(groups[1].contains(&2) && groups[1].contains(&3));
    }
}
