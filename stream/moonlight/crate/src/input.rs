//! Reads the input messages inside the control stream.

use crate::keymap::vk_to_evdev;
use crate::types::{GamepadKind, GamepadState, InputEvent, MouseButton};

const MAX_GAMEPADS: u16 = 16;

/// Takes numbers from the front of a message. None when it is too short.
struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*head)
    }
    fn byte(&mut self) -> Option<u8> {
        self.take::<1>().map(|[byte]| byte)
    }
    fn u16_le(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }
    fn i16_le(&mut self) -> Option<i16> {
        self.take().map(i16::from_le_bytes)
    }
    fn i16_be(&mut self) -> Option<i16> {
        self.take().map(i16::from_be_bytes)
    }
}

/// Remembers which gamepads there are, to notice when one is unplugged.
#[derive(Default)]
pub struct InputReader {
    gamepads: u16,
}

impl InputReader {
    /// The events in one message. Unknown or damaged messages give none.
    pub fn read(&mut self, message: &[u8]) -> Vec<InputEvent> {
        self.parse(message).unwrap_or_default()
    }

    fn parse(&mut self, message: &[u8]) -> Option<Vec<InputEvent>> {
        let mut head = Bytes(message);
        let length = u32::from_be_bytes(head.take()?) as usize;
        let mut data = Bytes(head.0.get(..length)?);
        let kind = u32::from_le_bytes(data.take()?);
        let event = match kind {
            0x03 | 0x04 => {
                data.byte()?;
                let code = data.u16_le()?;
                InputEvent::Key {
                    windows_code: code as u8,
                    evdev_code: vk_to_evdev(code).unwrap_or(0),
                    pressed: kind == 0x03,
                }
            }
            0x05 => {
                let (x, y) = (data.i16_be()?, data.i16_be()?);
                data.take::<2>()?;
                let (width, height) = (data.i16_be()?, data.i16_be()?);
                InputEvent::MouseMoveAbsolute { x_norm: share(x, width)?, y_norm: share(y, height)? }
            }
            0x07 => InputEvent::MouseMoveRelative { dx: data.i16_be()?.into(), dy: data.i16_be()?.into() },
            0x08 | 0x09 => {
                let button = match data.byte()? {
                    1 => MouseButton::Left,
                    2 => MouseButton::Middle,
                    3 => MouseButton::Right,
                    4 => MouseButton::Back,
                    5 => MouseButton::Forward,
                    _ => return None,
                };
                InputEvent::MouseButton { button, pressed: kind == 0x08 }
            }
            0x0A => InputEvent::MouseWheel { delta_x: 0, delta_y: data.i16_be()?.into() },
            0x5500_0001 => InputEvent::MouseWheel { delta_x: data.i16_be()?.into(), delta_y: 0 },
            0x17 => InputEvent::Text(std::str::from_utf8(data.0).ok()?.to_owned()),
            0x0C => return self.gamepad(data),
            0x5500_0004 => {
                let (index, kind) = (data.byte()?, data.byte()?);
                let abilities = data.byte()?;
                if u16::from(index) >= MAX_GAMEPADS {
                    return None;
                }
                self.gamepads |= 1 << index;
                let kind = match kind {
                    1 => GamepadKind::Xbox,
                    2 => GamepadKind::PlayStation,
                    3 => GamepadKind::Nintendo,
                    _ => GamepadKind::Unknown,
                };
                InputEvent::GamepadArrived { index, kind, has_rumble: abilities & 2 != 0 }
            }
            _ => return None,
        };
        Some(vec![event])
    }

