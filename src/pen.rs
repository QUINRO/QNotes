use eframe::egui::{Context, Pos2, Rect, pos2};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub phase: Phase,
    pub position: Pos2,
    pub time_ms: Option<u32>,
    pub pressure: f32,
    pub tilt: [i32; 2],
    pub barrel: bool,
    pub eraser: bool,
}

impl Sample {
    pub fn tool(self, selected: &str) -> &str {
        if self.eraser {
            "eraser"
        } else if self.barrel {
            "lasso"
        } else {
            selected
        }
    }
}

#[derive(Default, Clone)]
pub struct Input(Rc<RefCell<Inner>>);

#[derive(Default)]
struct Inner {
    context: Option<Context>,
    area: Option<Rect>,
    exclusions: Vec<Rect>,
    pointer: Option<u32>,
    ui_pointer: Option<u32>,
    last_contact: Option<Sample>,
    samples: Vec<Sample>,
    paste: bool,
}

impl Inner {
    fn canvas_contains(&self, position: Pos2) -> bool {
        self.area.is_some_and(|area| area.contains(position))
            && !self.exclusions.iter().any(|area| area.contains(position))
    }

    fn release_without_data(&mut self, id: u32) -> bool {
        if self.pointer != Some(id) {
            return false;
        }
        self.pointer = None;
        if let Some(last) = self.last_contact.take() {
            self.samples.push(Sample {
                phase: Phase::Up,
                ..last
            });
        }
        true
    }
}

impl Input {
    pub fn set_context(&self, context: Context) {
        self.0.borrow_mut().context = Some(context);
    }
    pub fn set_area(&self, area: Option<Rect>) {
        self.0.borrow_mut().area = area;
    }
    pub fn set_exclusions(&self, rects: &[Rect]) {
        let mut state = self.0.borrow_mut();
        state.exclusions.clear();
        state.exclusions.extend_from_slice(rects);
    }
    pub fn excludes(&self, position: Pos2) -> bool {
        self.0
            .borrow()
            .exclusions
            .iter()
            .any(|area| area.contains(position))
    }

    pub fn filter_samples(&self, filter: impl FnOnce(Vec<Sample>) -> Vec<Sample>) {
        let mut state = self.0.borrow_mut();
        state.samples = filter(std::mem::take(&mut state.samples));
    }
    pub fn take_paste(&self) -> bool {
        std::mem::take(&mut self.0.borrow_mut().paste)
    }
    pub fn first_contact(&self) -> Option<Pos2> {
        self.0
            .borrow()
            .samples
            .iter()
            .find(|sample| sample.phase == Phase::Down)
            .map(|sample| sample.position)
    }

    pub fn drain(&self) -> Vec<Sample> {
        std::mem::take(&mut self.0.borrow_mut().samples)
    }

    pub fn has_samples(&self) -> bool {
        !self.0.borrow().samples.is_empty()
    }

    #[cfg(test)]
    pub fn push_test_samples(&self, samples: impl IntoIterator<Item = Sample>) {
        self.0.borrow_mut().samples.extend(samples);
    }

    #[cfg(windows)]
    pub fn hook(&self, builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>) {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let input = self.clone();
        builder.with_msg_hook(move |message| {
            // SAFETY: winit passes a live Win32 MSG for the duration of this callback.
            let Some(message) = (unsafe {
                message
                    .cast::<windows_sys::Win32::UI::WindowsAndMessaging::MSG>()
                    .as_ref()
            }) else {
                return false;
            };
            input.message(message)
        });
    }

