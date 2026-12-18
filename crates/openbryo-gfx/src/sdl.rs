//! Minimal raw C-ABI SDL2 bindings.
//! - macOS: linked against `-lSDL2`.
//! - Linux: dynamically loaded from `libSDL2-2.0.so.0` at runtime via `dlopen`/`dlsym`
//!   so ARM64 cross-compilation needs zero Linux SDL2 sysroot files.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int, c_void};

pub const SDL_INIT_AUDIO: u32 = 0x0000_0010;
pub const SDL_INIT_VIDEO: u32 = 0x0000_0020;
pub const SDL_INIT_GAMECONTROLLER: u32 = 0x0000_2000;

pub const AUDIO_S16LSB: u16 = 0x8010;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SdlAudioSpec {
    pub freq: c_int,
    pub format: u16,
    pub channels: u8,
    pub silence: u8,
    pub samples: u16,
    pub padding: u16,
    pub size: u32,
    pub callback: *const c_void,
    pub userdata: *mut c_void,
}

impl Default for SdlAudioSpec {
    fn default() -> Self {
        Self {
            freq: 44100,
            format: AUDIO_S16LSB,
            channels: 2,
            silence: 0,
            samples: 2048,
            padding: 0,
            size: 0,
            callback: std::ptr::null(),
            userdata: std::ptr::null_mut(),
        }
    }
}

pub const SDL_WINDOWPOS_CENTERED: c_int = 0x2FFF_0000u32 as c_int;
pub const SDL_WINDOW_OPENGL: u32 = 0x0000_0002;
pub const SDL_WINDOW_SHOWN: u32 = 0x0000_0004;
pub const SDL_WINDOW_HIDDEN: u32 = 0x0000_0008;
pub const SDL_WINDOW_RESIZABLE: u32 = 0x0000_0020;
pub const SDL_WINDOW_ALLOW_HIGHDPI: u32 = 0x0000_2000;

pub const SDL_GL_RED_SIZE: c_int = 0;
pub const SDL_GL_GREEN_SIZE: c_int = 1;
pub const SDL_GL_BLUE_SIZE: c_int = 2;
pub const SDL_GL_ALPHA_SIZE: c_int = 3;
pub const SDL_GL_DOUBLEBUFFER: c_int = 5;
pub const SDL_GL_DEPTH_SIZE: c_int = 6;
pub const SDL_GL_CONTEXT_MAJOR_VERSION: c_int = 17;
pub const SDL_GL_CONTEXT_MINOR_VERSION: c_int = 18;
pub const SDL_GL_CONTEXT_FLAGS: c_int = 20;
pub const SDL_GL_CONTEXT_PROFILE_MASK: c_int = 21;

pub const SDL_GL_CONTEXT_PROFILE_CORE: c_int = 0x0001;
pub const SDL_GL_CONTEXT_PROFILE_ES: c_int = 0x0004;
pub const SDL_GL_CONTEXT_FORWARD_COMPATIBLE_FLAG: c_int = 0x0002;

pub const SDL_QUIT: u32 = 0x0100;
pub const SDL_WINDOWEVENT: u32 = 0x0200;
pub const SDL_KEYDOWN: u32 = 0x0300;
pub const SDL_KEYUP: u32 = 0x0301;
pub const SDL_MOUSEMOTION: u32 = 0x0400;
pub const SDL_MOUSEBUTTONDOWN: u32 = 0x0401;
pub const SDL_MOUSEBUTTONUP: u32 = 0x0402;
pub const SDL_CONTROLLERBUTTONDOWN: u32 = 0x0651;
pub const SDL_CONTROLLERDEVICEADDED: u32 = 0x0653;

pub const SDL_WINDOWEVENT_RESIZED: u8 = 5;
pub const SDL_WINDOWEVENT_SIZE_CHANGED: u8 = 6;

