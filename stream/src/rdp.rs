//! A Remote Desktop client without a window: the picture stays in memory, and the mouse and
//! keyboard come from Moonlight. FreeRDP (Apache-2.0) does the work, as in `selene play`.

use std::{
    collections::{HashMap, HashSet},
    ffi::{CString, c_void},
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use selene_moonlight::{InputEvent, MouseButton};

#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    dead_code,
    unnecessary_transmutes,
    clippy::all,
    clippy::undocumented_unsafe_blocks
)]
#[allow(unsafe_op_in_unsafe_fn)]
mod ffi {
    include!(concat!(env!("OUT_DIR"), "/freerdp.rs"));
}
use ffi::*;

/// FreeRDP's names for four bytes per pixel, blue first.
const BGRX32: u32 = 32 << 24 | 4 << 16 | 0x888;
const BGRA32: u32 = 32 << 24 | 4 << 16 | 0x8888;

/// FreeRDP keeps its client structure in memory of the size that we state, and that size changes a
/// little between its versions: 3.15 uses 16 bytes more than 3.33.
const SPARE: usize = 4096;

#[derive(Default, Clone)]
pub struct Cursor {
    pub width: usize,
    /// The pixel that points.
    pub tip: (i32, i32),
    pub pixels: Vec<u8>,
}

#[derive(Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    /// Counts the changes, also those of the cursor.
    pub serial: u64,
    pub at: Option<Instant>,
}

/// FreeRDP's session, as long as it may be used from outside its own thread.
struct Handle(*mut rdp_context);
// SAFETY: only used while the mutex around it is locked, and removed before the session is freed.
unsafe impl Send for Handle {}

#[derive(Default)]
struct Session {
    handle: Option<Handle>,
    connected: bool,
}

/// Why a session ended.
#[derive(Debug, Clone, Copy)]
pub struct Ending {
    /// What Windows said, or 0. The numbers are ERRINFO_ in FreeRDP's error.h.
    pub reason: u32,
    /// FreeRDP's own error.
    pub code: u32,
}

/// What the Remote Desktop thread and the rest of the program share.
#[derive(Default)]
pub struct Screen {
    pub picture: Mutex<Picture>,
    pub changed: Condvar,
    pub cursor: Mutex<Option<Cursor>>,
    pub x: AtomicI32,
    pub y: AtomicI32,
    /// Pictures from Windows since somebody asked.
    pub updates: AtomicU64,
    shapes: Mutex<HashMap<usize, Cursor>>,
    session: Mutex<Session>,
    stop: AtomicBool,
    /// Windows understands movement, not only positions.
    relative: AtomicBool,
    /// The last movement had no position, so buttons must not have one either.
    free: AtomicBool,
    /// To the helper in Windows, which moves the mouse from inside. Remote Desktop marks
    /// movement with a flag that some games don't accept, for example those made with Godot.
    helper: Mutex<Option<UnixStream>>,
    held: Mutex<Held>,
}

/// What is pressed, to let go of it when Moonlight leaves.
#[derive(Default)]
struct Held {
    keys: HashSet<u32>,
    buttons: HashSet<u8>,
}

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The screen of the current session. FreeRDP's callbacks have no other way to it.
static SCREEN: RwLock<Option<Arc<Screen>>> = RwLock::new(None);

fn screen() -> Arc<Screen> {
    SCREEN.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone().unwrap_or_default()
}

// --- What FreeRDP calls -----------------------------------------------------
//
// SAFETY for all of them: FreeRDP calls them on the session's thread, with pointers that are
// valid during the call, and only after gdi_init has filled in the parts that are read here.

unsafe extern "C" fn pre_connect(_: *mut freerdp) -> BOOL {
    1
}

unsafe extern "C" fn begin_paint(context: *mut rdpContext) -> BOOL {
    // SAFETY: see above.
    unsafe {
        let window = (*(*(*(*context).gdi).primary).hdc).hwnd;
        (*(*window).invalid).null = 1;
        (*window).ninvalid = 0;
    }
    1
}

