const ADD_DISTANCE: f32 = 72.;

#[derive(Default)]
pub struct PagePull {
    distance: f32,
}

impl PagePull {
    pub fn drag(&mut self, toward_end: f32, remaining_scroll: f32) {
        if toward_end < 0. {
            self.cancel();
            return;
        }
        let overscroll = (toward_end - remaining_scroll.max(0.)).max(0.);
        self.distance = (self.distance + overscroll).clamp(0., ADD_DISTANCE * 2.);
    }

    pub fn visible(&self) -> bool {
        self.distance > 8.
    }

    pub fn ready(&self) -> bool {
        self.distance >= ADD_DISTANCE
    }

    pub fn release(&mut self) -> bool {
        let ready = self.ready();
        self.cancel();
        ready
    }

    pub fn cancel(&mut self) {
        self.distance = 0.;
    }
}

#[cfg(test)]
mod tests {
    use super::PagePull;

    #[test]
    fn only_extra_drag_after_the_last_page_counts() {
        let mut pull = PagePull::default();
        pull.drag(100., 80.);
        assert!(!pull.ready());
        pull.drag(64., 0.);
        assert!(pull.ready());
        assert!(pull.release());
        assert!(!pull.release());
    }

    #[test]
    fn reversing_or_canceling_does_not_add_a_page() {
        let mut pull = PagePull::default();
        pull.drag(90., 0.);
        pull.drag(-50., 0.);
        assert!(!pull.release());
        pull.drag(110., 0.);
        pull.cancel();
        assert!(!pull.release());
    }

    #[test]
    fn partial_reversal_disarms_an_armed_pull() {
        let mut pull = PagePull::default();
        pull.drag(130., 0.);
        assert!(pull.ready());
        pull.drag(-35., 0.);
        assert!(!pull.release());
    }
}
