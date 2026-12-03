use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};

pub const MIN_ZOOM: f32 = 0.2;
pub const MAX_ZOOM: f32 = 8.;
const PAGE_GAP: f32 = 24.;

pub struct PageStack {
    pages: Vec<Rect>,
    limits: Vec<f32>,
    center: f32,
    pub size: Vec2,
}

impl PageStack {
    pub fn new(sizes: &[[f32; 2]], zoom: f32, width: f32, reading: Rect, top: f32) -> Self {
        let limits = sizes
            .iter()
            .map(|size| {
                let paper = size[0] * zoom;
                let safe = reading.width();
                (paper - safe).max(0.) / 2. + (paper / 2.).min(safe - paper.min(safe).min(48.))
            })
            .collect::<Vec<_>>();
        let center = limits.iter().copied().fold(0., f32::max);
        let mut y = top;
        let pages = sizes
            .iter()
            .map(|&[w, h]| {
                let page = vec2(w, h) * zoom;
                let rect =
                    Rect::from_min_size(pos2(reading.center().x + center - page.x / 2., y), page);
                y += page.y + PAGE_GAP;
                rect
            })
            .collect();
        Self {
            pages,
            limits,
            center,
            size: vec2(width + 2. * center, y),
        }
    }

    pub fn center(&self) -> f32 {
        self.center
    }

    pub fn clamp_x(&self, page: usize, offset: f32) -> f32 {
        let limit = self.limits[page];
        offset.clamp(self.center - limit, self.center + limit)
    }

    pub fn rect(&self, page: usize, offset: Vec2) -> Rect {
        self.pages[page].translate(-vec2(self.clamp_x(page, offset.x), offset.y))
    }

    pub fn top(&self, page: usize) -> f32 {
        self.pages[page].top()
    }

    pub fn nearest(&self, offset: Vec2, y: f32) -> usize {
        self.pages
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let distance = |r: &Rect| {
                    (r.top() - y - offset.y)
                        .max(y + offset.y - r.bottom())
                        .max(0.)
                };
                distance(a).total_cmp(&distance(b))
            })
            .map_or(0, |(index, _)| index)
    }

    pub fn anchor(&self, page: usize, document_point: Vec2, screen: Pos2, zoom: f32) -> Vec2 {
        let offset = self.pages[page].min + document_point * zoom - screen;
        vec2(self.clamp_x(page, offset.x), offset.y.max(0.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_and_narrow_pages_use_their_own_pan_limits() {
        let reading = Rect::from_min_max(pos2(70., 0.), pos2(600., 500.));
        for zoom in [1.72, 2.5, MAX_ZOOM] {
            let stack = PageStack::new(&[[800., 1000.], [100., 600.]], zoom, 600., reading, 0.);
            for page in 0..2 {
                let at_left = stack.rect(page, Vec2::ZERO);
                let at_right = stack.rect(page, vec2(f32::MAX, 0.));
                assert!(at_left.left() >= reading.left() - 0.01);
                assert!(at_right.right() <= reading.right() + 0.01);
                assert!(at_left.intersect(reading).width() >= 47.99);
                assert!(at_right.intersect(reading).width() >= 47.99);
            }
        }
    }

    #[test]
    fn zoom_keeps_the_same_point_on_a_later_mixed_size_page() {
        let sizes = [[400., 800.], [800., 1000.]];
        let reading = Rect::from_min_size(Pos2::ZERO, vec2(600., 500.));
        let old = PageStack::new(&sizes, 1., 600., reading, 68.);
        let new = PageStack::new(&sizes, MAX_ZOOM, 600., reading, 68.);
        let old_offset = vec2(old.center(), 900.);
        let before = pos2(247., 211.);
        let after = before + vec2(14., 22.);
        let page = old.nearest(old_offset, before.y);
        assert_eq!(page, 1);
        let document_point = before - old.rect(page, old_offset).min;
        let new_offset = new.anchor(page, document_point, after, MAX_ZOOM);
        assert!(
            (new.rect(page, new_offset).min + document_point * MAX_ZOOM).distance(after) < 0.01
        );
    }
}