unsafe extern "C" fn end_paint(context: *mut rdpContext) -> BOOL {
    // SAFETY: see above. The picture is `stride * height` bytes long.
    let (invalid, width, height, stride, source) = unsafe {
        let gdi = &*(*context).gdi;
        let invalid = *(*(*(*gdi.primary).hdc).hwnd).invalid;
        let (width, height, stride) = (gdi.width as usize, gdi.height as usize, gdi.stride as usize);
        (invalid, width, height, stride, std::slice::from_raw_parts(gdi.primary_buffer, stride * height))
    };
    if invalid.null != 0 {
        return 1;
    }
    let screen = screen();
    let mut picture = lock(&screen.picture);
    if (picture.width, picture.height) != (width, height) {
        picture.pixels = vec![0; width * height * 4];
        (picture.width, picture.height) = (width, height);
    }
    // Only the changed rows cross over.
    let top = invalid.y.max(0) as usize;
    let bottom = ((invalid.y + invalid.h).max(0) as usize).min(height);
    for row in top..bottom {
        picture.pixels[row * width * 4..][..width * 4].copy_from_slice(&source[row * stride..][..width * 4]);
    }
    picture.serial += 1;
    picture.at = Some(Instant::now());
    screen.updates.fetch_add(1, Relaxed);
    screen.changed.notify_all();
    1
}

unsafe extern "C" fn resize(context: *mut rdpContext) -> BOOL {
    // SAFETY: see above.
    unsafe {
        let size = |key| freerdp_settings_get_uint32((*context).settings, key);
        let (width, height) = (size(FreeRDP_Settings_Keys_UInt32_FreeRDP_DesktopWidth), size(FreeRDP_Settings_Keys_UInt32_FreeRDP_DesktopHeight));
        gdi_resize((*context).gdi, width, height)
    }
}

unsafe extern "C" fn pointer_new(context: *mut rdpContext, pointer: *mut rdpPointer) -> BOOL {
    // SAFETY: see above. `pixels` has room for the stated size.
    unsafe {
        let shape = &*pointer;
        let mut pixels = vec![0u8; (shape.width * shape.height * 4) as usize];
        let (xor, and) = ((shape.xorMaskData, shape.lengthXorMask), (shape.andMaskData, shape.lengthAndMask));
        let palette = &raw const (*(*context).gdi).palette;
        let (width, height) = (shape.width, shape.height);
        if freerdp_image_copy_from_pointer_data(
            pixels.as_mut_ptr(),
            BGRA32,
            0,
            0,
            0,
            width,
            height,
            xor.0,
            xor.1,
            and.0,
            and.1,
            shape.xorBpp,
            palette,
        ) == 0
        {
            return 0;
        }
        let cursor = Cursor { width: width as usize, tip: (shape.xPos as i32, shape.yPos as i32), pixels };
        lock(&screen().shapes).insert(pointer as usize, cursor);
    }
    1
}

unsafe extern "C" fn pointer_free(_: *mut rdpContext, pointer: *mut rdpPointer) {
    lock(&screen().shapes).remove(&(pointer as usize));
}

unsafe extern "C" fn pointer_set(_: *mut rdpContext, pointer: *mut rdpPointer) -> BOOL {
    let screen = screen();
    let shape = lock(&screen.shapes).get(&(pointer as usize)).cloned();
    *lock(&screen.cursor) = shape;
    screen.redraw();
    1
}

unsafe extern "C" fn pointer_null(_: *mut rdpContext) -> BOOL {
    let screen = screen();
    *lock(&screen.cursor) = None;
    screen.redraw();
    1
}

unsafe extern "C" fn pointer_default(_: *mut rdpContext) -> BOOL {
    1
}

unsafe extern "C" fn pointer_position(_: *mut rdpContext, x: u32, y: u32) -> BOOL {
    screen().place(x as i32, y as i32);
    1
}

unsafe extern "C" fn post_connect(instance: *mut freerdp) -> BOOL {
    // SAFETY: see above. FreeRDP copies the pointer functions.
    unsafe {
        if gdi_init(instance, BGRX32) == 0 {
            return 0;
        }
        let context = (*instance).context;
        let update = &mut *(*context).update;
        update.BeginPaint = Some(begin_paint);
        update.EndPaint = Some(end_paint);
        update.DesktopResize = Some(resize);
        let pointer = rdpPointer {
            size: size_of::<rdpPointer>(),
            New: Some(pointer_new),
            Free: Some(pointer_free),
            Set: Some(pointer_set),
            SetNull: Some(pointer_null),
            SetDefault: Some(pointer_default),
            SetPosition: Some(pointer_position),
            ..Default::default()
        };
        graphics_register_pointer((*context).graphics, &pointer);
        let relative = freerdp_settings_get_bool((*context).settings, FreeRDP_Settings_Keys_Bool_FreeRDP_HasRelativeMouseEvent) != 0;
        screen().relative.store(relative, Relaxed);
        freerdp_input_send_synchronize_event((*context).input, locks());
    }
    lock(&screen().session).connected = true;
    1
}