    #[cfg(windows)]
    fn message(&self, message: &windows_sys::Win32::UI::WindowsAndMessaging::MSG) -> bool {
        use windows_sys::Win32::{
            Graphics::Gdi::ScreenToClient,
            UI::{Input::Pointer::*, WindowsAndMessaging::*},
        };
        if message.message == WM_KEYDOWN
            && message.wParam == 0x56
            && message.lParam & (1 << 30) == 0
        {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                GetKeyState, VK_CONTROL, VK_MENU,
            };
            // SAFETY: this callback runs on the GUI thread while processing its keyboard message.
            if unsafe { GetKeyState(VK_CONTROL as i32) < 0 && GetKeyState(VK_MENU as i32) >= 0 } {
                let mut state = self.0.borrow_mut();
                state.paste = true;
                if let Some(ctx) = state.context.as_ref() {
                    ctx.request_repaint();
                }
            }
        }
        let phase = match message.message {
            WM_POINTERDOWN => Phase::Down,
            WM_POINTERUPDATE => Phase::Move,
            WM_POINTERUP => Phase::Up,
            WM_POINTERCAPTURECHANGED => Phase::Cancel,
            _ => return false,
        };
        let id = (message.wParam & 0xffff) as u32;
        let mut state = self.0.borrow_mut();
        let Some(context) = state.context.clone() else {
            return false;
        };
        if state.ui_pointer == Some(id) && phase != Phase::Down {
            if matches!(phase, Phase::Up | Phase::Cancel) {
                state.ui_pointer = None;
            }
            return false;
        }
        if phase == Phase::Cancel {
            if state.pointer != Some(id) {
                return false;
            }
            state.pointer = None;
            state.last_contact = None;
            state.samples.push(Sample {
                phase,
                position: Pos2::ZERO,
                time_ms: None,
                pressure: 0.,
                tilt: [0; 2],
                barrel: false,
                eraser: false,
            });
            drop(state);
            context.request_repaint();
            return true;
        }
        let mut history = [POINTER_PEN_INFO::default(); 128];
        let mut count = history.len() as u32;
        // SAFETY: the array has space for count entries, and the callback runs before dispatching this message.
        let result = unsafe { GetPointerPenInfoHistory(id, &mut count, history.as_mut_ptr()) };
        if result == 0 || count == 0 {
            // SAFETY: the pointer ID is from this message and the fallback slot is writable.
            if unsafe { GetPointerPenInfo(id, &mut history[0]) } == 0 {
                if state.pointer == Some(id) {
                    if phase == Phase::Up {
                        state.release_without_data(id);
                        drop(state);
                        context.request_repaint();
                    }
                    return true;
                }
                let mut kind = 0;
                // SAFETY: kind is a writable pointer type, and point belongs to this message.
                if unsafe { GetPointerType(id, &mut kind) } == 0 || kind != PT_PEN {
                    return false;
                }
                let mut position = windows_sys::Win32::Foundation::POINT {
                    x: (message.lParam as u16 as i16) as i32,
                    y: ((message.lParam >> 16) as u16 as i16) as i32,
                };
                // SAFETY: the message carries its target window and position is writable.
                let converted = unsafe { ScreenToClient(message.hwnd, &mut position) } != 0;
                let scale = context.pixels_per_point();
                let position = pos2(position.x as f32 / scale, position.y as f32 / scale);
                if phase != Phase::Down {
                    return converted && state.canvas_contains(position);
                }
                if !converted || !state.canvas_contains(position) || state.pointer.is_some() {
                    state.ui_pointer = Some(id);
                    return false;
                }
                let sample = Sample {
                    phase,
                    position,
                    time_ms: Some(message.time),
                    pressure: 0.5,
                    tilt: [0; 2],
                    barrel: false,
                    eraser: false,
                };
                state.pointer = Some(id);
                state.last_contact = Some(sample);
                state.samples.push(sample);
                drop(state);
                context.request_repaint();
                return true;
            }
            count = 1;
        }
        let count = (count as usize).min(history.len());
        let mut newest = history[0].pointerInfo.ptPixelLocation;
        // SAFETY: the window belongs to the current message and newest is writable.
        if unsafe { ScreenToClient(message.hwnd, &mut newest) } == 0 {
            if phase == Phase::Up && state.release_without_data(id) {
                drop(state);
                context.request_repaint();
                return true;
            }
            return false;
        }
        let scale = context.pixels_per_point();
        let position = pos2(newest.x as f32 / scale, newest.y as f32 / scale);
        if phase == Phase::Down {
            if state.pointer.is_some()
                || !state.canvas_contains(position)
                || history[0].pointerInfo.pointerFlags & POINTER_FLAG_INCONTACT == 0
            {
                state.ui_pointer = Some(id);
                return false;
            }
            state.ui_pointer = None;
            state.pointer = Some(id);
        } else if state.pointer != Some(id) {
            return state.canvas_contains(position);
        }
        let entries = if phase == Phase::Move {
            &history[..count]
        } else {
            &history[..1]
        };
        for info in entries.iter().rev() {
            if phase == Phase::Move && info.pointerInfo.pointerFlags & POINTER_FLAG_INCONTACT == 0 {
                continue;
            }
            let position = if phase == Phase::Move {
                let mut point = info.pointerInfo.ptPixelLocation;
                // SAFETY: same live window and a writable POINT for each historical sample.
                if unsafe { ScreenToClient(message.hwnd, &mut point) } == 0 {
                    continue;
                }
                pos2(point.x as f32 / scale, point.y as f32 / scale)
            } else {
                position
            };
            let sample = Sample {
                phase,
                position,
                time_ms: Some(info.pointerInfo.dwTime),
                pressure: if info.penMask & PEN_MASK_PRESSURE != 0 {
                    (info.pressure as f32 / 1024.).clamp(0., 1.)
                } else {
                    0.5
                },
                tilt: [
                    if info.penMask & PEN_MASK_TILT_X != 0 {
                        info.tiltX
                    } else {
                        0
                    },
                    if info.penMask & PEN_MASK_TILT_Y != 0 {
                        info.tiltY
                    } else {
                        0
                    },
                ],
                barrel: info.penFlags & PEN_FLAG_BARREL != 0,
                eraser: info.penFlags & (PEN_FLAG_INVERTED | PEN_FLAG_ERASER) != 0,
            };
            state.samples.push(sample);
            if phase != Phase::Up {
                state.last_contact = Some(sample);
            }
        }
        if phase == Phase::Up {
            state.pointer = None;
            state.last_contact = None;
        }
        drop(state);
        context.request_repaint();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_pointer_read_paths_share_the_overlay_exclusion_boundary() {
        let area = Rect::from_min_max(pos2(0., 0.), pos2(300., 300.));
        let strip = Rect::from_min_max(pos2(0., 0.), pos2(50., 300.));
        let state = Inner {
            area: Some(area),
            exclusions: vec![strip],
            ..Default::default()
        };
        assert!(!state.canvas_contains(pos2(25., 80.)));
        assert!(state.canvas_contains(pos2(55., 80.)));
        assert!(!state.canvas_contains(pos2(320., 80.)));
    }

    #[test]
    fn native_pen_release_without_data_uses_last_sample_after_queue_drains() {
        let last = Sample {
            phase: Phase::Move,
            position: pos2(85., 110.),
            time_ms: None,
            pressure: 0.7,
            tilt: [3, 4],
            barrel: false,
            eraser: false,
        };
        let mut state = Inner {
            pointer: Some(7),
            last_contact: Some(last),
            ..Default::default()
        };
        assert!(!state.release_without_data(8));
        assert!(state.samples.is_empty());
        assert!(state.release_without_data(7));
        assert_eq!(state.pointer, None);
        assert_eq!(state.samples.len(), 1);
        let released = state.samples[0];
        assert_eq!(released.phase, Phase::Up);
        assert_eq!(released.position, last.position);
        assert_eq!(released.pressure, last.pressure);
        assert!(!state.release_without_data(7));
    }
}
