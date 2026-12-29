#[path = "settings.rs"]
mod settings;
use crate::{focus, privacy};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetLayeredWindowAttributes, LWA_ALPHA, WS_EX_LAYERED,
};

use crate::voice;
use std::collections::HashSet;
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SelectObject, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DT_CENTER, DT_END_ELLIPSIS, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD, HBRUSH, HDC,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE,
    VK_DOWN, VK_END, VK_ESCAPE, VK_HOME, VK_LCONTROL, VK_LEFT, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PACKET, VK_PRIOR, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT,
    VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, KillTimer,
    LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, SetWindowsHookExW, ShowWindow, TrackPopupMenu,
    TranslateMessage, UnhookWindowsHookEx, CS_HREDRAW, CS_VREDRAW, HHOOK, HWND_TOPMOST, IDC_ARROW,
    IDC_HAND, IDYES, KBDLLHOOKSTRUCT, MB_ICONQUESTION, MB_YESNO, MF_STRING, MSG, MSLLHOOKSTRUCT,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NULL,
    WM_PAINT, WM_RBUTTONDOWN, WM_SETCURSOR, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::ai::AiClient;
use crate::config::{self, Config};
use crate::dict_dl;
use crate::predictor::{self, SwiftPredictor};
use crate::text::{cap_first, clean_token, is_mid_punct, is_sent_end, is_word_char, Lang, BOS};
use crate::voice::VoiceRecorder;
use crate::win_hvk::{
    self, extract_char_from_vk, find_hvk_window, get_active_language, get_window_rect,
    paste_text_instantly, wide, WinRect, INJECT_MAGIC,
};

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

const BG_COLOR: u32 = rgb(0x1E, 0x1E, 0x1E);
const LANG_BG: u32 = rgb(0x25, 0x25, 0x26);
const BTN_BG: u32 = rgb(0x2D, 0x2D, 0x30);
const BTN_CENTER_BG: u32 = rgb(0x36, 0x36, 0x3A);
const BTN_HOVER: u32 = rgb(0x3E, 0x3E, 0x42);
const CLOSE_HOVER: u32 = rgb(0xC4, 0x2B, 0x1C);
const TEXT_COLOR: u32 = rgb(0xF3, 0xF3, 0xF3);
const MUTED_TEXT: u32 = rgb(0xAA, 0xAA, 0xAA);
const ACCENT_COLOR: u32 = rgb(0x4F, 0xC3, 0xF7);
const AI_COLOR: u32 = rgb(0xC7, 0x92, 0xEA);
const PAUSE_COLOR: u32 = rgb(0xFF, 0x8A, 0x80);

const WM_APP_UPDATE: u32 = WM_APP + 1;
const WM_APP_REPOS: u32 = WM_APP + 2;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_NOACTIVATE: isize = 3;
const LLKHF_INJECTED: u32 = 0x10;
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const EVENT_OBJECT_LOCATIONCHANGE: u32 = 0x800B;
const WINEVENT_OUTOFCONTEXT: u32 = 0;
const WINEVENT_SKIPOWNPROCESS: u32 = 2;

const TIMER_TRACK_ID: usize = 1;
const CONTEXT_LIMIT: usize = 30;

// Окремі біти для L/R модифікаторів, щоб відпускання одного не скидало інший
const MOD_LCTRL: u8 = 1;
const MOD_RCTRL: u8 = 2;
const MOD_LALT: u8 = 4;
const MOD_ALTGR: u8 = 8;
const MOD_LWIN: u8 = 16;
const MOD_RWIN: u8 = 32;
const MOD_SHORTCUT_MASK: u8 = MOD_LCTRL | MOD_RCTRL | MOD_LALT | MOD_LWIN | MOD_RWIN;

const MENU_DOWNLOAD: u32 = 1001;
const MENU_AUTOSTART: u32 = 1002;
const WM_PANEL_COMMAND: u32 = WM_APP + 8;
const WM_VOICE_STOP: u32 = WM_APP + 9;
const MENU_RESET_MEM: u32 = 1004;
const MENU_OPEN_CFG: u32 = 1005;
const MENU_RELOAD: u32 = 1006;
const EXPORT: u32 = 1011;
const IMPORT: u32 = 1012;
const CHAT: u32 = 1013;
const FOLDER: u32 = 1014;
const GEMINI: u32 = 1015;
const MENU_PROFILE: u32 = 1016;
const MENU_STATS: u32 = 1017;
const MENU_BAN_WORD: u32 = 1018;

fn transfer_memory(
    db: &std::path::Path,
    dir: &std::path::Path,
    action: u32,
) -> Result<String, Box<dyn std::error::Error>> {
    use rusqlite::params;
    use std::collections::HashMap;
    use std::fs;
    type Feedback = Vec<(String, f64, i64)>;
    type Memory = (Vec<(String, i64)>, Vec<(String, String, i64)>);
    let mut conn = rusqlite::Connection::open(db)?;
    predictor::init_schema(&conn)?;
    predictor::recover(&mut conn, db)?;
    if action == EXPORT {
        let mut w = conn.prepare("SELECT word,freq FROM user_words")?;
        let mut n = conn.prepare("SELECT ctx,next,freq FROM ngrams")?;
        let snapshot: Memory = (
            w.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?,
            n.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
        );
        let mut q = conn.prepare("SELECT k,v,d FROM feedback")?;
        let feedback: Feedback = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let name = if db.ends_with("hvk_work.db") {
            "memory-work.json"
        } else {
            "memory.json"
        }
        .to_string();
        let dest = dir.join(&name);
        let tmp = dir.join(format!("memory-{stamp}.tmp"));
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut out = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut out, &(snapshot.0, snapshot.1, feedback))?;
        std::io::Write::flush(&mut out)?;
        out.get_ref().sync_all()?;
        drop(out);
        if fs::metadata(&tmp)?.len() > 64 * 1024 * 1024 {
            fs::remove_file(&tmp)?;
            return Err("Експорт перевищує 64 МБ. Використай резервну копію SQLite".into());
        }
        if dest.exists() {
            fs::copy(&dest, dir.join(format!("memory-{stamp}.json")))?;
        }
        fs::rename(tmp, dest)?;
        return Ok(name);
    }
    let chat = action == CHAT;
    let input = dir.join(if chat {
        "dialog.txt"
    } else if db.ends_with("hvk_work.db") {
        "memory-work.json"
    } else {
        "memory.json"
    });
    if fs::metadata(&input)?.len() > 64 * 1024 * 1024 {
        return Err("Файл більший за 64 МБ".into());
    }
    let raw = fs::read_to_string(input)?;
    let data = raw.trim_start_matches('\u{feff}');
    let mut feedback = Feedback::new();
    let (words, pairs): Memory = if chat {
        let mut lines = data.lines();
        let author = lines.next().unwrap_or("").trim();
        if author.is_empty() || author.contains(':') {
            return Err("Перший рядок — твоє ім’я".into());
        }
        let mut counts = HashMap::<String, i64>::new();
        let mut links = HashMap::<(String, String), i64>::new();
        for line in lines {
            let Some((who, message)) = line.split_once(':') else {
                continue;
            };
            if who.trim() != author {
                continue;
            }
            for sentence in message.split(['.', '!', '?']) {
                let mut hist = Vec::<String>::new();
                for token in sentence.split_whitespace() {
                    if token.contains('@')
                        || token.contains('/')
                        || token.chars().any(|c| c.is_numeric())
                    {
                        hist.clear();
                        continue;
                    }
                    let word = clean_token(token);
                    if !crate::text::valid_len(&word) || word == BOS {
                        hist.clear();
                        continue;
                    }
                    *counts.entry(word.clone()).or_default() += 1;
                    for n in 1..=hist.len() {
                        let ctx = hist[hist.len() - n..].join(" ");
                        *links.entry((ctx.clone(), word.clone())).or_default() +=
                            predictor::NG_USER_INC;
                        *links.entry((format!("@{ctx}"), word.clone())).or_default() += 1;
                    }
                    if hist.len() == 5 {
                        hist.remove(0);
                    }
                    hist.push(word);
                }
            }
        }
        if counts.is_empty() {
            return Err("Немає реплік вибраного автора".into());
        }
        (
            counts.into_iter().collect(),
            links.into_iter().map(|((c, w), f)| (c, w, f)).collect(),
        )
    } else if let Ok((w, n, f)) =
        serde_json::from_str::<(Vec<(String, i64)>, Vec<(String, String, i64)>, Feedback)>(data)
    {
        feedback = f;
        (w, n)
    } else {
        serde_json::from_str(data)?
    };
    let tx = conn.transaction()?;
    let valid = |w: &str| w != BOS && crate::text::valid_len(w) && clean_token(w) == w;
    let size = words.len();
    for (w, f) in words {
        if !valid(&w) || !(1..=1_000_000_000).contains(&f) {
            return Err("Некоректний словник".into());
        }
        let freq = if chat {
            let current: i64 = tx.query_row(
                "SELECT COALESCE(MAX(freq),0) FROM user_words WHERE word=?1",
                [&w],
                |r| r.get(0),
            )?;
            current + f * 40
        } else {
            f
        };
        tx.execute("INSERT INTO user_words VALUES (?1,?2) ON CONFLICT(word) DO UPDATE SET freq=MAX(freq,excluded.freq)",params![w,freq])?;
    }
    for (ctx, w, f) in pairs {
        let context = ctx.trim_start_matches('@');
        if !valid(&w)
            || !(1..=1_000_000_000).contains(&f)
            || context.split(' ').count() > 5
            || !context.split(' ').all(|s| s == BOS || valid(s))
        {
            return Err("Некоректна фраза".into());
        }
        tx.execute("INSERT INTO ngrams(ctx,next,freq) VALUES (?1,?2,?3) ON CONFLICT(ctx,next) DO UPDATE SET freq=CASE WHEN ?4 THEN freq+excluded.freq ELSE MAX(freq,excluded.freq) END",params![ctx,w,f,chat])?;
    }
    for (k, v, d) in feedback {
        if k.len() > 512 || !v.is_finite() || v.abs() > 1e12 || !(0..=1000000).contains(&d) {
            return Err("Некоректні дані моделі".into());
        }
        tx.execute("INSERT INTO feedback VALUES (?1,?2,?3) ON CONFLICT(k) DO UPDATE SET v=excluded.v,d=excluded.d WHERE excluded.d>feedback.d",params![k,v,d])?;
    }
    tx.commit()?;
    Ok(format!("Імпортовано слів: {size}"))
}