unsafe extern "C" fn post_disconnect(instance: *mut freerdp) {
    let screen = screen();
    lock(&screen.session).connected = false;
    lock(&screen.shapes).clear();
    // SAFETY: see above.
    unsafe { gdi_free(instance) };
}

unsafe extern "C" fn load_channels(instance: *mut freerdp) -> BOOL {
    // SAFETY: see above.
    unsafe { freerdp_client_load_channels(instance) }
}

unsafe extern "C" fn client_new(instance: *mut freerdp, _: *mut rdpContext) -> BOOL {
    // SAFETY: see above.
    let instance = unsafe { &mut *instance };
    instance.PreConnect = Some(pre_connect);
    instance.PostConnect = Some(post_connect);
    instance.PostDisconnect = Some(post_disconnect);
    instance.LoadChannels = Some(load_channels);
    1
}

unsafe extern "C" fn client_free(_: *mut freerdp, _: *mut rdpContext) {}

// --- The session ------------------------------------------------------------

/// Whether Num Lock and Caps Lock are on, from the lights on this computer's keyboards.
/// Moonlight only sends the keys.
fn locks() -> u32 {
    let lit = |name: &str| {
        std::fs::read_dir("/sys/class/leds").into_iter().flatten().flatten().any(|light| {
            light.file_name().to_string_lossy().ends_with(name)
                && std::fs::read_to_string(light.path().join("brightness")).is_ok_and(|text| text.trim() != "0")
        })
    };
    (if lit("::numlock") { KBD_SYNC_FLAGS_KBD_SYNC_NUM_LOCK } else { 0 }) | (if lit("::capslock") { KBD_SYNC_FLAGS_KBD_SYNC_CAPS_LOCK } else { 0 })
}

/// The Windows number of this desktop's keyboard layout, or 0. FreeRDP's own window finds it in
/// the same way. The function is on its way out, so it may be missing one day.
fn keyboard_layout() -> u32 {
    // SAFETY: a name that ends with zero. If the function exists, it has this type.
    unsafe {
        let function = libc::dlsym(libc::RTLD_DEFAULT, c"freerdp_keyboard_init".as_ptr());
        if function.is_null() {
            return 0;
        }
        std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u32) -> u32>(function)(0)
    }
}

/// Runs one session until it ends or `Screen::stop` is called. `arguments` are those of FreeRDP's command line.
pub fn run(screen: &Arc<Screen>, arguments: &[String]) -> Ending {
    *SCREEN.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(screen.clone());
    let failed = Ending { reason: 0, code: u32::MAX };
    let texts: Vec<CString> = arguments.iter().filter_map(|text| CString::new(text.as_str()).ok()).collect();
    let mut pointers: Vec<_> = texts.iter().map(|text| text.as_ptr().cast_mut()).collect();
    // SAFETY: the calls follow the order of FreeRDP's own clients. The context is valid until
    // freerdp_client_context_free, and other threads lose it before that.
    unsafe {
        let entry = RDP_CLIENT_ENTRY_POINTS_V1 {
            Size: size_of::<RDP_CLIENT_ENTRY_POINTS>() as u32,
            Version: RDP_CLIENT_INTERFACE_VERSION,
            ContextSize: (size_of::<rdpClientContext>() + SPARE) as u32,
            ClientNew: Some(client_new),
            ClientFree: Some(client_free),
            ..Default::default()
        };
        let context = freerdp_client_context_new(&entry);
        if context.is_null() {
            return failed;
        }
        let settings = (*context).settings;
        if freerdp_client_settings_parse_command_line_arguments(settings, pointers.len() as i32, pointers.as_mut_ptr(), 0) != 0 {
            tracing::error!("FreeRDP refused its options");
            freerdp_client_context_free(context);
            return failed;
        }
        if freerdp_settings_get_uint32(settings, FreeRDP_Settings_Keys_UInt32_FreeRDP_KeyboardLayout) == 0 {
            freerdp_settings_set_uint32(settings, FreeRDP_Settings_Keys_UInt32_FreeRDP_KeyboardLayout, keyboard_layout());
        }
        type Handler = unsafe extern "C" fn(*mut c_void, *const c_void);
        let connected = std::mem::transmute::<*const (), Handler>(freerdp_client_OnChannelConnectedEventHandler as *const ());
        let disconnected = std::mem::transmute::<*const (), Handler>(freerdp_client_OnChannelDisconnectedEventHandler as *const ());
        PubSub_Subscribe((*context).pubSub, c"ChannelConnected".as_ptr(), connected);
        PubSub_Subscribe((*context).pubSub, c"ChannelDisconnected".as_ptr(), disconnected);
        let instance = (*context).instance;
        lock(&screen.session).handle = Some(Handle(context));
        if !screen.stop.load(Relaxed) && freerdp_connect(instance) != 0 {
            while !screen.stop.load(Relaxed) && freerdp_shall_disconnect_context(context) == 0 {
                let mut handles = [std::ptr::null_mut(); 64];
                let count = freerdp_get_event_handles(context, handles.as_mut_ptr(), 64);
                if count == 0 {
                    break;
                }
                WaitForMultipleObjects(count, handles.as_ptr(), 0, 100);
                if freerdp_check_event_handles(context) == 0 {
                    break;
                }
            }
        }
        let ending = Ending { reason: freerdp_error_info(instance), code: freerdp_get_last_error(context) };
        lock(&screen.session).handle = None;
        *lock(&screen.held) = Held::default();
        freerdp_disconnect(instance);
        freerdp_client_context_free(context);
        ending
    }
}

