//! Optional human input capture. The chapter driver never receives keyboard
//! state and a chapter recording cannot contain this extension to a pad row.
use super::input::InputFrame;
use openbryo_gfx::sdl::*;

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Live {
    pub keys: Vec<usize>,
    pub events: Vec<SdlEvent>,
}

impl Live {
    pub fn capture(w: &SdlWindow) -> (InputFrame, Self) {
        let mut events = Vec::new();
        while let Some(e) = w.poll_event() {
            if !matches!(e, SdlEvent::Other) {
                events.push(e);
            }
        }
        let keys = w
            .keyboard_state()
            .iter()
            .enumerate()
            .filter_map(|(i, k)| (*k != 0).then_some(i))
            .collect();
        let buttons = (0..=CONTROLLER_BUTTON_DPAD_RIGHT)
            .filter(|&i| w.controller_button(i))
            .fold(0, |bits, i| bits | 1 << i);
        let pad = InputFrame {
            lx: w.controller_axis(CONTROLLER_AXIS_LEFTX),
            ly: w.controller_axis(CONTROLLER_AXIS_LEFTY),
            rx: w.controller_axis(CONTROLLER_AXIS_RIGHTX),
            ry: w.controller_axis(CONTROLLER_AXIS_RIGHTY),
            lt: w.controller_trigger(CONTROLLER_AXIS_TRIGGERLEFT),
            rt: w.controller_trigger(CONTROLLER_AXIS_TRIGGERRIGHT),
            buttons,
        };
        (pad, Self { keys, events })
    }

    /// Compact integer extension: key count, scancodes, then tagged fixed-size
    /// event tuples. Preserve event order even if a button is tapped entirely
    /// within one polling interval.
    pub fn encode(&self) -> String {
        use SdlEvent::*;
        let mut words = vec![self.keys.len() as i64];
        words.extend(self.keys.iter().map(|&i| i as i64));
        for &e in &self.events {
            match e {
                Quit => words.push(0),
                WindowResized(x, y) => words.extend([1, x as i64, y as i64]),
                KeyDown { scancode, repeat } => words.extend([2, scancode as i64, repeat as i64]),
                KeyUp { scancode } => words.extend([3, scancode as i64]),
                MouseMotion {
                    x,
                    y,
                    xrel,
                    yrel,
                    state,
                } => words.extend([
                    4,
                    x as i64,
                    y as i64,
                    xrel as i64,
                    yrel as i64,
                    state as i64,
                ]),
                MouseButtonDown { button, x, y } => {
                    words.extend([5, button as i64, x as i64, y as i64])
                }
                MouseButtonUp { button, x, y } => {
                    words.extend([6, button as i64, x as i64, y as i64])
                }
                MouseWheel { x, y } => words.extend([7, x as i64, y as i64]),
                ControllerButtonDown { button } => words.extend([8, button as i64]),
                ControllerButtonUp { button } => words.extend([9, button as i64]),
                ControllerAdded { index } => words.extend([10, index as i64]),
                ControllerRemoved { instance_id } => words.extend([11, instance_id as i64]),
                Other => {}
            }
        }
        words
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }
    pub fn decode(values: &[&str]) -> Option<Self> {
        use SdlEvent::*;
        let mut items = values.iter().copied();
        macro_rules! word {
            () => {
                items.next()?.parse().ok()?
            };
        }
        let n: usize = word!();
        if n > 512 || n >= values.len() {
            return None;
        }
        let mut keys = Vec::new();
        for _ in 0..n {
            let k: usize = word!();
            if k >= 512 {
                return None;
            }
            keys.push(k);
        }
        let mut events = Vec::new();
        while let Some(tag) = items.next() {
            events.push(match tag {
                "0" => Quit,
                "1" => WindowResized(word!(), word!()),
                "2" => KeyDown {
                    scancode: word!(),
                    repeat: items.next()? == "1",
                },
                "3" => KeyUp { scancode: word!() },
                "4" => MouseMotion {
                    x: word!(),
                    y: word!(),
                    xrel: word!(),
                    yrel: word!(),
                    state: word!(),
                },
                "5" => MouseButtonDown {
                    button: word!(),
                    x: word!(),
                    y: word!(),
                },
                "6" => MouseButtonUp {
                    button: word!(),
                    x: word!(),
                    y: word!(),
                },
                "7" => MouseWheel {
                    x: word!(),
                    y: word!(),
                },
                "8" => ControllerButtonDown { button: word!() },
                "9" => ControllerButtonUp { button: word!() },
                "10" => ControllerAdded { index: word!() },
                "11" => ControllerRemoved {
                    instance_id: word!(),
                },
                _ => return None,
            });
        }
        Some(Self { keys, events })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn held_keys_and_ordered_mouse_and_pad_edges_round_trip() {
        let sample = Live {
            keys: vec![4, 5, 200],
            events: vec![
                SdlEvent::KeyDown {
                    scancode: 4,
                    repeat: true,
                },
                SdlEvent::MouseMotion {
                    x: 40,
                    y: 20,
                    xrel: -5,
                    yrel: 3,
                    state: 1,
                },
                SdlEvent::ControllerButtonDown { button: 1 },
                SdlEvent::ControllerButtonUp { button: 1 },
            ],
        };
        assert_eq!(
            Live::decode(&sample.encode().split(',').collect::<Vec<_>>()),
            Some(sample)
        );
        assert_eq!(Live::decode(&["0", "4", "3"]), None);
    }
}