#[test]
fn dialog_roundtrip() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("hvk-chat-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let db = dir.join("first.db");
    fs::write(
        dir.join("dialog.txt"),
        "Я\nЯ: Привіт як ти?\nДруг: чужий текст\nЯ: привіт як ти",
    )
    .unwrap();
    transfer_memory(&db, &dir, CHAT).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("INSERT INTO feedback VALUES ('net:1',0.12,20500)", [])
        .unwrap();
    let name = transfer_memory(&db, &dir, EXPORT).unwrap();
    assert_eq!(name, "memory.json");
    let work = dir.join("hvk_work.db");
    assert_eq!(
        transfer_memory(&work, &dir, EXPORT).unwrap(),
        "memory-work.json"
    );
    assert!(!fs::read_to_string(dir.join("memory-work.json"))
        .unwrap()
        .contains("привіт"));
    let raw = fs::read_to_string(dir.join(&name)).unwrap();
    assert!(!raw.contains("чужий"));
    assert!(raw.contains("@привіт як"));
    fs::write(dir.join("memory.json"), raw).unwrap();
    let db2 = dir.join("second.db");
    for _ in 0..2 {
        transfer_memory(&db2, &dir, IMPORT).unwrap();
    }
    let c = rusqlite::Connection::open(db2).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT freq FROM ngrams WHERE ctx='@привіт як' AND next='ти'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
    let weight: f64 = c
        .query_row("SELECT v FROM feedback WHERE k='net:1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(weight, 0.12);
    drop(c);
    for file in [
        "memory-work.json",
        "hvk_work.db",
        "first.db",
        "second.db",
        "dialog.txt",
        &name,
    ] {
        fs::remove_file(dir.join(file)).unwrap();
    }
    let _ = fs::remove_dir(dir);
}

enum InputEvent {
    Char(char),
    Backspace,
    Space,
    Enter,
    Nav,
    Shortcut,
    ResetHistory,
    Incognito,
    Window(isize),
    ClickSuggestion(usize),
    BanWord(String),
    ToggleProfile,
    RestoreWords,
    ShowStats(Sender<String>),
    Apply(Config),
    ToggleLearn,

    ToggleGemini,
    SwapPredictor(Box<SwiftPredictor>, Config),
    ResetMemory(Sender<Result<(), String>>),
    Transfer(u32),
    Quit,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    Sug(usize),
    Mic,
    Learn,
    Settings,
    Close,
}

struct UiSnapshot {
    slots: Vec<String>,
    ai_set: HashSet<String>,
    num_suggestions: usize,
    learning: bool,
    recording: bool,
    lang: Lang,
    status: Option<(String, Instant)>,
}

struct AppShared {
    ui: Mutex<UiSnapshot>,
    cfg: Mutex<Config>,
    ai: Arc<AiClient>,
    voice: Arc<VoiceRecorder>,
    ai_req_id: Arc<AtomicU64>,
    tx: Sender<InputEvent>,
    bar_hwnd: AtomicIsize,
    hvk_hwnd: AtomicIsize,
    last_fg_hwnd: AtomicIsize,
    bar_rect: [AtomicI32; 4],
    hvk_rect: [AtomicI32; 4],
    visible: AtomicBool,
    voice_page: AtomicU64,
    voice_target: AtomicIsize,
    voice_enter: AtomicBool,
    editing: AtomicBool,
    suspended: AtomicBool,
    auto_space: AtomicBool,
    smart_punct: AtomicBool,
    mods_down: AtomicU8,
    dl_busy: AtomicU8,
}

pub(crate) fn cloud_target(h: isize, page: u64) -> bool {
    h != 0
        && focus::current() == h
        && (page == 0 || focus::page(h) == page)
        && SHARED
            .get()
            .is_some_and(|sh| !sh.suspended.load(Ordering::Acquire))
        && privacy::allowed()
        && focus::current() == h
}
const DL_IDLE: u8 = 0;
const DL_DICT: u8 = 1;
const DL_VOICE: u8 = 2;
const DL_TEXT: u8 = 3;
fn begin_download(state: &AtomicU8, kind: u8) -> Result<(), u8> {
    state
        .compare_exchange(DL_IDLE, kind, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
}
fn end_download(state: &AtomicU8, kind: u8) {
    let _ = state.compare_exchange(kind, DL_IDLE, Ordering::AcqRel, Ordering::Acquire);
}
#[test]
fn download_ownership() {
    let state = AtomicU8::new(DL_IDLE);
    assert_eq!(begin_download(&state, DL_VOICE), Ok(()));
    assert_eq!(begin_download(&state, DL_TEXT), Err(DL_VOICE));
    end_download(&state, DL_TEXT);
    assert_eq!(state.load(Ordering::Acquire), DL_VOICE);
    end_download(&state, DL_VOICE);
    assert_eq!(begin_download(&state, DL_DICT), Ok(()));
}

static SHARED: OnceLock<Arc<AppShared>> = OnceLock::new();

struct GdiCache {
    mem_dc: isize,
    bmp: isize,
    old_bmp: isize,
    w: i32,
    h: i32,
    dpi: u32,
    font_main: isize,
    font_small: isize,
    font_emoji: isize,
    br_bg: HBRUSH,
    br_lang: HBRUSH,
    br_btn: HBRUSH,
    br_center: HBRUSH,
    br_hover: HBRUSH,
    br_close: HBRUSH,
}

impl GdiCache {
    fn empty() -> Self {
        Self {
            mem_dc: 0,
            bmp: 0,
            old_bmp: 0,
            w: 0,
            h: 0,
            dpi: 0,
            font_main: 0,
            font_small: 0,
            font_emoji: 0,
            br_bg: 0,
            br_lang: 0,
            br_btn: 0,
            br_center: 0,
            br_hover: 0,
            br_close: 0,
        }
    }

    unsafe fn release(&mut self) {
        if self.mem_dc != 0 && self.old_bmp != 0 {
            SelectObject(self.mem_dc, self.old_bmp);
            self.old_bmp = 0;
        }
        if self.bmp != 0 {
            DeleteObject(self.bmp);
            self.bmp = 0;
        }
        if self.mem_dc != 0 {
            DeleteDC(self.mem_dc);
            self.mem_dc = 0;
        }
        if self.font_main != 0 {
            DeleteObject(self.font_main);
            self.font_main = 0;
        }
        if self.font_small != 0 {
            DeleteObject(self.font_small);
            self.font_small = 0;
        }
        if self.font_emoji != 0 {
            DeleteObject(self.font_emoji);
            self.font_emoji = 0;
        }
        for br in [
            &mut self.br_bg,
            &mut self.br_lang,
            &mut self.br_btn,
            &mut self.br_center,
            &mut self.br_hover,
            &mut self.br_close,
        ] {
            if *br != 0 {
                DeleteObject(*br);
                *br = 0;
            }
        }
        self.w = 0;
        self.h = 0;
        self.dpi = 0;
    }

    unsafe fn ensure(&mut self, hdc: HDC, w: i32, h: i32, dpi: u32) {
        if self.br_bg == 0 {
            self.br_bg = CreateSolidBrush(BG_COLOR);
            self.br_lang = CreateSolidBrush(LANG_BG);
            self.br_btn = CreateSolidBrush(BTN_BG);
            self.br_center = CreateSolidBrush(BTN_CENTER_BG);
            self.br_hover = CreateSolidBrush(BTN_HOVER);
            self.br_close = CreateSolidBrush(CLOSE_HOVER);
        }
        if self.dpi != dpi {
            if self.font_main != 0 {
                DeleteObject(self.font_main);
            }
            if self.font_small != 0 {
                DeleteObject(self.font_small);
            }
            if self.font_emoji != 0 {
                DeleteObject(self.font_emoji);
            }
            let scale = dpi as f32 / 96.0;
            self.font_main = CreateFontW(
                -(15.0 * scale).round() as i32,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                wide("Segoe UI").as_ptr(),
            );
            self.font_small = CreateFontW(
                -(12.0 * scale).round() as i32,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                wide("Segoe UI").as_ptr(),
            );
            self.font_emoji = CreateFontW(
                -(14.0 * scale).round() as i32,
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                wide("Segoe UI Emoji").as_ptr(),
            );
            self.dpi = dpi;
        }
        if self.mem_dc == 0 || self.w != w || self.h != h {
            if self.mem_dc != 0 && self.old_bmp != 0 {
                SelectObject(self.mem_dc, self.old_bmp);
                self.old_bmp = 0;
            }
            if self.bmp != 0 {
                DeleteObject(self.bmp);
            }
            if self.mem_dc != 0 {
                DeleteDC(self.mem_dc);
            }
            self.mem_dc = CreateCompatibleDC(hdc);
            self.bmp = CreateCompatibleBitmap(hdc, w, h);
            self.old_bmp = SelectObject(self.mem_dc, self.bmp);
            self.w = w;
            self.h = h;
        }
    }
}

struct LocalUi {
    hover: Hit,
    tracking_leave: bool,
    last_scan: Instant,
    last_geom: Option<WinRect>,
    kb_hook: HHOOK,
    ms_hook: HHOOK,
    fg_hook: HWINEVENTHOOK,
    loc_hook: HWINEVENTHOOK,
    worker: Option<JoinHandle<()>>,
    gdi: GdiCache,
}

static mut LOCAL_UI_PTR: *mut LocalUi = ptr::null_mut();

fn store_rect(target: &[AtomicI32; 4], r: WinRect) {
    target[0].store(r.left, Ordering::Relaxed);
    target[1].store(r.top, Ordering::Relaxed);
    target[2].store(r.right, Ordering::Relaxed);
    target[3].store(r.bottom, Ordering::Relaxed);
}

fn load_rect(target: &[AtomicI32; 4]) -> WinRect {
    WinRect {
        left: target[0].load(Ordering::Relaxed),
        top: target[1].load(Ordering::Relaxed),
        right: target[2].load(Ordering::Relaxed),
        bottom: target[3].load(Ordering::Relaxed),
    }
}

fn arrange_swift_slots(ranked: &[String], num: usize) -> Vec<String> {
    let mut slots = vec![String::new(); num];
    let center = num / 2;
    let mut order = vec![center];
    for offset in 1..num {
        if center >= offset {
            order.push(center - offset);
        }
        if center + offset < num {
            order.push(center + offset);
        }
    }
    for (rank_idx, &slot_idx) in order.iter().enumerate() {
        if let Some(w) = ranked.get(rank_idx) {
            slots[slot_idx] = w.clone();
        }
    }
    slots
}

fn publish_suggestions(shared: &Arc<AppShared>, ranked: Vec<String>, ai_set: HashSet<String>) {
    if let Ok(mut ui) = shared.ui.lock() {
        ui.slots = arrange_swift_slots(&ranked, ui.num_suggestions);
        ui.ai_set = ai_set;
    }
    let hwnd = shared.bar_hwnd.load(Ordering::Acquire);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_APP_UPDATE, 0, 0);
        }
    }
}