// --- Input --------------------------------------------------------------------

/// The scan code of a key. Moonlight names keys by their place on a US keyboard, and Windows
/// applies the layout of the session.
fn scan_code(windows_code: u8, evdev_code: u16) -> u32 {
    // Linux calls the Menu key 127, and FreeRDP only knows it by the number 139.
    let evdev_code = if evdev_code == 127 { 139 } else { evdev_code };
    // SAFETY: two table lookups that accept any number.
    unsafe {
        let key = match evdev_code {
            0 => windows_code.into(),
            code => GetVirtualKeyCodeFromKeycode(code.into(), WINPR_KEYCODE_TYPE_WINPR_KEYCODE_TYPE_EVDEV),
        };
        GetVirtualScanCodeFromVirtualKeyCode(key, 4 /* the common PC keyboard */)
    }
}

/// One turn of the wheel as the flags of one or more messages: each has room for 255 at most.
fn wheel_steps(kind: u32, mut delta: i32) -> Vec<u16> {
    let mut steps = Vec::new();
    while delta != 0 {
        let part = delta.clamp(-255, 255);
        delta -= part;
        let size = part.unsigned_abs();
        steps.push((kind | if part < 0 { PTR_FLAGS_WHEEL_NEGATIVE | (0x100 - size) } else { size }) as u16);
    }
    steps
}

