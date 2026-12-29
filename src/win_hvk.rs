use std::collections::HashMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, RECT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, GetKeyboardLayout, MapVirtualKeyExW, SendInput, ToUnicodeEx,
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VK_BACK,
    VK_CAPITAL, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible,
};

use crate::text::Lang;

pub const INJECT_MAGIC: usize = 0x4856_4B41; // "HVKA"
const HVK_NAMES: &[&str] = &["hvk.exe", "hotvirtualkeyboard.exe", "hvk32.exe"];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct WinRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WinRect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }
    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn get_active_language() -> Lang {
    unsafe {
        let hwnd = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        let hkl = GetKeyboardLayout(tid);
        if ((hkl as usize) & 0xFFFF) == 0x0422 {
            Lang::Uk
        } else {
            Lang::En
        }
    }
}

pub fn get_window_rect(hwnd: HWND) -> Option<WinRect> {
    if hwnd == 0 {
        return None;
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        if IsWindow(hwnd) == 0 || IsWindowVisible(hwnd) == 0 {
            return None;
        }
        if GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
    }
    Some(WinRect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    })
}

fn pid_is_hvk(pid: u32) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<u32, (bool, Instant)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let now = Instant::now();
    if let Ok(map) = cache.lock() {
        if let Some(&(ok, ts)) = map.get(&pid) {
            if now.duration_since(ts) < Duration::from_secs(60) {
                return ok;
            }
        }
    }
    let mut is_hvk = false;
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h != 0 {
            let mut buf = vec![0u16; 512];
            let mut len = buf.len() as u32;
            if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0 {
                let path_os = OsString::from_wide(&buf[..len as usize]);
                if let Some(name) = Path::new(&path_os).file_name().and_then(|n| n.to_str()) {
                    let lower = name.to_ascii_lowercase();
                    is_hvk = HVK_NAMES.contains(&lower.as_str())
                        || (lower.contains("hvk") && !lower.contains("svc"));
                }
            }
            CloseHandle(h);
        }
    }
    if let Ok(mut map) = cache.lock() {
        map.insert(pid, (is_hvk, now));
    }
    is_hvk
}

struct EnumState {
    hwnd: HWND,
    rect: WinRect,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let st = &mut *(lparam as *mut EnumState);
    if st.hwnd != 0 || IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == std::process::id() || !pid_is_hvk(pid) {
        return 1;
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if GetWindowRect(hwnd, &mut r) != 0 {
        let wr = WinRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        if wr.width() > 200 && wr.height() > 80 {
            st.hwnd = hwnd;
            st.rect = wr;
            return 0;
        }
    }
    1
}

pub fn find_hvk_window() -> Option<(HWND, WinRect)> {
    let mut st = EnumState {
        hwnd: 0,
        rect: WinRect::default(),
    };
    unsafe {
        EnumWindows(Some(enum_windows_cb), &mut st as *mut EnumState as LPARAM);
    }
    if st.hwnd != 0 {
        Some((st.hwnd, st.rect))
    } else {
        None
    }
}

pub fn extract_char_from_vk(vk: u32, scan_code: u32, altgr: bool) -> Option<char> {
    unsafe {
        let hwnd = GetForegroundWindow();
        let tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        let hkl = GetKeyboardLayout(tid);
        let sc = if scan_code != 0 {
            scan_code
        } else {
            MapVirtualKeyExW(vk, 0, hkl)
        };
        let mut state = [0u8; 256];
        if GetAsyncKeyState(VK_SHIFT as i32) < 0 {
            state[VK_SHIFT as usize] = 0x80;
        }
        if (GetKeyState(VK_CAPITAL as i32) & 1) != 0 {
            state[VK_CAPITAL as usize] = 0x01;
        }
        if altgr {
            state[VK_CONTROL as usize] = 0x80;
            state[VK_MENU as usize] = 0x80;
        }
        let mut buf = [0u16; 8];
        // Прапорець 4: не змінювати стан мертвих клавіш у системі
        let res = ToUnicodeEx(
            vk,
            sc,
            state.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as i32,
            4,
            hkl,
        );
        if res == 1 {
            char::from_u32(buf[0] as u32).filter(|&c| c as u32 >= 32)
        } else {
            None
        }
    }
}

fn vk_input(vk: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECT_MAGIC,
            },
        },
    }
}

fn unicode_input(unit: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | flags,
                time: 0,
                dwExtraInfo: INJECT_MAGIC,
            },
        },
    }
}

pub fn paste_text_instantly(text: &str, backspace_count: usize) -> bool {
    let mut events = Vec::with_capacity(backspace_count * 2 + text.len() * 4);
    for _ in 0..backspace_count {
        events.push(vk_input(VK_BACK, 0));
        events.push(vk_input(VK_BACK, KEYEVENTF_KEYUP));
    }
    let mut u16_buf = [0u16; 2];
    for ch in text.chars() {
        for &unit in ch.encode_utf16(&mut u16_buf).iter() {
            events.push(unicode_input(unit, 0));
            events.push(unicode_input(unit, KEYEVENTF_KEYUP));
        }
    }
    if !events.is_empty() {
        unsafe {
            return SendInput(
                events.len() as u32,
                events.as_ptr(),
                size_of::<INPUT>() as i32,
            ) == events.len() as u32;
        }
    }
    true
}

// The hook's sole edit must be ordered with the triggering keystroke.
// Use a fixed six-event batch instead of allocation or a worker round-trip.
pub fn replace_auto_space_with_punctuation(ch: char) -> bool {
    if !matches!(ch, '.' | '!' | '?' | ',' | ';' | ':') {
        return false;
    }
    let events = [
        vk_input(VK_BACK, 0),
        vk_input(VK_BACK, KEYEVENTF_KEYUP),
        unicode_input(ch as u16, 0),
        unicode_input(ch as u16, KEYEVENTF_KEYUP),
        unicode_input(b' ' as u16, 0),
        unicode_input(b' ' as u16, KEYEVENTF_KEYUP),
    ];
    unsafe { SendInput(events.len() as u32, events.as_ptr(), size_of::<INPUT>() as i32) == 6 }
}

pub fn send_enter() -> bool {
    let events = [vk_input(0x0d, 0), vk_input(0x0d, KEYEVENTF_KEYUP)];
    unsafe { SendInput(2, events.as_ptr(), size_of::<INPUT>() as i32) == 2 }
}