// Scancodes
pub const SCANCODE_A: usize = 4;
pub const SCANCODE_C: usize = 6;
pub const SCANCODE_D: usize = 7;
pub const SCANCODE_E: usize = 8;
pub const SCANCODE_F: usize = 9;
pub const SCANCODE_H: usize = 11;
pub const SCANCODE_J: usize = 13;
pub const SCANCODE_L: usize = 15;
pub const SCANCODE_M: usize = 16;
pub const SCANCODE_P: usize = 19;
pub const SCANCODE_Q: usize = 20;
pub const SCANCODE_R: usize = 21;
pub const SCANCODE_S: usize = 22;
pub const SCANCODE_T: usize = 23;
pub const SCANCODE_V: usize = 25;
pub const SCANCODE_W: usize = 26;
pub const SCANCODE_X: usize = 27;
pub const SCANCODE_Y: usize = 28;
pub const SCANCODE_1: usize = 30;
pub const SCANCODE_2: usize = 31;
pub const SCANCODE_3: usize = 32;
pub const SCANCODE_4: usize = 33;
pub const SCANCODE_5: usize = 34;
pub const SCANCODE_RETURN: usize = 40;
pub const SCANCODE_ESCAPE: usize = 41;
pub const SCANCODE_BACKSPACE: usize = 42;
pub const SCANCODE_TAB: usize = 43;
pub const SCANCODE_SPACE: usize = 44;
pub const SCANCODE_LEFTBRACKET: usize = 47;
pub const SCANCODE_RIGHTBRACKET: usize = 48;
pub const SCANCODE_F1: usize = 58;
pub const SCANCODE_F2: usize = 59;
pub const SCANCODE_F5: usize = 62;
pub const SCANCODE_F9: usize = 66;
pub const SCANCODE_RIGHT: usize = 79;
pub const SCANCODE_LEFT: usize = 80;
pub const SCANCODE_DOWN: usize = 81;
pub const SCANCODE_UP: usize = 82;
pub const SCANCODE_LCTRL: usize = 224;
pub const SCANCODE_LSHIFT: usize = 225;
pub const SCANCODE_RCTRL: usize = 228;
pub const SCANCODE_RSHIFT: usize = 229;

/// Map an SDL2 USB-HID scancode + shift flag to a printable ASCII character for custom name entry
/// without requiring any extra SDL2 `dlsym` symbols on ARM64 Linux.
pub fn scancode_to_ascii(scancode: usize, shift: bool) -> Option<char> {
    match scancode {
        4..=29 => {
            let base = if shift { b'A' } else { b'a' };
            Some((base + (scancode as u8 - 4)) as char)
        }
        30..=38 => Some((b'1' + (scancode as u8 - 30)) as char),
        39 => Some('0'),
        44 => Some(' '),
        45 => Some(if shift { '_' } else { '-' }),
        52 => Some('\''),
        55 => Some('.'),
        _ => None,
    }
}

// GameController axes & buttons
pub const CONTROLLER_AXIS_LEFTX: c_int = 0;
pub const CONTROLLER_AXIS_LEFTY: c_int = 1;
pub const CONTROLLER_AXIS_RIGHTX: c_int = 2;
pub const CONTROLLER_AXIS_RIGHTY: c_int = 3;
pub const CONTROLLER_AXIS_TRIGGERLEFT: c_int = 4;
pub const CONTROLLER_AXIS_TRIGGERRIGHT: c_int = 5;

pub const CONTROLLER_BUTTON_A: c_int = 0;
pub const CONTROLLER_BUTTON_B: c_int = 1;
pub const CONTROLLER_BUTTON_X: c_int = 2;
pub const CONTROLLER_BUTTON_Y: c_int = 3;
pub const CONTROLLER_BUTTON_BACK: c_int = 4;
pub const CONTROLLER_BUTTON_START: c_int = 6;
pub const CONTROLLER_BUTTON_LEFTSTICK: c_int = 7;
pub const CONTROLLER_BUTTON_LEFTSHOULDER: c_int = 9;
pub const CONTROLLER_BUTTON_RIGHTSHOULDER: c_int = 10;
pub const CONTROLLER_BUTTON_DPAD_UP: c_int = 11;
pub const CONTROLLER_BUTTON_DPAD_DOWN: c_int = 12;
pub const CONTROLLER_BUTTON_DPAD_LEFT: c_int = 13;
pub const CONTROLLER_BUTTON_DPAD_RIGHT: c_int = 14;

#[repr(C, align(8))]
#[derive(Clone, Copy)]
pub struct SdlEventRaw {
    pub bytes: [u8; 64],
}