impl Screen {
    /// Asks the session to end, also while it still connects.
    pub fn stop(&self) {
        self.stop.store(true, Relaxed);
        if let Some(Handle(context)) = lock(&self.session).handle {
            // SAFETY: valid while the lock is held. FreeRDP allows this from any thread.
            unsafe { freerdp_abort_connect_context(context) };
        }
        self.changed.notify_all();
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Relaxed)
    }

    pub fn connected(&self) -> bool {
        lock(&self.session).connected
    }

    /// Looks for the helper in Windows until it answers. It may start later than the session, and an
    /// older VM doesn't have it. Without it, movement goes through Remote Desktop.
    pub fn find_helper(&self, path: &Path) {
        // After a restart of Windows: QEMU takes a new line only once the old one is closed.
        *lock(&self.helper) = None;
        while !self.stopped() {
            let answered = UnixStream::connect(path).and_then(|mut line| {
                line.set_read_timeout(Some(Duration::from_secs(1)))?;
                line.set_write_timeout(Some(Duration::from_millis(100)))?;
                line.write_all(b"?\n")?;
                line.read_exact(&mut [0])?;
                Ok(line)
            });
            if let Ok(line) = answered {
                tracing::info!("the mouse helper is there");
                *lock(&self.helper) = Some(line);
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn redraw(&self) {
        lock(&self.picture).serial += 1;
        self.changed.notify_all();
    }

    fn place(&self, x: i32, y: i32) {
        self.x.store(x, Relaxed);
        self.y.store(y, Relaxed);
        self.redraw();
    }

    /// Calls a FreeRDP function with the input of the session, if there is one.
    fn send(&self, call: impl FnOnce(*mut rdpInput)) {
        let session = lock(&self.session);
        if let (Some(Handle(context)), true) = (&session.handle, session.connected) {
            // SAFETY: valid while the lock is held.
            call(unsafe { (**context).input });
        }
    }

    pub fn input(&self, event: &InputEvent) {
        match *event {
            InputEvent::MouseMoveRelative { dx, dy } => self.move_by(dx, dy),
            InputEvent::MouseMoveAbsolute { x_norm, y_norm } => {
                let (width, height) = self.size();
                self.move_to((i64::from(x_norm) * i64::from(width) / 65535) as i32, (i64::from(y_norm) * i64::from(height) / 65535) as i32);
            }
            InputEvent::MouseButton { button, pressed } => {
                let number = match button {
                    MouseButton::Left => 0,
                    MouseButton::Right => 1,
                    MouseButton::Middle => 2,
                    MouseButton::Back => 3,
                    MouseButton::Forward => 4,
                };
                self.button(number, pressed);
            }
            InputEvent::MouseWheel { delta_x, delta_y } => {
                let flags = wheel_steps(PTR_FLAGS_WHEEL, delta_y).into_iter().chain(wheel_steps(PTR_FLAGS_HWHEEL, delta_x));
                flags.for_each(|flags| self.mouse(flags.into()));
            }
            InputEvent::Key { windows_code, evdev_code, pressed } => self.key(scan_code(windows_code, evdev_code), pressed),
            InputEvent::Text(ref text) => {
                for unit in text.encode_utf16() {
                    // SAFETY: the input is valid during the call.
                    self.send(|input| unsafe {
                        freerdp_input_send_unicode_keyboard_event(input, 0, unit);
                        freerdp_input_send_unicode_keyboard_event(input, KBD_FLAGS_RELEASE as u16, unit);
                    });
                }
            }
            InputEvent::ResetAll => {
                let Held { keys, buttons } = std::mem::take(&mut *lock(&self.held));
                keys.into_iter().for_each(|code| self.key(code, false));
                buttons.into_iter().for_each(|button| self.button(button, false));
            }
            InputEvent::Gamepad(_) | InputEvent::GamepadArrived { .. } => (),
        }
    }

    fn size(&self) -> (i32, i32) {
        let picture = lock(&self.picture);
        (picture.width as i32, picture.height as i32)
    }

    fn mouse(&self, flags: u32) {
        let (x, y) = (self.x.load(Relaxed).max(0) as u16, self.y.load(Relaxed).max(0) as u16);
        // SAFETY: the input is valid during the call.
        self.send(|input| unsafe {
            freerdp_input_send_mouse_event(input, flags as u16, x, y);
        });
    }

    fn move_to(&self, x: i32, y: i32) {
        self.free.store(false, Relaxed);
        self.place(x, y);
        self.mouse(PTR_FLAGS_MOVE);
    }

    /// A cursor that shows is moved to a position, which works everywhere, also in Windows'
    /// question about administrator rights. A game that hides it wants movement.
    fn move_by(&self, dx: i32, dy: i32) {
        let hidden = lock(&self.cursor).is_none();
        if hidden && self.relative.load(Relaxed) {
            self.free.store(true, Relaxed);
            let mut helper = lock(&self.helper);
            if let Some(stream) = &mut *helper {
                if stream.write_all(format!("{dx} {dy}\n").as_bytes()).is_ok() {
                    return;
                }
                *helper = None;
            }
            // SAFETY: the input is valid during the call.
            return self.send(|input| unsafe {
                freerdp_input_send_rel_mouse_event(input, PTR_FLAGS_MOVE as u16, dx as i16, dy as i16);
            });
        }
        let (width, height) = self.size();
        let x = (self.x.load(Relaxed) + dx).clamp(0, (width - 1).max(0));
        let y = (self.y.load(Relaxed) + dy).clamp(0, (height - 1).max(0));
        self.move_to(x, y);
    }

    fn button(&self, button: u8, pressed: bool) {
        let mut held = lock(&self.held);
        if pressed {
            held.buttons.insert(button)
        } else {
            held.buttons.remove(&button)
        };
        drop(held);
        let down = if pressed { PTR_FLAGS_DOWN } else { 0 };
        let main = [PTR_FLAGS_BUTTON1, PTR_FLAGS_BUTTON2, PTR_FLAGS_BUTTON3].get(usize::from(button)).copied();
        let extra = if button == 3 { PTR_XFLAGS_BUTTON1 } else { PTR_XFLAGS_BUTTON2 };
        if self.free.load(Relaxed) {
            // SAFETY: the input is valid during the call.
            return self.send(|input| unsafe {
                freerdp_input_send_rel_mouse_event(input, (main.unwrap_or(extra) | down) as u16, 0, 0);
            });
        }
        if let Some(flags) = main {
            return self.mouse(flags | down);
        }
        let (x, y) = (self.x.load(Relaxed) as u16, self.y.load(Relaxed) as u16);
        // SAFETY: the input is valid during the call.
        self.send(|input| unsafe {
            freerdp_input_send_extended_mouse_event(input, (extra | if pressed { PTR_XFLAGS_DOWN } else { 0 }) as u16, x, y);
        });
    }

    fn key(&self, code: u32, pressed: bool) {
        if code == 0 {
            return;
        }
        let mut held = lock(&self.held);
        let repeat = if pressed { !held.keys.insert(code) } else { !held.keys.remove(&code) && !pressed };
        drop(held);
        // SAFETY: the input is valid during the call.
        self.send(|input| unsafe {
            freerdp_input_send_keyboard_event_ex(input, pressed.into(), (repeat && pressed).into(), code);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_the_scan_codes_of_a_pc_keyboard() {
        // Windows' code, evdev's code, and the scan code. 0x100 marks extended keys.
        for (windows, evdev, code) in [
            (0x41, 30, 0x1e),   // A
            (0x5a, 44, 0x2c),   // Z
            (0x1b, 1, 0x01),    // Escape
            (0x0d, 28, 0x1c),   // Enter
            (0xa0, 42, 0x2a),   // left Shift
            (0xa3, 97, 0x11d),  // right Ctrl
            (0xa5, 100, 0x138), // AltGr
            (0xe2, 86, 0x56),   // the key beside left Shift on European keyboards
            (0x61, 79, 0x4f),   // 1 on the number pad
            (0x7b, 88, 0x58),   // F12
            (0x5b, 125, 0x15b), // Windows
            (0x5d, 127, 0x15d), // Menu
        ] {
            assert_eq!(scan_code(windows, evdev), code, "{windows:#x}");
        }
        for (evdev, code) in [(103, 0x148), (105, 0x14b), (106, 0x14d), (108, 0x150), (111, 0x153), (102, 0x147)] {
            assert_eq!(scan_code(0, evdev) & 0x1ff, code, "{evdev}");
        }
        assert_eq!(scan_code(0x41, 0), 0x1e);
        assert_eq!(scan_code(0xff, 0), 0);
    }

    #[test]
    fn wheel_messages_carry_every_step() {
        assert_eq!(wheel_steps(PTR_FLAGS_WHEEL, 120), [0x0278]);
        assert_eq!(wheel_steps(PTR_FLAGS_WHEEL, -120), [0x0388]);
        assert_eq!(wheel_steps(PTR_FLAGS_HWHEEL, 600).len(), 3);
        assert!(wheel_steps(PTR_FLAGS_WHEEL, 0).is_empty());
    }

    #[test]
    fn finds_the_helper_and_gives_it_movement() {
        let path = std::env::temp_dir().join(format!("selene-mouse-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let door = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let helper = std::thread::spawn(move || {
            // QEMU accepts, but at first nobody in Windows answers.
            drop(door.accept().unwrap());
            let mut line = std::io::BufReader::new(door.accept().unwrap().0);
            let mut said = String::new();
            std::io::BufRead::read_line(&mut line, &mut said).unwrap();
            line.get_mut().write_all(b"!").unwrap();
            std::io::BufRead::read_line(&mut line, &mut said).unwrap();
            said
        });
        let screen = Screen::default();
        screen.find_helper(&path);
        screen.relative.store(true, Relaxed);
        screen.input(&InputEvent::MouseMoveRelative { dx: 3, dy: -4 }); // no cursor shows
        assert_eq!(helper.join().unwrap(), "?\n3 -4\n");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn input_without_a_session_does_nothing() {
        let screen = Screen::default();
        screen.input(&InputEvent::MouseMoveRelative { dx: 5, dy: 5 });
        screen.input(&InputEvent::Key { windows_code: 0x41, evdev_code: 30, pressed: true });
        assert_eq!(lock(&screen.held).keys.len(), 1);
        screen.input(&InputEvent::ResetAll);
        assert!(lock(&screen.held).keys.is_empty());
        screen.stop();
        assert!(screen.stopped() && !screen.connected());
    }
}
