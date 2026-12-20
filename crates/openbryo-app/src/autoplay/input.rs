//! The controller boundary of the real frame loop. Live input always passes through
//! SDL. Scripted frames use the same polled state and button edges as a physical pad.
use std::collections::VecDeque;

use openbryo_gfx::sdl::*;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct InputFrame {
    pub lx: f32,
    pub ly: f32,
    pub rx: f32,
    pub ry: f32,
    pub lt: f32,
    pub rt: f32,
    /// SDL controller button numbers, one bit per held button.
    pub buttons: u32,
}

impl InputFrame {
    pub fn press(button: i32) -> Self {
        Self {
            buttons: 1 << button,
            ..Self::default()
        }
    }

    pub fn held(self, button: i32) -> bool {
        self.buttons & (1 << button) != 0
    }

    fn axis(self, axis: i32) -> f32 {
        let x = match axis {
            CONTROLLER_AXIS_LEFTX => self.lx,
            CONTROLLER_AXIS_LEFTY => self.ly,
            CONTROLLER_AXIS_RIGHTX => self.rx,
            CONTROLLER_AXIS_RIGHTY => self.ry,
            CONTROLLER_AXIS_TRIGGERLEFT => self.lt.max(0.0),
            CONTROLLER_AXIS_TRIGGERRIGHT => self.rt.max(0.0),
            _ => 0.0,
        };
        if x.abs() < 0.15 {
            0.0
        } else {
            x.clamp(-1.0, 1.0)
        }
    }
}

#[derive(Default)]
pub struct InputHub {
    frame: Option<InputFrame>,
    events: VecDeque<SdlEvent>,
    keys: Vec<usize>,
    capturing: bool,
    pub sim_time: Option<f64>,
}

impl InputHub {
    pub(super) fn set_human(
        &mut self,
        frame: InputFrame,
        live: super::live::Live,
        capturing: bool,
    ) {
        self.frame = Some(frame);
        self.events = live.events.into();
        self.keys = live.keys;
        self.capturing = capturing;
    }
    pub fn set_frame(&mut self, frame: InputFrame) {
        self.keys.clear();
        self.capturing = false;
        let old = self.frame.replace(frame).unwrap_or_default();
        self.events.clear();
        let mut changed = old.buttons ^ frame.buttons;
        while changed != 0 {
            let button = changed.trailing_zeros() as u8;
            self.events.push_back(if frame.held(button as i32) {
                SdlEvent::ControllerButtonDown { button }
            } else {
                SdlEvent::ControllerButtonUp { button }
            });
            changed &= changed - 1;
        }
    }

    pub fn now_seconds(&self, window: &SdlWindow) -> f64 {
        self.sim_time.unwrap_or_else(|| window.now_seconds())
    }

    pub fn poll_event(&mut self, window: &SdlWindow) -> Option<SdlEvent> {
        if self.frame.is_none() {
            return window.poll_event();
        }
        if let Some(event) = self.events.pop_front() {
            return Some(event);
        }
        if self.capturing {
            return None;
        }
        // Pump OS events even with a hidden window, but never mix local key or
        // mouse input into a recorded controller run.
        while let Some(event) = window.poll_event() {
            if event == SdlEvent::Quit {
                return Some(event);
            }
        }
        None
    }

    pub fn key_down(&self, window: &SdlWindow, scancode: usize) -> bool {
        if self.frame.is_none() {
            window.key_down(scancode)
        } else {
            self.keys.contains(&scancode)
        }
    }

    pub fn controller_button(&self, window: &SdlWindow, button: i32) -> bool {
        self.frame
            .map_or_else(|| window.controller_button(button), |f| f.held(button))
    }

    pub fn controller_axis(&self, window: &SdlWindow, axis: i32) -> f32 {
        self.frame
            .map_or_else(|| window.controller_axis(axis), |f| f.axis(axis))
    }

    pub fn controller_trigger(&self, window: &SdlWindow, axis: i32) -> f32 {
        self.frame
            .map_or_else(|| window.controller_trigger(axis), |f| f.axis(axis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_pad_emits_down_up_once_per_edge() {
        let mut hub = InputHub::default();
        let a = InputFrame::press(CONTROLLER_BUTTON_A);
        hub.set_frame(a);
        assert_eq!(
            hub.events.pop_front(),
            Some(SdlEvent::ControllerButtonDown { button: 0 })
        );
        hub.set_frame(a);
        assert!(hub.events.is_empty());
        hub.set_frame(InputFrame::default());
        assert_eq!(
            hub.events.pop_front(),
            Some(SdlEvent::ControllerButtonUp { button: 0 })
        );
    }

    #[test]
    fn stick_and_trigger_match_sdl_dead_zone() {
        let f = InputFrame {
            lx: 0.149,
            ly: -0.15,
            rx: 1.3,
            rt: -0.4,
            lt: 0.15,
            ..InputFrame::default()
        };
        assert_eq!(f.axis(CONTROLLER_AXIS_LEFTX), 0.0);
        assert_eq!(f.axis(CONTROLLER_AXIS_LEFTY), -0.15);
        assert_eq!(f.axis(CONTROLLER_AXIS_RIGHTX), 1.0);
        assert_eq!(f.axis(CONTROLLER_AXIS_TRIGGERRIGHT), 0.0);
        assert_eq!(f.axis(CONTROLLER_AXIS_TRIGGERLEFT), 0.15);
    }
}