    fn gamepad(&mut self, mut data: Bytes) -> Option<Vec<InputEvent>> {
        data.take::<2>()?;
        let index = data.u16_le()?;
        let present = data.u16_le()?;
        data.take::<2>()?;
        let mut state = GamepadState { index: index as u8, connected: true, ..Default::default() };
        state.buttons = data.u16_le()?.into();
        (state.left_trigger, state.right_trigger) = (data.byte()?, data.byte()?);
        (state.left_x, state.left_y) = (data.i16_le()?, data.i16_le()?);
        (state.right_x, state.right_y) = (data.i16_le()?, data.i16_le()?);
        // Newer clients put more buttons here; older ones a fixed value we must not read as such.
        if data.take::<2>().is_some()
            && let Some(more) = data.u16_le()
        {
            state.buttons |= u32::from(more & 0x3F) << 16;
        }
        let gone = self.gamepads & !present;
        self.gamepads = present;
        let mut events: Vec<InputEvent> = (0..MAX_GAMEPADS)
            .filter(|n| gone >> n & 1 != 0)
            .map(|n| InputEvent::Gamepad(GamepadState { index: n as u8, ..Default::default() }))
            .collect();
        if index < MAX_GAMEPADS && present >> index & 1 != 0 {
            events.push(InputEvent::Gamepad(state));
        }
        Some(events)
    }
}

/// `value` of `whole` as 0 to 65535.
fn share(value: i16, whole: i16) -> Option<u16> {
    let whole = i32::from(whole);
    (whole > 0).then(|| (i32::from(value).clamp(0, whole) * 65535 / whole) as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::hex_decode;

    /// Messages recorded from Moonlight 6.2.0.
    fn read(reader: &mut InputReader, message: &str) -> Vec<InputEvent> {
        reader.read(&hex_decode(message).unwrap())
    }

    #[test]
    fn recorded_messages_are_understood() {
        let reader = &mut InputReader::default();
        assert_eq!(read(reader, "0000000807000000000FFFF9"), [InputEvent::MouseMoveRelative { dx: 15, dy: -7 }]);
        assert_eq!(
            read(reader, "0000000E0500000004FF02CF000004FF02CF"),
            [InputEvent::MouseMoveAbsolute { x_norm: 65535, y_norm: 65535 }]
        );
        assert_eq!(
            read(reader, "000000050900000003"),
            [InputEvent::MouseButton { button: MouseButton::Right, pressed: false }]
        );
        assert_eq!(
            read(reader, "0000000A0A000000FF88FF880000"),
            [InputEvent::MouseWheel { delta_x: 0, delta_y: -120 }]
        );
        assert_eq!(read(reader, "0000000601000055FF88"), [InputEvent::MouseWheel { delta_x: -120, delta_y: 0 }]);
        assert_eq!(
            read(reader, "0000000A0300000000A080010000"),
            [InputEvent::Key { windows_code: 0xA0, evdev_code: 42, pressed: true }]
        );
        assert_eq!(read(reader, "0000000817000000F09F9880"), [InputEvent::Text("\u{1F600}".into())]);
        assert_eq!(
            read(reader, "0000000C0400005501014300FFF70000"),
            [InputEvent::GamepadArrived { index: 1, kind: GamepadKind::Xbox, has_rumble: true }]
        );
        let state = GamepadState {
            connected: true,
            buttons: crate::types::pad::A,
            left_trigger: 255,
            left_x: 20000,
            left_y: 9000,
            ..Default::default()
        };
        assert_eq!(
            read(reader, "0000001E0C0000001A000000030014000010FF00204E2823000000009C0000005500"),
            [InputEvent::Gamepad(state)]
        );
        // The second gamepad is missing in the list of present ones.
        assert_eq!(
            read(reader, "0000001E0C0000001A000100010014000000000000000000000000009C0000005500"),
            [InputEvent::Gamepad(GamepadState { index: 1, ..Default::default() })]
        );
    }

    #[test]
    fn damaged_messages_give_nothing_or_something_harmless() {
        let whole = hex_decode("0000001E0C0000001A000000030014000010FF00204E2823000000009C0000005500").unwrap();
        for length in 0..whole.len() {
            assert!(InputReader::default().read(&whole[..length]).is_empty());
        }
        let mut random = 1u64;
        for _ in 0..200_000 {
            let mut message = [0; 40];
            for byte in &mut message {
                random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                *byte = (random >> 33) as u8;
            }
            message[..3].fill(0);
            message[3] %= 40;
            message[4] %= 0x20;
            message[5..7].fill(0);
            message[7] = if message[7] & 1 != 0 { 0x55 } else { 0 };
            InputReader::default().read(&message[..usize::from(message[39]) % 41]);
        }
        // A picture without a size.
        assert!(InputReader::default().read(&hex_decode("0000000E0500000004FF02CF000000000000").unwrap()).is_empty());
    }
}
