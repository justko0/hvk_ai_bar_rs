use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    },
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};
pub fn current() -> isize {
    unsafe { GetForegroundWindow() }
}
pub fn app(h: isize) -> Option<String> {
    unsafe {
        let mut id = 0;
        GetWindowThreadProcessId(h, &mut id);
        if id == 0 || id == std::process::id() {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if p == 0 {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = 1024u32;
        let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(p);
        if ok == 0 {
            return None;
        }
        Some(
            String::from_utf16_lossy(&buf[..len as usize])
                .rsplit('\\')
                .next()?
                .to_lowercase(),
        )
    }
}
pub fn allowed(h: isize, exclude: &str) -> bool {
    app(h).is_some_and(|s| {
        !exclude
            .split(';')
            .any(|item| item.trim().eq_ignore_ascii_case(&s))
    })
}

pub fn browser(name: &str) -> bool {
    matches!(
        name,
        "chrome.exe"
            | "msedge.exe"
            | "firefox.exe"
            | "brave.exe"
            | "opera.exe"
            | "vivaldi.exe"
            | "browser.exe"
            | "zen.exe"
    )
}
// Keep only an in-process fingerprint. A changed browser title invalidates context.
pub fn page(h: isize) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut buf = [0u16; 512];
    let n = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW(h, buf.as_mut_ptr(), 512)
    };
    if n <= 0 {
        return 0;
    }
    let mut hash = DefaultHasher::new();
    buf[..n as usize].hash(&mut hash);
    hash.finish()
}
pub fn excluded(name: &str, list: &str) -> bool {
    list.split(';').any(|v| v.trim().eq_ignore_ascii_case(name))
}
#[test]
fn exclusions() {
    assert!(excluded("chrome.exe", "notepad.exe; CHROME.EXE"));
    assert!(!excluded("chrome.exe", "mychrome.exe"));
    assert!(browser("msedge.exe"));
}
