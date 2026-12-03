use crate::{model::Result, pdf::Apartment};
use std::io::{Error, ErrorKind};
use windows::{
    Foundation::Point,
    UI::Input::Inking::{
        InkRecognitionTarget, InkRecognizerContainer, InkStrokeBuilder, InkStrokeContainer,
    },
};
use windows_collections::IIterable;

fn recognizer_for(language: &str) -> Result<InkRecognizerContainer> {
    let recognizer = InkRecognizerContainer::new()?;
    let installed = recognizer.GetRecognizers()?;
    let wanted = language.to_lowercase();
    let mut names = Vec::new();
    let mut selected = None;
    for index in 0..installed.Size()? {
        let engine = installed.GetAt(index)?;
        let name = engine.Name()?.to_string_lossy();
        if name.to_lowercase().contains(&wanted) || (wanted == "arabic" && name.contains("العربية"))
        {
            selected = Some(engine);
        }
        names.push(name);
    }
    let Some(engine) = selected else {
        return Err(Error::new(
            ErrorKind::NotFound,
            format!(
                "{language} handwriting recognizer is unavailable. Installed recognizers: {}",
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            ),
        )
        .into());
    };
    recognizer.SetDefaultRecognizer(&engine)?;
    Ok(recognizer)
}

/// Which strokes belong to each recognized word, as indices into `strokes`.
/// Lets the layout tool separate words that were written touching each other.
pub fn word_groups(strokes: &[Vec<[f32; 3]>], language: &str) -> Result<Vec<Vec<usize>>> {
    let _apartment = Apartment::start()?;
    let recognizer = recognizer_for(language)?;
    let container = InkStrokeContainer::new()?;
    let builder = InkStrokeBuilder::new()?;
    let mut ids = std::collections::HashMap::new();
    for (index, stroke) in strokes.iter().enumerate() {
        let Some(first) = stroke.first() else {
            continue;
        };
        // Dots are single points; give them a second point so they still count.
        let mut points: Vec<Point> = stroke
            .iter()
            .map(|&[x, y, _]| Point { X: x, Y: y })
            .collect();
        if points.len() < 2 {
            points.push(Point {
                X: first[0] + 0.5,
                Y: first[1] + 0.5,
            });
        }
        let points: IIterable<Point> = points.into();
        let ink = builder.CreateStroke(&points)?;
        container.AddStroke(&ink)?;
        ids.insert(ink.Id()?, index);
    }
    let results = recognizer
        .RecognizeAsync(&container, InkRecognitionTarget::All)?
        .join()?;
    let mut groups = Vec::new();
    for i in 0..results.Size()? {
        let members = results.GetAt(i)?.GetStrokes()?;
        let mut group = Vec::new();
        for j in 0..members.Size()? {
            if let Some(&index) = ids.get(&members.GetAt(j)?.Id()?) {
                group.push(index);
            }
        }
        if !group.is_empty() {
            groups.push(group);
        }
    }
    if language.eq_ignore_ascii_case("english") {
        groups = groups
            .into_iter()
            .flat_map(|group| split_glued(&recognizer, strokes, group))
            .collect();
    }
    Ok(groups)
}

pub fn recognize(strokes: Vec<Vec<[f32; 3]>>, language: &str) -> Result<String> {
    let _apartment = Apartment::start()?;
    let recognizer = recognizer_for(language)?;
    let container = InkStrokeContainer::new()?;
    let builder = InkStrokeBuilder::new()?;
    for stroke in strokes {
        let mut points: Vec<Point> = stroke
            .iter()
            .map(|&[x, y, _]| Point { X: x, Y: y })
            .collect();
        // A dot or an Arabic diacritic is one point; give it a second so it still counts.
        match points.as_slice() {
            [] => continue,
            [only] => points.push(Point {
                X: only.X + 0.5,
                Y: only.Y + 0.5,
            }),
            _ => {}
        }
        let points: IIterable<Point> = points.into();
        container.AddStroke(&builder.CreateStroke(&points)?)?;
    }
    let results = recognizer
        .RecognizeAsync(&container, InkRecognitionTarget::All)?
        .join()?;
    let mut words = Vec::new();
    for i in 0..results.Size()? {
        let candidates = results.GetAt(i)?.GetTextCandidates()?;
        if candidates.Size()? > 0 {
            words.push(candidates.GetAt(0)?.to_string_lossy());
        }
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "No handwriting recognized in the selected strokes",
        )
        .into());
    }
    Ok(text)
}