fn set_status(shared: &Arc<AppShared>, msg: Option<String>, ttl_secs: u64) {
    if let Ok(mut ui) = shared.ui.lock() {
        ui.status = msg.map(|m| (m, Instant::now() + Duration::from_secs(ttl_secs)));
    }
    let hwnd = shared.bar_hwnd.load(Ordering::Acquire);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd, WM_APP_UPDATE, 0, 0);
        }
    }
}

struct WorkerState {
    page: u64,
    times: std::collections::VecDeque<u64>,
    edited: Option<String>,
    sample: Option<Vec<String>>,
    windows: std::collections::HashMap<(isize, String), Vec<String>>,
    active: Option<(isize, String)>,
    pred: Option<SwiftPredictor>,
    cfg: Config,
    context: Vec<String>,
    prefix: String,
    after_space: bool,
    auto_space: bool,
    shared: Arc<AppShared>,
}

impl WorkerState {
    fn sync_auto_space(&self) {
        self.shared
            .auto_space
            .store(self.auto_space && self.cfg.smart_punct, Ordering::Release);
    }

    fn clear_prefix(&mut self, clear_history: bool) {
        self.edited = None;
        self.sample = None;
        self.prefix.clear();
        if clear_history {
            self.context.clear();
        }
        self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
        self.after_space = false;
        self.auto_space = false;
        self.sync_auto_space();
        publish_suggestions(&self.shared, Vec::new(), HashSet::new());
    }

    fn append_ctx(&mut self, tok: &str) {
        if self.cfg.learn_enabled {
            if let Some(pred) = self.pred.as_mut() {
                let start = self.context.len().saturating_sub(5);
                let hist = self.context[start..].to_vec();
                pred.learn(tok, &hist);
            }
        }
        self.context.push(tok.to_string());
        if self.context.len() > CONTEXT_LIMIT {
            self.context.remove(0);
        }
    }

    fn timing(&mut self, start: Instant) {
        if self.times.len() >= 512 {
            self.times.pop_front();
        }
        self.times.push_back(start.elapsed().as_micros() as u64);
    }
    fn trigger_next(&mut self, snapshot: Vec<String>, req_id: u64) {
        let caps = snapshot.last().map(String::as_str) == Some(BOS);
        let started = Instant::now();
        let mut local = self
            .pred
            .as_ref()
            .map(|p| p.predict_next(&snapshot, self.cfg.num_suggestions))
            .unwrap_or_default();
        self.timing(started);
        if caps {
            local = local.into_iter().map(|w| cap_first(&w)).collect();
        }
        publish_suggestions(&self.shared, local.clone(), HashSet::new());

        let route = crate::router::TextRoute::from_config(&self.cfg);
        if !snapshot.is_empty()
            && self.pred.as_ref().is_some_and(|p| {
                let c = p.confidence(&snapshot);
                c < self.cfg.threshold
                    && (local.len() < self.cfg.num_suggestions || c < self.cfg.threshold / 2)
            })
            && self.cfg.learn_enabled
            && route.prediction_available()
        {
            let shared_cb = Arc::clone(&self.shared);
            let blocked = self
                .pred
                .as_ref()
                .map(|p| p.model.blocked.clone())
                .unwrap_or_default();
            self.shared.ai.spawn_fetch(
                route,
                snapshot,
                local,
                self.cfg.num_suggestions,
                caps,
                req_id,
                Arc::clone(&self.shared.ai_req_id),
                self.active.as_ref().map(|v| v.0).unwrap_or(0),
                self.page,
                move |merged, ai_set| {
                    let filtered = merged
                        .into_iter()
                        .filter(|s| {
                            !blocked
                                .contains(&clean_token(s.split_whitespace().next().unwrap_or("")))
                        })
                        .collect();
                    if shared_cb.ai_req_id.load(Ordering::Acquire) == req_id {
                        publish_suggestions(&shared_cb, filtered, ai_set);
                    }
                },
            );
        }
    }

