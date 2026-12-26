//! What the library hands to, and takes from, the program that uses it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    Hevc,
}

/// Colour layout the client asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Nv12LimitedBt709,
    Nv12LimitedBt601,
    Nv12FullBt601,
    Nv12FullBt709,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    /// The client left, or this side ended the session.
    Normal,
    /// The client stopped answering, or never finished connecting.
    TimedOut,
    /// Another launch took the place of this session.
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

/// The full state of one gamepad. Button bits are in [`pad`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GamepadState {
    pub index: u8,
    /// False once: when the gamepad was unplugged.
    pub connected: bool,
    pub buttons: u32,
    pub left_trigger: u8,
    pub right_trigger: u8,
    /// Sticks: right and up are positive.
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

/// Bits of [`GamepadState::buttons`].
pub mod pad {
    pub const UP: u32 = 0x0001;
    pub const DOWN: u32 = 0x0002;
    pub const LEFT: u32 = 0x0004;
    pub const RIGHT: u32 = 0x0008;
    pub const START: u32 = 0x0010;
    pub const BACK: u32 = 0x0020;
    pub const LEFT_STICK: u32 = 0x0040;
    pub const RIGHT_STICK: u32 = 0x0080;
    pub const LEFT_SHOULDER: u32 = 0x0100;
    pub const RIGHT_SHOULDER: u32 = 0x0200;
    pub const HOME: u32 = 0x0400;
    pub const A: u32 = 0x1000;
    pub const B: u32 = 0x2000;
    pub const X: u32 = 0x4000;
    pub const Y: u32 = 0x8000;
    pub const PADDLE_1: u32 = 0x01_0000;
    pub const PADDLE_2: u32 = 0x02_0000;
    pub const PADDLE_3: u32 = 0x04_0000;
    pub const PADDLE_4: u32 = 0x08_0000;
    pub const TOUCHPAD: u32 = 0x10_0000;
    pub const MISC: u32 = 0x20_0000;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    MouseMoveRelative {
        dx: i32,
        dy: i32,
    },
    /// Position on the client's picture, 0 to 65535 in both directions.
    MouseMoveAbsolute {
        x_norm: u16,
        y_norm: u16,
    },
    MouseButton {
        button: MouseButton,
        pressed: bool,
    },
    /// 120 is one notch. Up and right are positive.
    MouseWheel {
        delta_x: i32,
        delta_y: i32,
    },
    /// `evdev_code` is 0 when the Windows key code has no Linux counterpart.
    Key {
        windows_code: u8,
        evdev_code: u16,
        pressed: bool,
    },
    /// Text typed or pasted as text, not as keys.
    Text(String),
    /// A gamepad announced itself, before its first state.
    GamepadArrived {
        index: u8,
        kind: GamepadKind,
        has_rumble: bool,
    },
    Gamepad(GamepadState),
    /// The client is gone: release every key and button.
    ResetAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GamepadKind {
    Unknown,
    Xbox,
    PlayStation,
    Nintendo,
}

/// Vibration for one gamepad; 0 is off, 65535 is full strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HapticFeedback {
    Rumble { gamepad: u8, low_frequency: u16, high_frequency: u16 },
    Triggers { gamepad: u8, left: u16, right: u16 },
}

/// When streams must be protected. The control and input stream always is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncryptionPolicy {
    /// Plain for clients on this PC. Everyone else must encrypt setup, control, picture and sound.
    #[default]
    RequireForOthers,
    /// Every client must encrypt everything, also on this PC.
    RequireAlways,
    /// Ask for encryption, but accept clients that can't. Only for networks you trust.
    Prefer,
}

/// What the policy means for one client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    Plain,
    Preferred,
    Required,
}

impl EncryptionPolicy {
    /// `same_pc`: the connection comes from this computer itself.
    pub fn for_client(self, same_pc: bool) -> Protection {
        match (self, same_pc) {
            (Self::RequireForOthers, true) => Protection::Plain,
            (Self::RequireForOthers, false) | (Self::RequireAlways, _) => Protection::Required,
            (Self::Prefer, _) => Protection::Preferred,
        }
    }
}