/// What each letter-sized cluster of `strokes` may be, best guess first.
fn letter_guesses(
    recognizer: &InkRecognizerContainer,
    strokes: &[Vec<[f32; 3]>],
    cluster: &[usize],
) -> Result<Vec<char>> {
    let container = InkStrokeContainer::new()?;
    let builder = InkStrokeBuilder::new()?;
    for &index in cluster {
        let mut points: Vec<Point> = strokes[index]
            .iter()
            .map(|&[x, y, _]| Point { X: x, Y: y })
            .collect();
        if points.len() < 2 {
            let Some(first) = points.first().copied() else {
                continue;
            };
            points.push(Point {
                X: first.X + 0.5,
                Y: first.Y + 0.5,
            });
        }
        let points: IIterable<Point> = points.into();
        container.AddStroke(&builder.CreateStroke(&points)?)?;
    }
    let results = recognizer
        .RecognizeAsync(&container, InkRecognitionTarget::All)?
        .join()?;
    let mut guesses = Vec::new();
    if results.Size()? > 0 {
        let candidates = results.GetAt(0)?.GetTextCandidates()?;
        for k in 0..candidates.Size()? {
            let text = candidates.GetAt(k)?.to_string_lossy();
            if let Some(letter) = text.chars().next().map(|c| c.to_ascii_lowercase())
                && letter.is_ascii_alphabetic()
                && !guesses.contains(&letter)
            {
                guesses.push(letter);
            }
        }
    }
    // Letters that look alike come after the recognizer's own answers.
    for guess in guesses.clone() {
        for similar in crate::word_split::confusable(guess).chars() {
            if !guesses.contains(&similar) {
                guesses.push(similar);
            }
        }
    }
    Ok(guesses)
}

/// Cuts one recognized group that holds several words written without gaps.
/// A group can span several text lines, so each line is cut on its own.
fn split_glued(
    recognizer: &InkRecognizerContainer,
    strokes: &[Vec<[f32; 3]>],
    group: Vec<usize>,
) -> Vec<Vec<usize>> {
    let centres: Vec<eframe::egui::Pos2> = group
        .iter()
        .map(|&i| {
            let (mut low, mut high) = ([f32::MAX; 2], [f32::MIN; 2]);
            for p in &strokes[i] {
                low = [low[0].min(p[0]), low[1].min(p[1])];
                high = [high[0].max(p[0]), high[1].max(p[1])];
            }
            eframe::egui::pos2((low[0] + high[0]) / 2., (low[1] + high[1]) / 2.)
        })
        .collect();
    let mut heights: Vec<f32> = group
        .iter()
        .map(|&i| {
            let ys = strokes[i].iter().map(|p| p[1]);
            ys.clone().fold(f32::MIN, f32::max) - ys.fold(f32::MAX, f32::min)
        })
        .filter(|h| *h >= 3.)
        .collect();
    heights.sort_by(f32::total_cmp);
    let height = heights.get(heights.len() / 2).copied().unwrap_or(10.);
    let rows = crate::handwriting_layout::line_groups(&centres, height);
    if rows.len() < 2 {
        return split_row(recognizer, strokes, group);
    }
    rows.into_iter()
        .flat_map(|row| {
            split_row(
                recognizer,
                strokes,
                row.into_iter().map(|k| group[k]).collect(),
            )
        })
        .collect()
}

fn split_row(
    recognizer: &InkRecognizerContainer,
    strokes: &[Vec<[f32; 3]>],
    group: Vec<usize>,
) -> Vec<Vec<usize>> {
    let bounds: Vec<[f32; 4]> = group
        .iter()
        .map(|&i| {
            strokes[i]
                .iter()
                .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
                    [
                        b[0].min(p[0]),
                        b[1].min(p[1]),
                        b[2].max(p[0]),
                        b[3].max(p[1]),
                    ]
                })
        })
        .collect();
    let clusters = crate::word_split::clusters(&bounds);
    if clusters.len() < 4 {
        return vec![group];
    }
    let clusters: Vec<Vec<usize>> = clusters
        .into_iter()
        .map(|c| c.into_iter().map(|k| group[k]).collect())
        .collect();
    let Ok(letters) = clusters
        .iter()
        .map(|cluster| letter_guesses(recognizer, strokes, cluster))
        .collect::<Result<Vec<_>>>()
    else {
        return vec![group];
    };
    let lengths = crate::word_split::split(&letters);
    if lengths.len() < 2 {
        return vec![group];
    }
    let mut next = clusters.into_iter();
    lengths
        .into_iter()
        .map(|length| next.by_ref().take(length).flatten().collect())
        .collect()
}