impl Default for SdlEventRaw {
    fn default() -> Self {
        Self { bytes: [0u8; 64] }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SdlEvent {
    Quit,
    WindowResized(i32, i32),
    KeyDown { scancode: usize, repeat: bool },
    KeyUp { scancode: usize },
    MouseMotion { xrel: i32, yrel: i32, state: u32 },
    MouseButtonDown { button: u8 },
    MouseButtonUp { button: u8 },
    ControllerButtonDown { button: u8 },
    ControllerAdded { index: i32 },
    Other,
}

impl SdlEventRaw {
    pub fn decode(&self) -> SdlEvent {
        let b = &self.bytes;
        let ty = u32::from_ne_bytes([b[0], b[1], b[2], b[3]]);
        match ty {
            SDL_QUIT => SdlEvent::Quit,
            SDL_WINDOWEVENT => {
                let ev = b[12];
                if ev == SDL_WINDOWEVENT_RESIZED || ev == SDL_WINDOWEVENT_SIZE_CHANGED {
                    let w = i32::from_ne_bytes([b[16], b[17], b[18], b[19]]);
                    let h = i32::from_ne_bytes([b[20], b[21], b[22], b[23]]);
                    SdlEvent::WindowResized(w, h)
                } else {
                    SdlEvent::Other
                }
            }
            SDL_KEYDOWN => {
                let repeat = b[13] != 0;
                let scancode = u32::from_ne_bytes([b[16], b[17], b[18], b[19]]) as usize;
                SdlEvent::KeyDown { scancode, repeat }
            }
            SDL_KEYUP => {
                let scancode = u32::from_ne_bytes([b[16], b[17], b[18], b[19]]) as usize;
                SdlEvent::KeyUp { scancode }
            }
            SDL_MOUSEMOTION => {
                let state = u32::from_ne_bytes([b[16], b[17], b[18], b[19]]);
                let xrel = i32::from_ne_bytes([b[28], b[29], b[30], b[31]]);
                let yrel = i32::from_ne_bytes([b[32], b[33], b[34], b[35]]);
                SdlEvent::MouseMotion { xrel, yrel, state }
            }
            SDL_MOUSEBUTTONDOWN => SdlEvent::MouseButtonDown { button: b[16] },
            SDL_MOUSEBUTTONUP => SdlEvent::MouseButtonUp { button: b[16] },
            SDL_CONTROLLERBUTTONDOWN => SdlEvent::ControllerButtonDown { button: b[12] },
            SDL_CONTROLLERDEVICEADDED => {
                let index = i32::from_ne_bytes([b[8], b[9], b[10], b[11]]);
                SdlEvent::ControllerAdded { index }
            }
            _ => SdlEvent::Other,
        }
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    extern "C" {
        pub fn SDL_Init(flags: u32) -> c_int;
        pub fn SDL_InitSubSystem(flags: u32) -> c_int;
        pub fn SDL_Quit();
        pub fn SDL_GetError() -> *const c_char;
        pub fn SDL_GL_SetAttribute(attr: c_int, value: c_int) -> c_int;
        pub fn SDL_CreateWindow(
            title: *const c_char,
            x: c_int,
            y: c_int,
            w: c_int,
            h: c_int,
            flags: u32,
        ) -> *mut c_void;
        pub fn SDL_DestroyWindow(window: *mut c_void);
        pub fn SDL_SetWindowTitle(window: *mut c_void, title: *const c_char);
        pub fn SDL_GL_CreateContext(window: *mut c_void) -> *mut c_void;
        pub fn SDL_GL_DeleteContext(context: *mut c_void);
        pub fn SDL_GL_MakeCurrent(window: *mut c_void, context: *mut c_void) -> c_int;
        pub fn SDL_GL_SetSwapInterval(interval: c_int) -> c_int;
        pub fn SDL_GL_SwapWindow(window: *mut c_void);
        pub fn SDL_GL_GetDrawableSize(window: *mut c_void, w: *mut c_int, h: *mut c_int);
        pub fn SDL_GL_GetProcAddress(proc_name: *const c_char) -> *const c_void;
        pub fn SDL_PollEvent(event: *mut SdlEventRaw) -> c_int;
        pub fn SDL_GetKeyboardState(numkeys: *mut c_int) -> *const u8;
        pub fn SDL_SetRelativeMouseMode(enabled: c_int) -> c_int;
        pub fn SDL_ShowCursor(toggle: c_int) -> c_int;
        pub fn SDL_GetPerformanceCounter() -> u64;
        pub fn SDL_GetPerformanceFrequency() -> u64;
        pub fn SDL_NumJoysticks() -> c_int;
        pub fn SDL_IsGameController(idx: c_int) -> c_int;
        pub fn SDL_GameControllerOpen(idx: c_int) -> *mut c_void;
        pub fn SDL_GameControllerClose(ctrl: *mut c_void);
        pub fn SDL_GameControllerGetAxis(ctrl: *mut c_void, axis: c_int) -> i16;
        pub fn SDL_GameControllerGetButton(ctrl: *mut c_void, button: c_int) -> u8;
        pub fn SDL_OpenAudioDevice(
            device: *const c_char,
            iscapture: c_int,
            desired: *const SdlAudioSpec,
            obtained: *mut SdlAudioSpec,
            allowed_changes: c_int,
        ) -> u32;
        pub fn SDL_PauseAudioDevice(dev: u32, pause_on: c_int);
        pub fn SDL_QueueAudio(dev: u32, data: *const c_void, len: u32) -> c_int;
        pub fn SDL_GetQueuedAudioSize(dev: u32) -> u32;
        pub fn SDL_ClearQueuedAudio(dev: u32);
        pub fn SDL_CloseAudioDevice(dev: u32);
    }
}

#[allow(non_snake_case)]
struct SdlTable {
    #[cfg(not(target_os = "macos"))]
    _lib_handle: *mut c_void,
    SDL_Init: unsafe extern "C" fn(u32) -> c_int,
    SDL_InitSubSystem: unsafe extern "C" fn(u32) -> c_int,
    SDL_Quit: unsafe extern "C" fn(),
    SDL_GetError: unsafe extern "C" fn() -> *const c_char,
    SDL_GL_SetAttribute: unsafe extern "C" fn(c_int, c_int) -> c_int,
    SDL_CreateWindow: unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void,
    SDL_DestroyWindow: unsafe extern "C" fn(*mut c_void),
    SDL_SetWindowTitle: unsafe extern "C" fn(*mut c_void, *const c_char),
    SDL_GL_CreateContext: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    SDL_GL_DeleteContext: unsafe extern "C" fn(*mut c_void),
    SDL_GL_MakeCurrent: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    SDL_GL_SetSwapInterval: unsafe extern "C" fn(c_int) -> c_int,
    SDL_GL_SwapWindow: unsafe extern "C" fn(*mut c_void),
    SDL_GL_GetDrawableSize: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int),
    SDL_GL_GetProcAddress: unsafe extern "C" fn(*const c_char) -> *const c_void,
    SDL_PollEvent: unsafe extern "C" fn(*mut SdlEventRaw) -> c_int,
    SDL_GetKeyboardState: unsafe extern "C" fn(*mut c_int) -> *const u8,
    SDL_SetRelativeMouseMode: unsafe extern "C" fn(c_int) -> c_int,
    #[allow(dead_code)]
    SDL_ShowCursor: unsafe extern "C" fn(c_int) -> c_int,
    SDL_GetPerformanceCounter: unsafe extern "C" fn() -> u64,
    SDL_GetPerformanceFrequency: unsafe extern "C" fn() -> u64,
    SDL_NumJoysticks: unsafe extern "C" fn() -> c_int,
    SDL_IsGameController: unsafe extern "C" fn(c_int) -> c_int,
    SDL_GameControllerOpen: unsafe extern "C" fn(c_int) -> *mut c_void,
    SDL_GameControllerClose: unsafe extern "C" fn(*mut c_void),
    SDL_GameControllerGetAxis: unsafe extern "C" fn(*mut c_void, c_int) -> i16,
    SDL_GameControllerGetButton: unsafe extern "C" fn(*mut c_void, c_int) -> u8,
    SDL_OpenAudioDevice: unsafe extern "C" fn(
        *const c_char,
        c_int,
        *const SdlAudioSpec,
        *mut SdlAudioSpec,
        c_int,
    ) -> u32,
    SDL_PauseAudioDevice: unsafe extern "C" fn(u32, c_int),
    SDL_QueueAudio: unsafe extern "C" fn(u32, *const c_void, u32) -> c_int,
    SDL_GetQueuedAudioSize: unsafe extern "C" fn(u32) -> u32,
    SDL_ClearQueuedAudio: unsafe extern "C" fn(u32),
    SDL_CloseAudioDevice: unsafe extern "C" fn(u32),
}

impl SdlTable {
    #[cfg(target_os = "macos")]
    fn load() -> Result<Self, String> {
        Ok(Self {
            SDL_Init: sys::SDL_Init,
            SDL_InitSubSystem: sys::SDL_InitSubSystem,
            SDL_Quit: sys::SDL_Quit,
            SDL_GetError: sys::SDL_GetError,
            SDL_GL_SetAttribute: sys::SDL_GL_SetAttribute,
            SDL_CreateWindow: sys::SDL_CreateWindow,
            SDL_DestroyWindow: sys::SDL_DestroyWindow,
            SDL_SetWindowTitle: sys::SDL_SetWindowTitle,
            SDL_GL_CreateContext: sys::SDL_GL_CreateContext,
            SDL_GL_DeleteContext: sys::SDL_GL_DeleteContext,
            SDL_GL_MakeCurrent: sys::SDL_GL_MakeCurrent,
            SDL_GL_SetSwapInterval: sys::SDL_GL_SetSwapInterval,
            SDL_GL_SwapWindow: sys::SDL_GL_SwapWindow,
            SDL_GL_GetDrawableSize: sys::SDL_GL_GetDrawableSize,
            SDL_GL_GetProcAddress: sys::SDL_GL_GetProcAddress,
            SDL_PollEvent: sys::SDL_PollEvent,
            SDL_GetKeyboardState: sys::SDL_GetKeyboardState,
            SDL_SetRelativeMouseMode: sys::SDL_SetRelativeMouseMode,
            SDL_ShowCursor: sys::SDL_ShowCursor,
            SDL_GetPerformanceCounter: sys::SDL_GetPerformanceCounter,
            SDL_GetPerformanceFrequency: sys::SDL_GetPerformanceFrequency,
            SDL_NumJoysticks: sys::SDL_NumJoysticks,
            SDL_IsGameController: sys::SDL_IsGameController,
            SDL_GameControllerOpen: sys::SDL_GameControllerOpen,
            SDL_GameControllerClose: sys::SDL_GameControllerClose,
            SDL_GameControllerGetAxis: sys::SDL_GameControllerGetAxis,
            SDL_GameControllerGetButton: sys::SDL_GameControllerGetButton,
            SDL_OpenAudioDevice: sys::SDL_OpenAudioDevice,
            SDL_PauseAudioDevice: sys::SDL_PauseAudioDevice,
            SDL_QueueAudio: sys::SDL_QueueAudio,
            SDL_GetQueuedAudioSize: sys::SDL_GetQueuedAudioSize,
            SDL_ClearQueuedAudio: sys::SDL_ClearQueuedAudio,
            SDL_CloseAudioDevice: sys::SDL_CloseAudioDevice,
        })
    }

    #[cfg(not(target_os = "macos"))]
    fn load() -> Result<Self, String> {
        unsafe {
            let candidates = [
                b"libSDL2-2.0.so.0\0".as_slice(),
                b"libSDL2.so\0".as_slice(),
            ];
            let mut handle = std::ptr::null_mut();
            for cand in candidates {
                handle = libc::dlopen(
                    cand.as_ptr() as *const c_char,
                    libc::RTLD_NOW | libc::RTLD_LOCAL,
                );
                if !handle.is_null() {
                    break;
                }
            }
            if handle.is_null() {
                let err = libc::dlerror();
                let msg = if err.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    CStr::from_ptr(err).to_string_lossy().into_owned()
                };
                return Err(format!("failed to dlopen libSDL2-2.0.so.0: {msg}"));
            }

            macro_rules! sym {
                ($name:ident, $ty:ty) => {{
                    let cname = concat!(stringify!($name), "\0");
                    let p = libc::dlsym(handle, cname.as_ptr() as *const c_char);
                    if p.is_null() {
                        return Err(format!("missing SDL2 symbol {}", stringify!($name)));
                    }
                    std::mem::transmute::<*mut c_void, $ty>(p)
                }};
            }

            Ok(Self {
                _lib_handle: handle,
                SDL_Init: sym!(SDL_Init, unsafe extern "C" fn(u32) -> c_int),
                SDL_InitSubSystem: sym!(SDL_InitSubSystem, unsafe extern "C" fn(u32) -> c_int),
                SDL_Quit: sym!(SDL_Quit, unsafe extern "C" fn()),
                SDL_GetError: sym!(SDL_GetError, unsafe extern "C" fn() -> *const c_char),
                SDL_GL_SetAttribute: sym!(SDL_GL_SetAttribute, unsafe extern "C" fn(c_int, c_int) -> c_int),
                SDL_CreateWindow: sym!(
                    SDL_CreateWindow,
                    unsafe extern "C" fn(*const c_char, c_int, c_int, c_int, c_int, u32) -> *mut c_void
                ),
                SDL_DestroyWindow: sym!(SDL_DestroyWindow, unsafe extern "C" fn(*mut c_void)),
                SDL_SetWindowTitle: sym!(SDL_SetWindowTitle, unsafe extern "C" fn(*mut c_void, *const c_char)),
                SDL_GL_CreateContext: sym!(SDL_GL_CreateContext, unsafe extern "C" fn(*mut c_void) -> *mut c_void),
                SDL_GL_DeleteContext: sym!(SDL_GL_DeleteContext, unsafe extern "C" fn(*mut c_void)),
                SDL_GL_MakeCurrent: sym!(SDL_GL_MakeCurrent, unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int),
                SDL_GL_SetSwapInterval: sym!(SDL_GL_SetSwapInterval, unsafe extern "C" fn(c_int) -> c_int),
                SDL_GL_SwapWindow: sym!(SDL_GL_SwapWindow, unsafe extern "C" fn(*mut c_void)),
                SDL_GL_GetDrawableSize: sym!(
                    SDL_GL_GetDrawableSize,
                    unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int)
                ),
                SDL_GL_GetProcAddress: sym!(
                    SDL_GL_GetProcAddress,
                    unsafe extern "C" fn(*const c_char) -> *const c_void
                ),
                SDL_PollEvent: sym!(SDL_PollEvent, unsafe extern "C" fn(*mut SdlEventRaw) -> c_int),
                SDL_GetKeyboardState: sym!(SDL_GetKeyboardState, unsafe extern "C" fn(*mut c_int) -> *const u8),
                SDL_SetRelativeMouseMode: sym!(SDL_SetRelativeMouseMode, unsafe extern "C" fn(c_int) -> c_int),
                SDL_ShowCursor: sym!(SDL_ShowCursor, unsafe extern "C" fn(c_int) -> c_int),
                SDL_GetPerformanceCounter: sym!(SDL_GetPerformanceCounter, unsafe extern "C" fn() -> u64),
                SDL_GetPerformanceFrequency: sym!(SDL_GetPerformanceFrequency, unsafe extern "C" fn() -> u64),
                SDL_NumJoysticks: sym!(SDL_NumJoysticks, unsafe extern "C" fn() -> c_int),
                SDL_IsGameController: sym!(SDL_IsGameController, unsafe extern "C" fn(c_int) -> c_int),
                SDL_GameControllerOpen: sym!(SDL_GameControllerOpen, unsafe extern "C" fn(c_int) -> *mut c_void),
                SDL_GameControllerClose: sym!(SDL_GameControllerClose, unsafe extern "C" fn(*mut c_void)),
                SDL_GameControllerGetAxis: sym!(
                    SDL_GameControllerGetAxis,
                    unsafe extern "C" fn(*mut c_void, c_int) -> i16
                ),
                SDL_GameControllerGetButton: sym!(
                    SDL_GameControllerGetButton,
                    unsafe extern "C" fn(*mut c_void, c_int) -> u8
                ),
                SDL_OpenAudioDevice: sym!(
                    SDL_OpenAudioDevice,
                    unsafe extern "C" fn(*const c_char, c_int, *const SdlAudioSpec, *mut SdlAudioSpec, c_int) -> u32
                ),
                SDL_PauseAudioDevice: sym!(SDL_PauseAudioDevice, unsafe extern "C" fn(u32, c_int)),
                SDL_QueueAudio: sym!(SDL_QueueAudio, unsafe extern "C" fn(u32, *const c_void, u32) -> c_int),
                SDL_GetQueuedAudioSize: sym!(SDL_GetQueuedAudioSize, unsafe extern "C" fn(u32) -> u32),
                SDL_ClearQueuedAudio: sym!(SDL_ClearQueuedAudio, unsafe extern "C" fn(u32)),
                SDL_CloseAudioDevice: sym!(SDL_CloseAudioDevice, unsafe extern "C" fn(u32)),
            })
        }
    }
}

