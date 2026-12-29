mod hooks;
mod render;
#[path = "settings.rs"]
mod settings;
mod worker;

use self::hooks::{kb_hook_proc, mouse_hook_proc, win_event_proc};
use self::render::{compute_layout, hit_test, paint_bar, GdiCache};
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
    ClickSuggestion(usize, u64),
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
    input_epoch: AtomicU64,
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
                    let epoch = sh.input_epoch.load(Ordering::Acquire);
                    let _ = sh.tx.send(InputEvent::ClickSuggestion(idx, epoch));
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
        input_epoch: AtomicU64::new(0),
        dl_busy: AtomicU8::new(DL_IDLE),
    });
    let _ = SHARED.set(Arc::clone(&shared));

    let worker = worker::spawn(cfg, pred, Arc::clone(&shared), rx);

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
