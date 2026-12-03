use std::collections::VecDeque;

const IDLE: f64 = 0.5;
const FADE: f64 = 1.;
const MAX_STROKES: usize = 128;
pub const MAX_PATH_POINTS: usize = 8192;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Dot,
    Trail,
}

impl Mode {
    pub fn from_setting(setting: Option<&str>) -> Self {
        if setting == Some("trail") {
            Self::Trail
        } else {
            Self::Dot
        }
    }
}

#[derive(Default)]
pub struct LaserSession {
    page: String,
    mode: Mode,
    paths: VecDeque<LaserPath>,
    released: Option<f64>,
}

struct LaserPath {
    points: Vec<[f32; 3]>,
    fade_at: Option<f64>,
}

impl LaserPath {
    fn opacity(&self, now: f64) -> f32 {
        self.fade_at
            .map_or(1., |start| (1. - (now - start) / FADE).clamp(0., 1.) as f32)
    }
}

impl LaserSession {
    pub fn begin(&mut self, page: &str, mode: Mode, now: f64) {
        self.retain(page, mode, now);
        self.page.clear();
        self.page.push_str(page);
        self.mode = mode;
        self.released = None;
        // A returning pen brings every visible trail back to full glow.
        for path in &mut self.paths {
            path.fade_at = None;
        }
    }

    pub fn end(&mut self, mut path: Vec<[f32; 3]>, now: f64) {
        if self.page.is_empty() || self.released.is_some() {
            return;
        }
        if let Some(last) = path.last().copied() {
            if self.mode == Mode::Dot {
                path.clear();
                path.push(last);
            }
            if self.paths.len() == MAX_STROKES {
                self.paths.pop_front();
            }
            self.paths.push_back(LaserPath {
                points: path,
                fade_at: None,
            });
        }
        for path in &mut self.paths {
            if path.fade_at.is_none() {
                path.fade_at = Some(now + IDLE);
            }
        }
        self.released = Some(now);
    }

    pub fn retain(&mut self, page: &str, mode: Mode, now: f64) {
        if self.page != page || self.mode != mode {
            self.clear();
        } else {
            self.paths.retain(|path| path.opacity(now) > 0.);
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn paths(&self, now: f64) -> impl Iterator<Item = (&[[f32; 3]], f32)> {
        self.paths
            .iter()
            .map(move |path| (path.points.as_slice(), path.opacity(now)))
    }

    pub fn repaint_delay(&self, now: f64) -> Option<std::time::Duration> {
        self.paths
            .iter()
            .filter_map(|path| {
                let until_start = path.fade_at? - now;
                let until_end = until_start + FADE;
                (until_end > 0.).then(|| {
                    std::time::Duration::from_secs_f64(if until_start > 0. {
                        until_start
                    } else {
                        until_end.min(1. / 60.)
                    })
                })
            })
            .min()
    }
}

#[cfg(test)]
#[path = "laser_tests.rs"]
mod tests;