    fn commit_word(&mut self, word: &str, boundary: &str) {
        let tok = if word.is_empty() {
            String::new()
        } else {
            clean_token(word)
        };
        if let Some(before) = self.edited.take() {
            if self.cfg.learn_enabled && !tok.is_empty() && before != tok {
                if let Some(p) = self.pred.as_mut() {
                    p.learn_edit(&before, &tok);
                }
            }
        }
        if let Some(sample) = self.sample.take() {
            if self.cfg.learn_enabled && tok.chars().count() > 2 {
                if let Some(p) = self.pred.as_mut() {
                    p.model.measure(&sample, &tok);
                }
            }
        }
        self.prefix.clear();
        if !tok.is_empty() {
            self.append_ctx(&tok);
        }
        if boundary == "sentence"
            && !self.context.is_empty()
            && self.context.last().map(String::as_str) != Some(BOS)
        {
            self.context.push(BOS.to_string());
        }
        let req_id = self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel) + 1;
        let snapshot = self.context.clone();
        if matches!(boundary, "space" | "sentence") && !snapshot.is_empty() {
            self.trigger_next(snapshot, req_id);
        } else {
            publish_suggestions(&self.shared, Vec::new(), HashSet::new());
        }
    }

    fn show_prefix(&mut self) {
        let n = self.prefix.chars().count();
        if n < 2 {
            self.sample = None;
        }
        if n < self.cfg.min_prefix {
            publish_suggestions(&self.shared, vec![], HashSet::new());
            return;
        }
        if let Some(p) = self.pred.as_mut() {
            p.corrections_enabled = self.cfg.corrections;
        }
        let cap_start = self.context.last().map(String::as_str) == Some(BOS);
        let started = Instant::now();
        let matches = self
            .pred
            .as_mut()
            .map(|p| {
                p.get_prefix_matches(
                    &self.prefix,
                    &self.context,
                    self.cfg.num_suggestions,
                    cap_start,
                )
            })
            .unwrap_or_default();
        self.timing(started);
        if self.cfg.learn_enabled && n == 2 {
            self.sample = Some(matches.clone());
        }
        if self.cfg.learn_enabled && !matches.is_empty() {
            let key = clean_token(&self.prefix);
            if !key.is_empty() {
                if let Some(pred) = self.pred.as_mut() {
                    pred.model.shown();
                }
            }
        }
        publish_suggestions(&self.shared, matches, HashSet::new());
    }

    fn handle(&mut self, ev: InputEvent) -> bool {
        if matches!(
            &ev,
            InputEvent::ToggleProfile
                | InputEvent::ResetMemory(_)
                | InputEvent::ToggleLearn
                | InputEvent::SwapPredictor(..)
                | InputEvent::Transfer(_)
        ) {
            self.windows.clear();
            self.active = None;
        }
        match ev {
            InputEvent::Quit => return false,
            InputEvent::BanWord(word) => {
                if let Some(pred) = self.pred.as_mut() {
                    pred.model.hide(&word);
                    self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                }
                set_status(&self.shared, Some(format!("Приховано: {word}")), 3);
                self.show_prefix();
            }
            InputEvent::RestoreWords => {
                if let Some(p) = self.pred.as_mut() {
                    p.model.restore();
                }
                self.show_prefix();
            }
            InputEvent::Apply(c) => {
                self.windows.clear();
                self.active = None;
                self.cfg = c.clone();
                if let Ok(mut cfg) = self.shared.cfg.lock() {
                    *cfg = c;
                }
                self.shared
                    .smart_punct
                    .store(self.cfg.smart_punct, Ordering::Release);
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.num_suggestions = self.cfg.num_suggestions;
                    ui.learning = self.cfg.learn_enabled;
                }
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let h = self.shared.bar_hwnd.load(Ordering::Acquire);
                unsafe {
                    PostMessageW(h, WM_APP_REPOS, 0, 0);
                }
                set_status(&self.shared, Some("Налаштування збережено".into()), 2);
            }
            InputEvent::ToggleProfile => {
                let next_profile = if self.cfg.profile == "work" {
                    "personal"
                } else {
                    "work"
                };
                let mut next_cfg = self.cfg.clone();
                next_cfg.profile = next_profile.to_string();
                if config::save_config(&next_cfg).is_err() {
                    set_status(&self.shared, Some("Помилка збереження".into()), 4);
                    return true;
                }
                if let Ok(mut c) = self.shared.cfg.lock() {
                    *c = next_cfg.clone();
                }
                self.pred = None;
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &next_cfg.ua_dict_path,
                    &next_cfg.en_dict_path,
                    &next_cfg.profile,
                ));
                self.cfg = next_cfg;
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let label = if self.cfg.profile == "work" {
                    "Профіль: Робочий"
                } else {
                    "Профіль: Особистий"
                };
                set_status(&self.shared, Some(label.into()), 4);
            }
            InputEvent::ShowStats(tx) => {
                let stats = self
                    .pred
                    .as_ref()
                    .map(|p| p.model.stats())
                    .unwrap_or_default();
                let mut t: Vec<_> = self.times.iter().copied().collect();
                t.sort_unstable();
                let text = if t.is_empty() {
                    stats
                } else {
                    format!(
                        "{stats}\nЛокальний прогноз • {} вимірів\nМедіана {} мкс • p95 {} мкс",
                        t.len(),
                        t[t.len() / 2],
                        t[(t.len() * 95 - 1) / 100]
                    )
                };
                let _ = tx.send(text);
            }
            InputEvent::Shortcut | InputEvent::Nav => {
                self.clear_prefix(true);
            }
            InputEvent::Window(h) => {
                if self.windows.len() >= 12 {
                    self.windows.clear();
                }
                if self.cfg.learn_enabled && !self.context.is_empty() {
                    if let Some(old) = self.active.take() {
                        if !focus::browser(&old.1) {
                            self.windows.insert(old, self.context.clone());
                        }
                    }
                }
                self.clear_prefix(true);
                self.page = 0;
                self.active = focus::app(h).map(|name| (h, name));
                if let Some(key) = &self.active {
                    if let Some(ctx) = self.windows.remove(key) {
                        self.context = ctx;
                    }
                }
            }
            InputEvent::Incognito => {
                self.windows.clear();
                self.active = None;
                self.clear_prefix(true);
            }
            InputEvent::ResetHistory => {
                self.clear_prefix(true);
            }
            InputEvent::ToggleLearn => {
                self.clear_prefix(true);
                self.shared.ai.clear_cache();
                self.cfg.learn_enabled = !self.cfg.learn_enabled;
                if let Ok(mut c) = self.shared.cfg.lock() {
                    c.learn_enabled = self.cfg.learn_enabled;
                    let _ = config::save_config(&c);
                }
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.learning = self.cfg.learn_enabled;
                }
                let hwnd = self.shared.bar_hwnd.load(Ordering::Acquire);
                if hwnd != 0 {
                    unsafe { PostMessageW(hwnd, WM_APP_UPDATE, 0, 0) };
                }
            }
            InputEvent::ToggleGemini => {
                self.clear_prefix(true);
                self.shared.ai.clear_cache();
                let mut next = self.cfg.clone();
                next.gemini_enabled = !next.gemini_enabled;
                if next.gemini_enabled && next.gemini_api_key.trim().is_empty() {
                    set_status(
                        &self.shared,
                        Some("Додай ключ Gemini в налаштуваннях".into()),
                        8,
                    );
                } else if config::save_config(&next).is_err() {
                    set_status(
                        &self.shared,
                        Some("Не вдалося зберегти config.ini".into()),
                        6,
                    );
                } else {
                    self.cfg = next;
                    if let Ok(mut cfg) = self.shared.cfg.lock() {
                        *cfg = self.cfg.clone();
                    }
                    let msg = if self.cfg.gemini_enabled {
                        "Gemini увімкнено"
                    } else {
                        "Gemini вимкнено"
                    };
                    set_status(&self.shared, Some(msg.into()), 3);
                }
            }
            InputEvent::SwapPredictor(new_pred, new_cfg) => {
                self.pred = Some(*new_pred);
                self.cfg = new_cfg;
                self.shared
                    .smart_punct
                    .store(self.cfg.smart_punct, Ordering::Release);
                self.shared.ai.clear_cache();
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.num_suggestions = self.cfg.num_suggestions;
                    ui.learning = self.cfg.learn_enabled;
                    ui.slots = vec![String::new(); ui.num_suggestions];
                    ui.ai_set.clear();
                }
                self.clear_prefix(true);
                let hwnd = self.shared.bar_hwnd.load(Ordering::Acquire);
                if hwnd != 0 {
                    unsafe { PostMessageW(hwnd, WM_APP_REPOS, 0, 0) };
                }
            }
            InputEvent::Transfer(action) => {
                let Some(old) = self.pred.take() else {
                    return true;
                };
                let path = old.db_path.clone();
                drop(old);
                let result = transfer_memory(&path, &config::base_dir(), action);
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &self.cfg.ua_dict_path,
                    &self.cfg.en_dict_path,
                    &self.cfg.profile,
                ));
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                set_status(
                    &self.shared,
                    Some(result.unwrap_or_else(|e| format!("Помилка: {e}"))),
                    10,
                );
            }
            InputEvent::ResetMemory(done_tx) => {
                let db_path = self
                    .pred
                    .as_ref()
                    .map(|p| p.db_path.clone())
                    .unwrap_or_else(|| {
                        config::resolve_db_path_for_profile(
                            &self.cfg.ua_dict_path,
                            &self.cfg.en_dict_path,
                            &self.cfg.profile,
                        )
                    });
                let ua = self.cfg.ua_dict_path.clone();
                let en = self.cfg.en_dict_path.clone();
                // Drop старого SwiftPredictor гарантовано завершує writer-потік і закриває SQLite перед VACUUM
                self.pred = None;
                let res = predictor::clear_learned_memory(&db_path).map_err(|e| e.to_string());
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &ua,
                    &en,
                    &self.cfg.profile,
                ));
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let _ = done_tx.send(res);
            }
            InputEvent::ClickSuggestion(idx) => {
                let chosen = self
                    .shared
                    .ui
                    .lock()
                    .ok()
                    .and_then(|ui| ui.slots.get(idx).cloned())
                    .unwrap_or_default();
                if chosen.is_empty() {
                    return true;
                }
                self.sample = None;
                if self
                    .active
                    .as_ref()
                    .is_none_or(|(h, _)| *h != focus::current())
                {
                    self.clear_prefix(true);
                    return true;
                }
                let typed = std::mem::take(&mut self.prefix);
                let inserted = if !typed.is_empty() && chosen.starts_with(&typed) {
                    paste_text_instantly(&format!("{} ", &chosen[typed.len()..]), 0)
                } else {
                    paste_text_instantly(&format!("{chosen} "), typed.chars().count())
                };
                if !inserted {
                    self.clear_prefix(true);
                    set_status(
                        &self.shared,
                        Some("Вставлення неповне. Перевір текст".into()),
                        4,
                    );
                    return true;
                }
                if self.cfg.learn_enabled {
                    if let Some(pred) = self.pred.as_mut() {
                        pred.model.record_usage(&typed, &chosen);
                        if !typed.is_empty() {
                            pred.model.correction(&typed, &chosen);
                        }
                        if let Ok(ui) = self.shared.ui.lock() {
                            let center = ui.slots.len() / 2;
                            let prev = self.context.last().map(String::as_str).unwrap_or("");
                            for (i, w) in ui.slots.iter().enumerate() {
                                if !w.is_empty() {
                                    pred.model.vote(w, prev, i.abs_diff(center), i == idx);
                                }
                            }
                            pred.model.record(idx == center);
                        }
                    }
                }
                if self.cfg.learn_enabled && !typed.is_empty() && typed == chosen {
                    if let Some(pred) = self.pred.as_mut() {
                        pred.confirm_spelling(&typed);
                    }
                }
                for part in chosen.split_whitespace() {
                    let tok = clean_token(part);
                    if !tok.is_empty() {
                        self.append_ctx(&tok);
                    }
                }
                let req_id = self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel) + 1;
                let snapshot = self.context.clone();
                self.after_space = true;
                self.auto_space = self.cfg.smart_punct;
                self.sync_auto_space();

                self.trigger_next(snapshot, req_id);
            }
            InputEvent::Backspace => {
                let after_space = self.after_space;
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                if !self.prefix.is_empty() {
                    if self.edited.is_none() && self.prefix.chars().count() >= 3 {
                        self.edited = Some(clean_token(&self.prefix));
                    }
                    self.prefix.pop();
                    if self.prefix.is_empty() {
                        self.edited = None;
                        self.sample = None;
                    }
                } else if after_space
                    && !self.context.is_empty()
                    && self.context.last().map(String::as_str) != Some(BOS)
                {
                    if let Some(prev) = self.context.pop() {
                        self.prefix = prev;
                    }
                }
                self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                if !self.prefix.is_empty() {
                    self.show_prefix();
                } else {
                    publish_suggestions(&self.shared, Vec::new(), HashSet::new());
                }
            }
            InputEvent::Space => {
                self.auto_space = false;
                self.sync_auto_space();
                let w = self.prefix.clone();
                self.commit_word(&w, "space");
                self.after_space = !w.is_empty();
            }
            InputEvent::Enter => {
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                let w = self.prefix.clone();
                self.commit_word(&w, "sentence");
            }
            InputEvent::Char(ch) => {
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                if is_sent_end(ch) || is_mid_punct(ch) {
                    let w = self.prefix.clone();
                    self.commit_word(&w, if is_sent_end(ch) { "sentence" } else { "punct" });
                } else if is_word_char(ch) {
                    if self.prefix.is_empty() && matches!(ch, '\'' | '’' | 'ʼ' | '-') {
                        return true;
                    }
                    self.prefix.push(ch);
                    self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                    self.show_prefix();
                } else {
                    let w = self.prefix.clone();
                    self.commit_word(&w, "other");
                }
            }
        }
        true
    }
}