pub struct SdlWindow {
    sdl: SdlTable,
    window: *mut c_void,
    gl_ctx: *mut c_void,
    controllers: Vec<*mut c_void>,
}

impl SdlWindow {
    pub fn create(title: &str, width: i32, height: i32, hidden: bool) -> Result<Self, String> {
        let sdl = SdlTable::load()?;
        unsafe {
            if (sdl.SDL_Init)(SDL_INIT_VIDEO | SDL_INIT_GAMECONTROLLER) != 0 {
                return Err(format!("SDL_Init failed: {}", get_error(&sdl)));
            }

            #[cfg(target_os = "macos")]
            {
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_MINOR_VERSION, 3);
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_CORE);
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_FLAGS, SDL_GL_CONTEXT_FORWARD_COMPATIBLE_FLAG);
            }
            #[cfg(not(target_os = "macos"))]
            {
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_MINOR_VERSION, 0);
                (sdl.SDL_GL_SetAttribute)(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
            }

            (sdl.SDL_GL_SetAttribute)(SDL_GL_RED_SIZE, 8);
            (sdl.SDL_GL_SetAttribute)(SDL_GL_GREEN_SIZE, 8);
            (sdl.SDL_GL_SetAttribute)(SDL_GL_BLUE_SIZE, 8);
            (sdl.SDL_GL_SetAttribute)(SDL_GL_ALPHA_SIZE, 8);
            (sdl.SDL_GL_SetAttribute)(SDL_GL_DEPTH_SIZE, 24);
            (sdl.SDL_GL_SetAttribute)(SDL_GL_DOUBLEBUFFER, 1);

            let c_title = CString::new(title).unwrap_or_else(|_| CString::new("openbryo").unwrap());
            let mut flags = SDL_WINDOW_OPENGL | SDL_WINDOW_RESIZABLE | SDL_WINDOW_ALLOW_HIGHDPI;
            if hidden {
                flags |= SDL_WINDOW_HIDDEN;
            } else {
                flags |= SDL_WINDOW_SHOWN;
            }

            let window = (sdl.SDL_CreateWindow)(
                c_title.as_ptr(),
                SDL_WINDOWPOS_CENTERED,
                SDL_WINDOWPOS_CENTERED,
                width,
                height,
                flags,
            );
            if window.is_null() {
                let err = get_error(&sdl);
                (sdl.SDL_Quit)();
                return Err(format!("SDL_CreateWindow failed: {err}"));
            }

            let gl_ctx = (sdl.SDL_GL_CreateContext)(window);
            if gl_ctx.is_null() {
                let err = get_error(&sdl);
                (sdl.SDL_DestroyWindow)(window);
                (sdl.SDL_Quit)();
                return Err(format!("SDL_GL_CreateContext failed: {err}"));
            }
            (sdl.SDL_GL_MakeCurrent)(window, gl_ctx);
            let _ = (sdl.SDL_GL_SetSwapInterval)(1);
            // Hide the DRM/KMS hardware mouse cursor on Linux handhelds.
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (sdl.SDL_ShowCursor)(0);
            }

            let mut me = Self {
                sdl,
                window,
                gl_ctx,
                controllers: Vec::new(),
            };
            me.scan_controllers();
            Ok(me)
        }
    }

    pub fn scan_controllers(&mut self) {
        unsafe {
            let n = (self.sdl.SDL_NumJoysticks)();
            for i in 0..n {
                if (self.sdl.SDL_IsGameController)(i) != 0 {
                    let ctrl = (self.sdl.SDL_GameControllerOpen)(i);
                    if !ctrl.is_null() && !self.controllers.contains(&ctrl) {
                        self.controllers.push(ctrl);
                    }
                }
            }
        }
    }

    pub fn open_controller(&mut self, index: i32) {
        unsafe {
            if (self.sdl.SDL_IsGameController)(index) != 0 {
                let ctrl = (self.sdl.SDL_GameControllerOpen)(index);
                if !ctrl.is_null() && !self.controllers.contains(&ctrl) {
                    self.controllers.push(ctrl);
                }
            }
        }
    }

    pub fn gl_get_proc_address(&self, name: &str) -> *const c_void {
        let cname = CString::new(name).expect("valid GL proc name");
        unsafe { (self.sdl.SDL_GL_GetProcAddress)(cname.as_ptr()) }
    }

    pub fn drawable_size(&self) -> (i32, i32) {
        let mut w = 0;
        let mut h = 0;
        unsafe {
            (self.sdl.SDL_GL_GetDrawableSize)(self.window, &mut w, &mut h);
        }
        (w.max(1), h.max(1))
    }

    pub fn set_title(&self, title: &str) {
        if let Ok(c) = CString::new(title) {
            unsafe {
                (self.sdl.SDL_SetWindowTitle)(self.window, c.as_ptr());
            }
        }
    }

    pub fn set_relative_mouse(&self, enabled: bool) {
        unsafe {
            let _ = (self.sdl.SDL_SetRelativeMouseMode)(if enabled { 1 } else { 0 });
        }
    }

    pub fn swap(&self) {
        unsafe {
            (self.sdl.SDL_GL_SwapWindow)(self.window);
        }
    }

    pub fn poll_event(&self) -> Option<SdlEvent> {
        let mut raw = SdlEventRaw::default();
        let has = unsafe { (self.sdl.SDL_PollEvent)(&mut raw) };
        if has != 0 {
            Some(raw.decode())
        } else {
            None
        }
    }

    pub fn key_down(&self, scancode: usize) -> bool {
        let mut num = 0;
        unsafe {
            let ptr = (self.sdl.SDL_GetKeyboardState)(&mut num);
            if ptr.is_null() || scancode >= num as usize {
                return false;
            }
            *ptr.add(scancode) != 0
        }
    }

    pub fn controller_axis(&self, axis: c_int) -> f32 {
        let mut best = 0.0f32;
        unsafe {
            for &ctrl in &self.controllers {
                let raw = (self.sdl.SDL_GameControllerGetAxis)(ctrl, axis) as f32 / 32767.0;
                if raw.abs() > best.abs() {
                    best = raw;
                }
            }
        }
        if best.abs() < 0.15 {
            0.0
        } else {
            best.clamp(-1.0, 1.0)
        }
    }

    /// Read analog trigger axis (`CONTROLLER_AXIS_TRIGGERLEFT` / `TRIGGERRIGHT`) normalized to `0.0..=1.0`.
    pub fn controller_trigger(&self, axis: c_int) -> f32 {
        let mut best = 0.0f32;
        unsafe {
            for &ctrl in &self.controllers {
                let raw = ((self.sdl.SDL_GameControllerGetAxis)(ctrl, axis) as f32 / 32767.0).max(0.0);
                if raw > best {
                    best = raw;
                }
            }
        }
        if best < 0.15 {
            0.0
        } else {
            best.clamp(0.0, 1.0)
        }
    }

    pub fn controller_button(&self, button: c_int) -> bool {
        unsafe {
            for &ctrl in &self.controllers {
                if (self.sdl.SDL_GameControllerGetButton)(ctrl, button) != 0 {
                    return true;
                }
            }
        }
        false
    }

    pub fn now_seconds(&self) -> f64 {
        unsafe {
            let cnt = (self.sdl.SDL_GetPerformanceCounter)() as f64;
            let freq = (self.sdl.SDL_GetPerformanceFrequency)().max(1) as f64;
            cnt / freq
        }
    }

    /// Initialize SDL audio subsystem and open a 44.1 kHz stereo S16 output device.
    /// Returns `None` gracefully if no audio backend is available.
    pub fn open_audio_device(&self, freq: i32, channels: u8, samples: u16) -> Option<u32> {
        unsafe {
            if (self.sdl.SDL_InitSubSystem)(SDL_INIT_AUDIO) != 0 {
                return None;
            }
            let desired = SdlAudioSpec {
                freq,
                format: AUDIO_S16LSB,
                channels,
                samples,
                ..Default::default()
            };
            let mut obtained = SdlAudioSpec::default();
            let dev = (self.sdl.SDL_OpenAudioDevice)(
                std::ptr::null(),
                0,
                &desired,
                &mut obtained,
                0, // let SDL resample if hardware differs so we always feed exact desired format
            );
            if dev == 0 {
                return None;
            }
            (self.sdl.SDL_PauseAudioDevice)(dev, 0);
            Some(dev)
        }
    }

    pub fn queue_audio(&self, dev: u32, pcm_i16: &[i16]) {
        if dev == 0 || pcm_i16.is_empty() {
            return;
        }
        unsafe {
            let _ = (self.sdl.SDL_QueueAudio)(
                dev,
                pcm_i16.as_ptr() as *const c_void,
                (pcm_i16.len() * std::mem::size_of::<i16>()) as u32,
            );
        }
    }

    pub fn queued_audio_bytes(&self, dev: u32) -> u32 {
        if dev == 0 {
            return 0;
        }
        unsafe { (self.sdl.SDL_GetQueuedAudioSize)(dev) }
    }

    pub fn clear_queued_audio(&self, dev: u32) {
        if dev != 0 {
            unsafe {
                (self.sdl.SDL_ClearQueuedAudio)(dev);
            }
        }
    }

    pub fn close_audio_device(&self, dev: u32) {
        if dev != 0 {
            unsafe {
                (self.sdl.SDL_CloseAudioDevice)(dev);
            }
        }
    }
}

impl Drop for SdlWindow {
    fn drop(&mut self) {
        unsafe {
            for ctrl in self.controllers.drain(..) {
                (self.sdl.SDL_GameControllerClose)(ctrl);
            }
            if !self.gl_ctx.is_null() {
                (self.sdl.SDL_GL_DeleteContext)(self.gl_ctx);
            }
            if !self.window.is_null() {
                (self.sdl.SDL_DestroyWindow)(self.window);
            }
            (self.sdl.SDL_Quit)();
        }
    }
}

unsafe fn get_error(sdl: &SdlTable) -> String {
    let p = (sdl.SDL_GetError)();
    if p.is_null() {
        "unknown SDL error".to_string()
    } else {
        CStr::from_ptr(p).to_string_lossy().into_owned()
    }
}