unsafe extern "system" fn kb_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        if let Some(sh) = SHARED.get() {
            if !sh.suspended.load(Ordering::Acquire) && !sh.editing.load(Ordering::Acquire) {
                let kb = &*(lparam as *const KBDLLHOOKSTRUCT);
                if (kb.flags & LLKHF_INJECTED) != 0 && kb.dwExtraInfo == INJECT_MAGIC {
                    return CallNextHookEx(0, code, wparam, lparam);
                }
                let vk = kb.vkCode as u16;
                let is_down = wparam == WM_KEYDOWN as WPARAM || wparam == WM_SYSKEYDOWN as WPARAM;
                let is_up = wparam == WM_KEYUP as WPARAM || wparam == WM_SYSKEYUP as WPARAM;

                let mod_bit = match vk {
                    VK_CONTROL | VK_LCONTROL => MOD_LCTRL,
                    VK_RCONTROL => MOD_RCTRL,
                    VK_MENU | VK_LMENU => MOD_LALT,
                    VK_RMENU => MOD_ALTGR,
                    VK_LWIN => MOD_LWIN,
                    VK_RWIN => MOD_RWIN,
                    _ => 0,
                };
                if mod_bit != 0 {
                    if is_down {
                        sh.mods_down.fetch_or(mod_bit, Ordering::Relaxed);
                    } else if is_up {
                        sh.mods_down.fetch_and(!mod_bit, Ordering::Relaxed);
                    }
                    return CallNextHookEx(0, code, wparam, lparam);
                }
                if vk == VK_RETURN && is_up && sh.voice_enter.swap(false, Ordering::AcqRel) {
                    return 1;
                }
                if !is_down || matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CAPITAL) {
                    return CallNextHookEx(0, code, wparam, lparam);
                }

                let auto = sh.auto_space.swap(false, Ordering::AcqRel);
                let mods = sh.mods_down.load(Ordering::Relaxed);
                let shortcut = (mods & MOD_SHORTCUT_MASK) != 0 && (mods & MOD_ALTGR) == 0;
                if shortcut {
                    sh.voice_target.store(0, Ordering::Release);
                    let _ = sh.tx.send(InputEvent::Shortcut);
                    return CallNextHookEx(0, code, wparam, lparam);
                }

                match vk {
                    VK_BACK => {
                        let _ = sh.tx.send(InputEvent::Backspace);
                    }
                    VK_SPACE => {
                        let _ = sh.tx.send(InputEvent::Space);
                    }
                    VK_RETURN => {
                        if sh.voice_enter.load(Ordering::Acquire)
                            || sh.voice.is_recording()
                            || sh.voice.is_busy()
                        {
                            if !sh.voice_enter.swap(true, Ordering::AcqRel)
                                && sh.voice.is_recording()
                            {
                                PostMessageW(
                                    sh.bar_hwnd.load(Ordering::Acquire),
                                    WM_VOICE_STOP,
                                    0,
                                    0,
                                );
                            }
                            return 1;
                        }
                        let _ = sh.tx.send(InputEvent::Enter);
                    }
                    VK_ESCAPE => {
                        if sh.voice.is_recording() {
                            sh.voice.cancel();
                            sh.voice_target.store(0, Ordering::Release);
                            if let Ok(mut ui) = sh.ui.lock() {
                                ui.recording = false;
                            }
                            set_status(&sh, Some("Запис скасовано".into()), 2);
                            return 1;
                        }
                        sh.voice_target.store(0, Ordering::Release);
                        let _ = sh.tx.send(InputEvent::Nav);
                    }
                    VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR
                    | VK_NEXT | VK_TAB | VK_DELETE => {
                        sh.voice_target.store(0, Ordering::Release);
                        let _ = sh.tx.send(InputEvent::Nav);
                    }
                    _ => {
                        let altgr = (mods & MOD_ALTGR) != 0;
                        // Підтримка VK_PACKET для Unicode-вводу з Hot Virtual Keyboard
                        let ch_opt = if vk == VK_PACKET {
                            char::from_u32(kb.scanCode).filter(|&c| c as u32 >= 32)
                        } else {
                            extract_char_from_vk(kb.vkCode, kb.scanCode, altgr)
                        };
                        if let Some(ch) = ch_opt {
                            if auto
                                && focus::current() == sh.last_fg_hwnd.load(Ordering::Acquire)
                                && sh.smart_punct.load(Ordering::Acquire)
                                && (is_sent_end(ch) || is_mid_punct(ch))
                            {
                                if paste_text_instantly(&format!("{ch} "), 1) {
                                    let _ = sh.tx.send(InputEvent::Char(ch));
                                    return 1;
                                }
                            }
                            let _ = sh.tx.send(InputEvent::Char(ch));
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam == WM_LBUTTONDOWN as WPARAM {
        if let Some(sh) = SHARED.get() {
            if !sh.suspended.load(Ordering::Acquire) {
                let ms = &*(lparam as *const MSLLHOOKSTRUCT);
                let hvk = load_rect(&sh.hvk_rect);
                let bar = load_rect(&sh.bar_rect);
                let in_hvk = hvk.width() > 0 && hvk.contains(ms.pt.x, ms.pt.y);
                let in_bar = sh.visible.load(Ordering::Acquire) && bar.contains(ms.pt.x, ms.pt.y);
                if !in_hvk && !in_bar {
                    sh.ai_req_id.fetch_add(1, Ordering::AcqRel);
                    sh.auto_space.store(false, Ordering::Release);
                    sh.voice_target.store(0, Ordering::Release);
                    let _ = sh.tx.send(InputEvent::ResetHistory);
                }
            }
        }
    }
    CallNextHookEx(0, code, wparam, lparam)
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _tid: u32,
    _ms: u32,
) {
    let Some(sh) = SHARED.get() else {
        return;
    };
    if event == EVENT_SYSTEM_FOREGROUND {
        let bar = sh.bar_hwnd.load(Ordering::Relaxed);
        let hvk = sh.hvk_hwnd.load(Ordering::Relaxed);
        let prev = sh.last_fg_hwnd.load(Ordering::Relaxed);
        if hwnd != 0 && hwnd != bar && hwnd != hvk && hwnd != prev {
            sh.last_fg_hwnd.store(hwnd, Ordering::Relaxed);
            sh.mods_down.store(0, Ordering::Release);
            sh.voice_target.store(0, Ordering::Release);
            sh.auto_space.store(false, Ordering::Release);
            let _ = sh.tx.send(InputEvent::Window(hwnd));
        }
    } else if event == EVENT_OBJECT_LOCATIONCHANGE
        && id_object == 0
        && id_child == 0
        && hwnd == sh.hvk_hwnd.load(Ordering::Relaxed)
    {
        let bar = sh.bar_hwnd.load(Ordering::Relaxed);
        if bar != 0 {
            PostMessageW(bar, WM_APP_REPOS, 0, 0);
        }
    }
}

struct Layout {
    lang: RECT,
    sugs: Vec<RECT>,
    mic: RECT,
    learn: RECT,
    settings: RECT,
    close: RECT,
}

fn compute_layout(w: i32, h: i32, num_sugs: usize, scale: f32) -> Layout {
    let pad = (2.0 * scale).round() as i32;
    let py = (3.0 * scale).round() as i32;
    let btn_w = (36.0 * scale).round() as i32;
    let lang = RECT {
        left: pad,
        top: py,
        right: pad + btn_w,
        bottom: h - py,
    };
    let close = RECT {
        left: lang.right + pad,
        top: py,
        right: lang.right + pad + btn_w,
        bottom: h - py,
    };
    let settings = RECT {
        left: w - pad - btn_w,
        top: py,
        right: w - pad,
        bottom: h - py,
    };
    let learn = RECT {
        left: settings.left - pad - btn_w,
        top: py,
        right: settings.left - pad,
        bottom: h - py,
    };
    let mic = RECT {
        left: learn.left - pad - btn_w,
        top: py,
        right: learn.left - pad,
        bottom: h - py,
    };
    let area_l = close.right + pad;
    let area_r = mic.left - pad;
    let avail = (area_r - area_l).max(0);
    let mut sugs = Vec::with_capacity(num_sugs);
    if num_sugs > 0 && avail > 0 {
        let gap = pad;
        let slot_w = (avail - gap * (num_sugs as i32 - 1)) / num_sugs as i32;
        let mut x = area_l;
        for i in 0..num_sugs {
            let right = if i + 1 == num_sugs {
                area_r
            } else {
                x + slot_w
            };
            sugs.push(RECT {
                left: x,
                top: py,
                right,
                bottom: h - py,
            });
            x = right + gap;
        }
    }
    Layout {
        lang,
        sugs,
        mic,
        learn,
        settings,
        close,
    }
}

fn in_rect(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn hit_test(layout: &Layout, x: i32, y: i32) -> Hit {
    if in_rect(&layout.close, x, y) {
        return Hit::Close;
    }
    if in_rect(&layout.settings, x, y) {
        return Hit::Settings;
    }
    if in_rect(&layout.learn, x, y) {
        return Hit::Learn;
    }
    if in_rect(&layout.mic, x, y) {
        return Hit::Mic;
    }
    for (i, r) in layout.sugs.iter().enumerate() {
        if in_rect(r, x, y) {
            return Hit::Sug(i);
        }
    }
    Hit::None
}

unsafe fn draw_centered_text(hdc: HDC, r: &RECT, text: &str, color: u32) {
    if text.is_empty() {
        return;
    }
    let mut rc = *r;
    let mut buf: Vec<u16> = text.encode_utf16().collect();
    SetTextColor(hdc, color);
    DrawTextW(
        hdc,
        buf.as_mut_ptr(),
        buf.len() as i32,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
    );
}

unsafe fn paint_bar(hwnd: HWND, sh: &Arc<AppShared>, local: &mut LocalUi) {
    let mut ps = std::mem::zeroed::<PAINTSTRUCT>();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    GetClientRect(hwnd, &mut client);
    let w = client.right;
    let h = client.bottom;
    if w <= 0 || h <= 0 {
        EndPaint(hwnd, &mut ps);
        return;
    }

    let dpi = GetDpiForWindow(hwnd).max(96);
    let scale = dpi as f32 / 96.0;
    local.gdi.ensure(hdc, w, h, dpi);
    let mem_dc = local.gdi.mem_dc;
    FillRect(mem_dc, &client, local.gdi.br_bg);
    SetBkMode(mem_dc, 1);

    let (slots, ai_set, num_sugs, learning, recording, lang, status_text) = {
        let ui = sh.ui.lock().unwrap_or_else(|e| e.into_inner());
        let st = ui.status.as_ref().and_then(|(s, until)| {
            if Instant::now() < *until {
                Some(s.clone())
            } else {
                None
            }
        });
        (
            ui.slots.clone(),
            ui.ai_set.clone(),
            ui.num_suggestions,
            ui.learning,
            ui.recording,
            ui.lang,
            st,
        )
    };
    let accent = sh
        .cfg
        .lock()
        .map(|c| c.accent.swap_bytes() >> 8)
        .unwrap_or(ACCENT_COLOR);
    let accent =
        if ((accent & 255) * 3 + ((accent >> 8) & 255) * 6 + ((accent >> 16) & 255)) / 10 < 75 {
            ACCENT_COLOR
        } else {
            accent
        };
    let layout = compute_layout(w, h, num_sugs, scale);

    // Мова
    FillRect(mem_dc, &layout.lang, local.gdi.br_lang);
    let old_font = SelectObject(mem_dc, local.gdi.font_small);
    draw_centered_text(mem_dc, &layout.lang, lang.badge(), accent);

    // Підказки або статус
    SelectObject(mem_dc, local.gdi.font_main);
    if let Some(st) = status_text {
        let py = (3.0 * scale).round() as i32;
        let px = (4.0 * scale).round() as i32;
        let r = RECT {
            left: layout.close.right + px,
            top: py,
            right: layout.mic.left - px,
            bottom: h - py,
        };
        FillRect(mem_dc, &r, local.gdi.br_btn);
        draw_centered_text(mem_dc, &r, &st, accent);
    } else {
        let center = num_sugs / 2;
        for (i, r) in layout.sugs.iter().enumerate() {
            let br = if local.hover == Hit::Sug(i) {
                local.gdi.br_hover
            } else if i == center {
                local.gdi.br_center
            } else {
                local.gdi.br_btn
            };
            FillRect(mem_dc, r, br);
            if let Some(word) = slots.get(i) {
                if !word.is_empty() {
                    let fg = if ai_set.contains(&word.to_lowercase()) {
                        AI_COLOR
                    } else if i == center {
                        accent
                    } else {
                        TEXT_COLOR
                    };
                    draw_centered_text(mem_dc, r, word, fg);
                }
            }
        }
    }

    // Кнопка мікрофона (голосовий ввід Groq Whisper)
    SelectObject(mem_dc, local.gdi.font_emoji);
    FillRect(
        mem_dc,
        &layout.mic,
        if recording {
            local.gdi.br_close
        } else if local.hover == Hit::Mic {
            local.gdi.br_hover
        } else {
            local.gdi.br_btn
        },
    );
    draw_centered_text(
        mem_dc,
        &layout.mic,
        if recording { "⏹" } else { "🎤" },
        if recording { TEXT_COLOR } else { ACCENT_COLOR },
    );

    // Кнопки справа
    FillRect(
        mem_dc,
        &layout.learn,
        if local.hover == Hit::Learn {
            local.gdi.br_hover
        } else {
            local.gdi.br_btn
        },
    );
    draw_centered_text(
        mem_dc,
        &layout.learn,
        if learning { "🧠" } else { "⏸" },
        if learning { ACCENT_COLOR } else { PAUSE_COLOR },
    );

    SelectObject(mem_dc, local.gdi.font_main);
    FillRect(
        mem_dc,
        &layout.settings,
        if local.hover == Hit::Settings {
            local.gdi.br_hover
        } else {
            local.gdi.br_btn
        },
    );
    draw_centered_text(
        mem_dc,
        &layout.settings,
        "⚙",
        if local.hover == Hit::Settings {
            accent
        } else {
            MUTED_TEXT
        },
    );

    FillRect(
        mem_dc,
        &layout.close,
        if local.hover == Hit::Close {
            local.gdi.br_close
        } else {
            local.gdi.br_btn
        },
    );
    draw_centered_text(
        mem_dc,
        &layout.close,
        "✕",
        if local.hover == Hit::Close {
            TEXT_COLOR
        } else {
            MUTED_TEXT
        },
    );

    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_font);
    EndPaint(hwnd, &mut ps);
}

fn spawn_download_and_reload(sh: Arc<AppShared>) {
    if begin_download(&sh.dl_busy, DL_DICT).is_err() {
        return;
    }
    set_status(&sh, Some("Завантаження словників...".into()), 60);
    thread::spawn(move || {
        let cur_cfg = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let target_dir = if !cur_cfg.ua_dict_path.is_empty() {
            std::path::Path::new(&cur_cfg.ua_dict_path)
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(config::base_dir)
        } else {
            config::base_dir()
        };
        let sh_cb = Arc::clone(&sh);
        let res = dict_dl::download_and_build_best_dict(&target_dir, move |msg| {
            set_status(&sh_cb, Some(msg.to_string()), 60);
        });
        match res {
            Ok(d) => {
                let mut updated = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                if !d.uk_path.is_empty() {
                    updated.ua_dict_path = d.uk_path;
                }
                if !d.en_path.is_empty() {
                    updated.en_dict_path = d.en_path;
                }
                let _ = config::save_config(&updated);
                if let Ok(mut c) = sh.cfg.lock() {
                    *c = updated.clone();
                }
                let new_pred = SwiftPredictor::new_with_profile(
                    &updated.ua_dict_path,
                    &updated.en_dict_path,
                    &updated.profile,
                );
                let _ = sh
                    .tx
                    .send(InputEvent::SwapPredictor(Box::new(new_pred), updated));
                set_status(
                    &sh,
                    Some(format!("Готово! UA: {}, EN: {}", d.uk_count, d.en_count)),
                    5,
                );
            }
            Err(err) => {
                set_status(&sh, Some(format!("Помилка: {err}")), 8);
            }
        }
        end_download(&sh.dl_busy, DL_DICT);
    });
}

fn trigger_voice_stop(sh: &Arc<AppShared>) {
    if !sh.voice.is_recording() {
        return;
    }
    let (voice_cfg, exclude) = sh
        .cfg
        .lock()
        .map(|c| {
            (
                voice::VoiceConfig {
                    offline: c.offline,
                    cloud_first: c.cloud_first,
                    local_ai: c.local_ai,
                    openrouter_key: if c.openrouter_enabled {
                        c.openrouter_key.clone()
                    } else {
                        String::new()
                    },
                    model: c.voice_model.clone(),
                    threads: c.voice_threads,
                    smart_punct: c.smart_punct,
                    polish: c.voice_polish,
                    gemini_api_key: c.gemini_api_key.clone(),
                    gemini_model: c.gemini_model.clone(),
                    groq_api_key: c.groq_api_key.clone(),
                    groq_model: c.groq_model.clone(),
                    cf_account_id: c.cf_account_id.clone(),
                    cf_api_token: c.cf_api_token.clone(),
                },
                c.exclude.clone(),
            )
        })
        .unwrap_or_else(|_| {
            (
                voice::VoiceConfig {
                    offline: true,
                    cloud_first: false,
                    local_ai: false,
                    openrouter_key: String::new(),
                    model: "base".into(),
                    threads: 4,
                    smart_punct: true,
                    polish: false,
                    gemini_api_key: String::new(),
                    gemini_model: String::new(),
                    groq_api_key: String::new(),
                    groq_model: String::new(),
                    cf_account_id: String::new(),
                    cf_api_token: String::new(),
                },
                String::new(),
            )
        });
    if let Ok(mut ui) = sh.ui.lock() {
        ui.recording = false;
    }
    set_status(sh, Some("Розпізнавання...".into()), 15);
    let send = sh.cfg.lock().map(|c| c.voice_send).unwrap_or(false);
    let lang = sh.ui.lock().map(|u| u.lang).unwrap_or(Lang::Uk);
    let sh_cb = Arc::clone(sh);
    let target = sh.voice_target.load(Ordering::Acquire);
    let page = sh.voice_page.load(Ordering::Acquire);
    let check = Arc::clone(sh);
    let excluded = exclude.clone();
    let valid = move || {
        target != 0
            && (page == 0 || focus::page(target) == page)
            && check.voice_target.load(Ordering::Acquire) == target
            && !check.suspended.load(Ordering::Acquire)
            && focus::allowed(target, &excluded)
            && privacy::allowed()
            && focus::current() == target
    };
    sh.voice
        .stop_and_transcribe(voice_cfg, lang, valid, move |res| match res {
            Ok(text) => {
                if target == 0
                    || (page != 0 && focus::page(target) != page)
                    || target != sh_cb.voice_target.load(Ordering::Acquire)
                    || sh_cb.suspended.load(Ordering::Acquire)
                    || !focus::allowed(target, &exclude)
                    || !privacy::allowed()
                    || target != focus::current()
                {
                    set_status(
                        &sh_cb,
                        Some("Вставлення скасовано — змінився фокус".into()),
                        4,
                    );
                    return;
                }
                if !paste_text_instantly(&format!("{text} "), 0) {
                    set_status(&sh_cb, Some("Windows не підтвердила вставлення".into()), 4);
                    return;
                }
                if send
                    && target == focus::current()
                    && (page == 0 || focus::page(target) == page)
                    && !sh_cb.suspended.load(Ordering::Acquire)
                {
                    if !crate::win_hvk::send_enter() {
                        set_status(
                            &sh_cb,
                            Some("Текст вставлено, Enter не підтверджено".into()),
                            6,
                        );
                        return;
                    }
                }
                let _ = sh_cb.tx.send(InputEvent::ResetHistory);
                set_status(&sh_cb, None, 0);
            }
            Err(err) => {
                set_status(&sh_cb, Some(err), 4);
            }
        });
}

unsafe fn run_menu_command(hwnd: HWND, sh: &Arc<AppShared>, cmd: u32) {
    let cfg = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let enabled = cfg.gemini_enabled;
    let autostart = config::is_autostart_enabled();
    if sh.suspended.load(Ordering::Acquire) && cmd != 1103 && cmd != 1102 {
        set_status(sh, Some("Спершу вимкни інкогніто".into()), 3);
        return;
    }
    if sh.dl_busy.load(Ordering::Acquire) != DL_IDLE && cmd != 1102 && cmd != 1103 {
        set_status(sh, Some("Триває оновлення".into()), 3);
        return;
    }
    match cmd {
        1102=>{
            let status=sh.ai.status.lock().map(|s|s.clone()).unwrap_or_default();
            let db=config::resolve_db_path_for_profile(&cfg.ua_dict_path,&cfg.en_dict_path,&cfg.profile);
            let health=if db.with_extension("write-error.log").exists()||db.with_extension("pending.db").exists(){"Перевір запис SQLite"}else{"Немає сигналів помилки"};
            let msg=format!("SQLite: {health}\nGemini: {status}\nПрофіль: {}\nДані: {}",cfg.profile,config::base_dir().display());
            MessageBoxW(hwnd,wide(&msg).as_ptr(),wide("Діагностика").as_ptr(),0);
        }
        1103=>{
            if sh.voice.is_recording(){set_status(sh,Some("Спершу заверши запис".into()),3);return}
            let was=sh.suspended.fetch_xor(true,Ordering::AcqRel);
            sh.voice_target.store(0,Ordering::Release);
            sh.mods_down.store(0,Ordering::Release);
            sh.ai.clear_cache();
            let _=sh.tx.send(InputEvent::Incognito);
            set_status(sh,Some(if was{"Підказки відновлено"}else{"Інкогніто"}.into()),3);
        }
        1104=>{let _=Command::new("explorer.exe").arg("https://github.com/justko0/hvk_ai_bar_rs/actions").spawn();}
        1105=>{
            if begin_download(&sh.dl_busy,DL_VOICE).is_err() {
                set_status(sh, Some("Встановлення вже триває".into()), 3);
                return;
            }
            let bg = Arc::clone(sh);
            std::thread::spawn(move || {
                set_status(&bg, Some("Встановлення офлайн-голосу...".into()), 60);
                let cb_bg = Arc::clone(&bg);
                let tier=bg.cfg.lock().map(|c|c.voice_model.clone()).unwrap_or_else(|_|"base".into());
                let res = voice::install_offline_whisper(&tier,move |msg| {
                    set_status(&cb_bg, Some(msg.to_string()), 60);
                });
                end_download(&bg.dl_busy,DL_VOICE);
                match res {
                    Ok(()) => set_status(&bg, Some("Офлайн-голос встановлено".into()), 5),
                    Err(e) => set_status(&bg, Some(e), 8),
                }
            });
        }
        1106=>{
            let msg = format!("{}\n\nAI router:\n{}",voice::stats_summary(),crate::router::summary());
            MessageBoxW(hwnd, wide(&msg).as_ptr(), wide("Статистика квот голосу").as_ptr(), 0);
        }
        GEMINI => {
            if enabled || MessageBoxW(hwnd, wide("Коли навчання активне й локальних підказок бракує, до Google надсилатиметься до 8 останніх слів поточного речення. Можлива оплата за тарифом API. Увімкнути?").as_ptr(), wide("Gemini").as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES {
                let _ = sh.tx.send(InputEvent::ToggleGemini);
            }
        }
        FOLDER => { let _ = Command::new("explorer.exe").arg(config::base_dir()).spawn(); }
        EXPORT | IMPORT | CHAT => {
            let message = match cmd {
                CHAT => "dialog.txt (UTF-8) у папці даних. Перший рядок — твоє ім’я. Далі кожна репліка з нового рядка у форматі Ім’я: текст. Повторний імпорт збільшує вагу. Навчити локально?",
                IMPORT => "Об’єднати експорт активного профілю (memory.json або memory-work.json) з пам’яттю? Для однакових записів буде використано більшу вагу.",
                _ => "Створити локальну копію слів і фраз? JSON не зашифрований.",
            };
            if MessageBoxW(hwnd, wide(message).as_ptr(), wide("HVK AI Bar").as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES {
                let _ = sh.tx.send(InputEvent::Transfer(cmd));
            }
        }
        MENU_PROFILE => {
            let _ = sh.tx.send(InputEvent::ToggleProfile);
        }
        1099 => {let _=sh.tx.send(InputEvent::RestoreWords);}
        MENU_STATS => {
            let (stx, srx) = mpsc::channel();
            let _ = sh.tx.send(InputEvent::ShowStats(stx));
            let bg=Arc::clone(sh);
            thread::spawn(move||match srx.recv_timeout(Duration::from_secs(4)){
                Ok(msg)=>{MessageBoxW(0,wide(&msg).as_ptr(),wide("Статистика прогнозів").as_ptr(),0);}
                Err(_)=>set_status(&bg,Some("Статистика тимчасово недоступна".into()),3)
            });
        }
        MENU_DOWNLOAD => spawn_download_and_reload(Arc::clone(sh)),
        MENU_AUTOSTART => config::set_autostart(!autostart),
        MENU_OPEN_CFG => {
            let _ = Command::new("notepad.exe")
                .arg(config::config_path())
                .spawn();
        }
        MENU_RELOAD => {
            let sh_bg = Arc::clone(sh);
            set_status(&sh_bg, Some("Перезавантаження...".into()), 15);
            thread::spawn(move || {
                let new_cfg = config::load_config();
                if let Ok(mut c) = sh_bg.cfg.lock() {
                    *c = new_cfg.clone();
                }
                let pred = SwiftPredictor::new_with_profile(&new_cfg.ua_dict_path, &new_cfg.en_dict_path, &new_cfg.profile);
                let _ = sh_bg
                    .tx
                    .send(InputEvent::SwapPredictor(Box::new(pred), new_cfg));
                set_status(&sh_bg, Some("Конфіг і словники оновлено".into()), 3);
            });
        }
        MENU_RESET_MEM => {
            let ans = MessageBoxW(
                hwnd,
                wide("Очистити слова, фрази, статистику й модель активного профілю? Резервні копії збережуться.").as_ptr(),
                wide("Скинути пам'ять").as_ptr(),
                MB_YESNO | MB_ICONQUESTION,
            );
            if ans == IDYES {
                let (dtx, drx) = mpsc::channel();
                let _ = sh.tx.send(InputEvent::ResetMemory(dtx));
                let sh_bg = Arc::clone(sh);
                thread::spawn(move || match drx.recv_timeout(Duration::from_secs(10)) {
                    Ok(Ok(())) => set_status(&sh_bg, Some("Пам'ять скинуто".into()), 4),
                    Ok(Err(e)) => set_status(&sh_bg, Some(format!("Помилка: {e}")), 6),
                    Err(_) => set_status(&sh_bg, Some("Таймаут скидання".into()), 4),
                });
            }
        }
        _ => {}
    }
}

unsafe fn reposition_to_rect(hwnd: HWND, sh: &Arc<AppShared>, local: &mut LocalUi, r: WinRect) {
    let dpi = GetDpiForWindow(hwnd).max(96) as f32;
    if let Ok(c) = sh.cfg.lock() {
        SetLayeredWindowAttributes(hwnd, 0, c.opacity, LWA_ALPHA);
    }
    let base_h = sh.cfg.lock().map(|c| c.bar_height).unwrap_or(38) as f32;
    let bar_h = (base_h * dpi / 96.0).round() as i32;
    let bar_y = (r.top - bar_h).max(0);
    let bar_rect = WinRect {
        left: r.left,
        top: bar_y,
        right: r.right,
        bottom: bar_y + bar_h,
    };
    store_rect(&sh.hvk_rect, r);
    store_rect(&sh.bar_rect, bar_rect);
    if local.last_geom != Some(bar_rect) {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            bar_rect.left,
            bar_rect.top,
            bar_rect.width(),
            bar_rect.height(),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        local.last_geom = Some(bar_rect);
        InvalidateRect(hwnd, ptr::null(), 0);
    }
    if !sh.visible.swap(true, Ordering::AcqRel) {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

unsafe fn track_hvk(hwnd: HWND, sh: &Arc<AppShared>, local: &mut LocalUi, allow_scan: bool) {
    let cur_lang = get_active_language();
    let lang_changed = if let Ok(mut ui) = sh.ui.lock() {
        let ch = ui.lang != cur_lang;
        ui.lang = cur_lang;
        let expired = ui
            .status
            .as_ref()
            .map(|(_, until)| Instant::now() >= *until)
            .unwrap_or(false);
        if expired {
            ui.status = None;
        }
        ch || expired
    } else {
        false
    };
    if lang_changed {
        InvalidateRect(hwnd, ptr::null(), 0);
    }

    let mut found = None;
    let cur_hvk = sh.hvk_hwnd.load(Ordering::Relaxed);
    if cur_hvk != 0 {
        if let Some(r) = get_window_rect(cur_hvk) {
            if r.width() > 200 && r.height() > 80 {
                found = Some((cur_hvk, r));
            }
        }
    }
    if found.is_none() && allow_scan && local.last_scan.elapsed() >= Duration::from_millis(350) {
        local.last_scan = Instant::now();
        found = find_hvk_window();
    }

    if let Some((h, r)) = found {
        sh.hvk_hwnd.store(h, Ordering::Relaxed);
        reposition_to_rect(hwnd, sh, local, r);
    } else {
        sh.hvk_hwnd.store(0, Ordering::Relaxed);
        store_rect(&sh.hvk_rect, WinRect::default());
        if sh.visible.swap(false, Ordering::AcqRel) {
            ShowWindow(hwnd, SW_HIDE);
            local.last_geom = None;
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let Some(sh) = SHARED.get() else {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    };
    let local_ptr = LOCAL_UI_PTR;
    if local_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let local = &mut *local_ptr;

    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_ERASEBKGND => 1,
        WM_PANEL_COMMAND => {
            run_menu_command(hwnd, sh, wparam as u32);
            0
        }
        WM_VOICE_STOP => {
            trigger_voice_stop(sh);
            0
        }
        WM_APP_UPDATE => {
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_REPOS => {
            track_hvk(hwnd, sh, local, false);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TRACK_ID {
                track_hvk(hwnd, sh, local, true);
                if sh.voice.is_recording() {
                    if sh.voice.at_limit() {
                        trigger_voice_stop(sh);
                    } else {
                        let sec = sh.voice.seconds();
                        set_status(
                            sh,
                            Some(format!(
                                "● {:02}:{:02} · сигнал {}% · Enter / ⏹",
                                sec / 60,
                                sec % 60,
                                sh.voice.level()
                            )),
                            2,
                        );
                    }
                }
            }
            0
        }
        WM_PAINT => {
            paint_bar(hwnd, sh, local);
            0
        }
        WM_SETCURSOR => {
            let cursor = if local.hover != Hit::None {
                LoadCursorW(0, IDC_HAND)
            } else {
                LoadCursorW(0, IDC_ARROW)
            };
            SetCursor(cursor);
            1
        }
        WM_MOUSEMOVE => {
            if !local.tracking_leave {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut tme);
                local.tracking_leave = true;
            }
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut client);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let num_sugs = sh.ui.lock().map(|u| u.num_suggestions).unwrap_or(3);
            let hit = hit_test(
                &compute_layout(client.right, client.bottom, num_sugs, dpi / 96.0),
                x,
                y,
            );
            if hit != local.hover {
                local.hover = hit;
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_MOUSELEAVE => {
            local.tracking_leave = false;
            if local.hover != Hit::None {
                local.hover = Hit::None;
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_RBUTTONDOWN => {
            if sh.suspended.load(Ordering::Acquire) {
                return 0;
            }
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut client);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let num_sugs = sh.ui.lock().map(|u| u.num_suggestions).unwrap_or(3);
            if let Hit::Sug(idx) = hit_test(
                &compute_layout(client.right, client.bottom, num_sugs, dpi / 96.0),
                x,
                y,
            ) {
                let word = sh
                    .ui
                    .lock()
                    .ok()
                    .and_then(|u| u.slots.get(idx).cloned())
                    .unwrap_or_default();
                if !word.is_empty() {
                    let menu = CreatePopupMenu();
                    let label = format!("Приховати підказки зі словом «{word}»");
                    AppendMenuW(
                        menu,
                        MF_STRING,
                        MENU_BAN_WORD as usize,
                        wide(&label).as_ptr(),
                    );
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                    );
                    SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        ptr::null(),
                    ) as u32;
                    PostMessageW(hwnd, WM_NULL, 0, 0);
                    DestroyMenu(menu);
                    if cmd == MENU_BAN_WORD {
                        let _ = sh.tx.send(InputEvent::BanWord(word));
                    }
                }
            }
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut client);
            let dpi = GetDpiForWindow(hwnd).max(96) as f32;
            let num_sugs = sh.ui.lock().map(|u| u.num_suggestions).unwrap_or(3);
            match hit_test(
                &compute_layout(client.right, client.bottom, num_sugs, dpi / 96.0),
                x,
                y,
            ) {
                Hit::Sug(idx) => {
                    let _ = sh.tx.send(InputEvent::ClickSuggestion(idx));
                }
                Hit::Mic => {
                    if sh.suspended.load(Ordering::Acquire) {
                        return 0;
                    }
                    let (voice_cfg, mic, exclude) = sh
                        .cfg
                        .lock()
                        .map(|c| {
                            (
                                voice::VoiceConfig {
                                    offline: c.offline,
                                    cloud_first: c.cloud_first,
                                    local_ai: c.local_ai,
                                    openrouter_key: if c.openrouter_enabled {
                                        c.openrouter_key.clone()
                                    } else {
                                        String::new()
                                    },
                                    model: c.voice_model.clone(),
                                    threads: c.voice_threads,
                                    smart_punct: c.smart_punct,
                                    polish: c.voice_polish,
                                    gemini_api_key: c.gemini_api_key.clone(),
                                    gemini_model: c.gemini_model.clone(),
                                    groq_api_key: c.groq_api_key.clone(),
                                    groq_model: c.groq_model.clone(),
                                    cf_account_id: c.cf_account_id.clone(),
                                    cf_api_token: c.cf_api_token.clone(),
                                },
                                c.mic,
                                c.exclude.clone(),
                            )
                        })
                        .unwrap_or_else(|_| {
                            (
                                voice::VoiceConfig {
                                    offline: true,
                                    cloud_first: false,
                                    local_ai: false,
                                    openrouter_key: String::new(),
                                    model: "base".into(),
                                    threads: 4,
                                    smart_punct: true,
                                    polish: false,
                                    gemini_api_key: String::new(),
                                    gemini_model: String::new(),
                                    groq_api_key: String::new(),
                                    groq_model: String::new(),
                                    cf_account_id: String::new(),
                                    cf_api_token: String::new(),
                                },
                                0,
                                String::new(),
                            )
                        });
                    let has_cloud = !voice_cfg.gemini_api_key.trim().is_empty()
                        || !voice_cfg.groq_api_key.trim().is_empty()
                        || (voice::valid_cf_account(&voice_cfg.cf_account_id)
                            && !voice_cfg.cf_api_token.trim().is_empty());
                    if !voice_cfg.offline && !has_cloud && !voice::is_offline_ready() {
                        set_status(
                            sh,
                            Some("Додай ключ Gemini, Groq або Cloudflare (або встанови офлайн-голос)".into()),
                            5,
                        );
                    } else if sh.voice.is_recording() {
                        trigger_voice_stop(sh);
                    } else {
                        let target = focus::current();
                        if !focus::allowed(target, &exclude) || !privacy::allowed() {
                            set_status(sh, Some("Недоступно в цьому вікні".into()), 3);
                            return 0;
                        }
                        let page = if focus::app(target).is_some_and(|n| focus::browser(&n)) {
                            focus::page(target)
                        } else {
                            0
                        };
                        sh.voice_page.store(page, Ordering::Release);
                        sh.voice_target.store(target, Ordering::Release);
                        let (gain, gate, seconds) = sh
                            .cfg
                            .lock()
                            .map(|c| (c.mic_gain, c.noise_gate, c.voice_seconds))
                            .unwrap_or((100, 0, 300));
                        match sh.voice.start(mic, gain, gate, seconds) {
                            Ok(()) => {
                                if let Ok(mut ui) = sh.ui.lock() {
                                    ui.recording = true;
                                }
                                set_status(sh, Some("Запис... натисни ⏹ для вставки".into()), 30);
                            }
                            Err(err) => set_status(sh, Some(err), 4),
                        }
                    }
                }
                Hit::Learn => {
                    if sh.suspended.load(Ordering::Acquire) {
                        return 0;
                    }
                    let _ = sh.tx.send(InputEvent::ToggleLearn);
                }
                Hit::Settings => settings::open(Arc::clone(sh)),
                Hit::Close => {
                    DestroyWindow(hwnd);
                }
                Hit::None => {}
            }
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, TIMER_TRACK_ID);
            sh.voice.finish_on_exit();
            if local.kb_hook != 0 {
                UnhookWindowsHookEx(local.kb_hook);
            }
            if local.ms_hook != 0 {
                UnhookWindowsHookEx(local.ms_hook);
            }
            if local.fg_hook != 0 {
                UnhookWinEvent(local.fg_hook);
            }
            if local.loc_hook != 0 {
                UnhookWinEvent(local.loc_hook);
            }
            let _ = sh.tx.send(InputEvent::Quit);
            if let Some(w) = local.worker.take() {
                let _ = w.join();
            }
            local.gdi.release();
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(cfg: Config, pred: SwiftPredictor) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<InputEvent>();
    let ui = UiSnapshot {
        slots: vec![String::new(); cfg.num_suggestions],
        ai_set: HashSet::new(),
        num_suggestions: cfg.num_suggestions,
        learning: cfg.learn_enabled,
        recording: false,
        lang: win_hvk::get_active_language(),
        status: None,
    };
    let shared = Arc::new(AppShared {
        ui: Mutex::new(ui),
        cfg: Mutex::new(cfg.clone()),
        ai: Arc::new(AiClient::new()),
        voice: Arc::new(VoiceRecorder::new()),
        ai_req_id: Arc::new(AtomicU64::new(0)),
        tx,
        bar_hwnd: AtomicIsize::new(0),
        hvk_hwnd: AtomicIsize::new(0),
        last_fg_hwnd: AtomicIsize::new(0),
        bar_rect: [
            AtomicI32::new(0),
            AtomicI32::new(0),
            AtomicI32::new(0),
            AtomicI32::new(0),
        ],
        hvk_rect: [
            AtomicI32::new(0),
            AtomicI32::new(0),
            AtomicI32::new(0),
            AtomicI32::new(0),
        ],
        visible: AtomicBool::new(false),
        voice_page: AtomicU64::new(0),
        voice_target: AtomicIsize::new(0),
        voice_enter: AtomicBool::new(false),
        editing: AtomicBool::new(false),
        suspended: AtomicBool::new(false),
        auto_space: AtomicBool::new(false),
        smart_punct: AtomicBool::new(cfg.smart_punct),
        mods_down: AtomicU8::new(0),
        dl_busy: AtomicU8::new(DL_IDLE),
    });
    let _ = SHARED.set(Arc::clone(&shared));

    let worker_shared = Arc::clone(&shared);
    let worker = thread::spawn(move || {
        let mut st = WorkerState {
            edited: None,
            page: 0,
            times: Default::default(),
            sample: None,
            windows: Default::default(),
            active: None,
            pred: Some(pred),
            cfg,
            context: Vec::new(),
            prefix: String::new(),
            after_space: false,
            auto_space: false,
            shared: worker_shared,
        };
        let mut guard = privacy::Guard::new();
        while let Ok(ev) = rx.recv() {
            if matches!(
                &ev,
                InputEvent::Char(_)
                    | InputEvent::Space
                    | InputEvent::Enter
                    | InputEvent::Backspace
                    | InputEvent::ClickSuggestion(_)
            ) {
                let h = focus::current();
                if st.active.as_ref().is_some_and(|(old, _)| *old != h) {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    if matches!(ev, InputEvent::ClickSuggestion(_)) {
                        continue;
                    }
                }
                if st.active.is_none() {
                    st.active = focus::app(h).map(|name| (h, name));
                }
                let name = st.active.as_ref().map(|x| x.1.as_str()).unwrap_or("");
                let browser = focus::browser(name);
                if name.is_empty()
                    || st.shared.suspended.load(Ordering::Acquire)
                    || focus::excluded(name, &st.cfg.exclude)
                    || focus::current() != h
                {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                }
                let Some(changed) = guard.changed(browser) else {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                };
                if focus::current() != h {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                }
                if browser {
                    let page = focus::page(h);
                    if changed || page == 0 || page != st.page {
                        st.clear_prefix(true);
                        st.page = page;
                        if page == 0 || matches!(ev, InputEvent::ClickSuggestion(_)) {
                            continue;
                        }
                    }
                }
            }
            if !st.handle(ev) {
                break;
            }
        }
    });

    let mut local = Box::new(LocalUi {
        hover: Hit::None,
        tracking_leave: false,
        last_scan: Instant::now() - Duration::from_secs(10),
        last_geom: None,
        kb_hook: 0,
        ms_hook: 0,
        fg_hook: 0,
        loc_hook: 0,
        worker: Some(worker),
        gdi: GdiCache::empty(),
    });
    unsafe {
        LOCAL_UI_PTR = &mut *local;
        let hinst = GetModuleHandleW(ptr::null());
        let cls_name = wide("HVK_AI_Bar_Class");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: 0,
            hCursor: LoadCursorW(0, IDC_ARROW),
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls_name.as_ptr(),
            hIconSm: 0,
        };
        if RegisterClassExW(&wc) == 0 {
            LOCAL_UI_PTR = ptr::null_mut();
            return Err("Не вдалося зареєструвати клас вікна".into());
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            cls_name.as_ptr(),
            wide("HVK AI Bar").as_ptr(),
            WS_POPUP,
            0,
            0,
            400,
            38,
            0,
            0,
            hinst,
            ptr::null(),
        );
        if hwnd == 0 {
            LOCAL_UI_PTR = ptr::null_mut();
            return Err("Не вдалося створити вікно бару".into());
        }
        shared.bar_hwnd.store(hwnd, Ordering::Release);

        local.kb_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_hook_proc), hinst, 0);
        local.ms_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hinst, 0);
        local.fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            0,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        local.loc_hook = SetWinEventHook(
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_OBJECT_LOCATIONCHANGE,
            0,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        SetTimer(hwnd, TIMER_TRACK_ID, 300, None);
        track_hvk(hwnd, &shared, &mut local, true);

        let mut msg = std::mem::zeroed::<MSG>();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        LOCAL_UI_PTR = ptr::null_mut();
    }
    Ok(())
}

#[test]
fn menu_commands_and_dpi() {
    for scale in [1.0, 1.25, 1.5, 2.0] {
        for count in [3, 5] {
            let l = compute_layout(960, 72, count, scale);
            for (i, r) in l.sugs.iter().enumerate() {
                assert!(hit_test(&l, (r.left + r.right) / 2, 36) == Hit::Sug(i));
            }
            assert!(hit_test(&l, l.settings.left + 1, 36) == Hit::Settings);
            assert!(hit_test(&l, l.close.left + 1, 36) == Hit::Close);
            assert!(l.close.left >= l.lang.right && l.close.right <= l.sugs[0].left);
            assert!(hit_test(&l, l.mic.left + 1, 36) == Hit::Mic);
        }
    }
}
