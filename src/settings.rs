use super::{
    begin_download, end_download, set_status, wide, AppShared, InputEvent, DL_IDLE, DL_TEXT,
    DL_VOICE, SHARED,
};
use crate::config::{self, Config};
use std::{
    ptr,
    sync::{atomic::Ordering, Arc},
    thread,
};
use windows_sys::Win32::{
    Foundation::*, System::LibraryLoader::GetModuleHandleW, UI::WindowsAndMessaging::*,
};

unsafe fn field(h: HWND, id: i32) -> String {
    let mut b = [0u16; 4096];
    let n = GetWindowTextW(GetDlgItem(h, id), b.as_mut_ptr(), b.len() as i32);
    String::from_utf16_lossy(&b[..n as usize]).trim().into()
}
unsafe fn checked(h: HWND, id: i32) -> bool {
    GetWindowLongPtrW(GetDlgItem(h, id), GWLP_USERDATA) == 1
}
unsafe fn note(h: HWND, s: &str) {
    MessageBoxW(
        h,
        wide(s).as_ptr(),
        wide("HVK AI Bar").as_ptr(),
        MB_OK | MB_TOPMOST | MB_SETFOREGROUND,
    );
}
fn model(s: &str) -> bool {
    !s.is_empty()
        && s.len() < 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
unsafe fn values(h: HWND, mut c: Config) -> Result<Config, &'static str> {
    c.gemini_api_key = field(h, 11);
    c.groq_api_key = field(h, 13);
    c.gemini_model = field(h, 12);
    c.groq_model = field(h, 14);
    c.cf_account_id = field(h, 23);
    c.cf_api_token = field(h, 24);
    if !c.cf_account_id.is_empty() && !crate::voice::valid_cf_account(&c.cf_account_id) {
        return Err("Cloudflare Account ID: 32 шістнадцяткові символи");
    }
    if !model(&c.gemini_model) || !model(&c.groq_model) {
        return Err("Перевір назви моделей");
    }
    let num = |id, lo, hi| {
        field(h, id)
            .parse::<usize>()
            .ok()
            .filter(|v| *v >= lo && *v <= hi)
            .ok_or("Число поза вказаними межами")
    };
    c.num_suggestions = num(15, 3, 5)?;
    if c.num_suggestions == 4 {
        return Err("Вибери 3 або 5 підказок");
    }
    c.bar_height = num(16, 28, 72)? as i32;
    c.min_prefix = num(17, 1, 4)?;
    c.threshold = num(18, 0, 100)?;
    c.opacity = num(19, 100, 255)? as u8;
    c.accent = u32::from_str_radix(&field(h, 20), 16)
        .ok()
        .filter(|x| *x <= 0xffffff)
        .ok_or("Колір у форматі RRGGBB")?;
    c.exclude = field(h, 21).to_lowercase();
    c.mic = num(22, 0, 128)? as u32;
    c.mic_gain = num(25, 25, 300)? as u32;
    c.noise_gate = num(26, 0, 100)? as u32;
    c.voice_seconds = num(27, 60, 600)? as u32;
    if ![60, 300, 600].contains(&c.voice_seconds) {
        return Err("Тривалість: 60, 300 або 600 секунд");
    }
    c.voice_model = field(h, 28).to_lowercase();
    if !["tiny", "base", "small", "medium"].contains(&c.voice_model.as_str()) {
        return Err("Модель: tiny, base, small або medium");
    }
    c.voice_threads = num(29, 1, 32)? as u32;
    c.voice_send = checked(h, 35);
    c.voice_polish = checked(h, 36);
    c.openrouter_key = field(h, 30);
    c.openrouter_enabled = checked(h, 37) && !c.openrouter_key.is_empty();
    c.corrections = checked(h, 31);
    c.offline = checked(h, 32);
    c.cloud_first = checked(h, 86) && !c.offline;
    c.local_ai = checked(h, 38);
    c.smart_punct = checked(h, 33);
    c.learn_enabled = checked(h, 34);
    if c.gemini_api_key.is_empty() {
        c.gemini_enabled = false;
    }
    Ok(c)
}
fn test(name: &str, key: &str, model: &str) -> String {
    if key.is_empty() {
        return format!("{name} — ключ відсутній");
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(std::time::Duration::from_secs(7))
        .build();
    let req = if name == "Google" {
        agent
            .get(&format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}"
            ))
            .set("x-goog-api-key", key)
    } else {
        agent
            .get(&format!("https://api.groq.com/openai/v1/models/{model}"))
            .set("Authorization", &format!("Bearer {key}"))
    };
    let result = match req.call() {
        Ok(r) if r.status() == 200 => "модель доступна".into(),
        Err(ureq::Error::Status(429, _)) => "ліміт запитів".into(),
        Err(ureq::Error::Status(n, _)) => format!("HTTP {n}"),
        _ => "немає з’єднання".into(),
    };
    format!("{name} — {result}")
}

const WM_OFFLINE_INSTALLED: u32 = WM_APP + 51;
const WM_TEXT_INSTALLED: u32 = WM_APP + 52;
const WM_TEXT_FAILED: u32 = WM_APP + 53;
unsafe fn set_mode(h: HWND, id: i32) {
    for n in [84, 85, 86] {
        SetWindowLongPtrW(GetDlgItem(h, n), GWLP_USERDATA, (n == id) as isize);
    }
    SetWindowLongPtrW(GetDlgItem(h, 32), GWLP_USERDATA, (id == 85) as isize);
    refresh(h);
}
unsafe extern "system" fn proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_OFFLINE_INSTALLED => {
            let tier = ["tiny", "base", "small", "medium"]
                .get(w)
                .copied()
                .unwrap_or("base");
            SetWindowTextW(GetDlgItem(h, 28), wide(tier).as_ptr());
            set_mode(h, 85);
            return 0;
        }
        WM_TEXT_INSTALLED => {
            SetWindowLongPtrW(GetDlgItem(h, 38), GWLP_USERDATA, 1);
            SetWindowTextW(GetDlgItem(h, 87), wide("Локальна модель готова ✓").as_ptr());
            refresh(h);
            return 0;
        }
        WM_TEXT_FAILED => {
            SetWindowTextW(GetDlgItem(h, 87), wide("Встановити локальний AI").as_ptr());
            refresh(h);
            return 0;
        }
        WM_PAINT => {
            paint(h);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        WM_DRAWITEM => {
            if l != 0 {
                draw(h, l);
            }
            return 1;
        }
        WM_CTLCOLOREDIT => {
            SetTextColor(w as isize, super::TEXT_COLOR);
            SetBkColor(w as isize, 0x121214);
            return BRUSH.get();
        }
        WM_TIMER => {
            hover(h);
            skin::refresh_model_status(h);
            if PAGE.get() == 6 {
                if let Some(sh) = SHARED.get() {
                    if sh.dl_busy.load(Ordering::Acquire) == DL_VOICE {
                        let msg = sh
                            .ui
                            .lock()
                            .ok()
                            .and_then(|u| u.status.as_ref().map(|(s, _)| s.clone()))
                            .unwrap_or_default();
                        let b = GetDlgItem(h, 1105);
                        if field(h, 1105) != msg {
                            SetWindowTextW(b, wide(&msg).as_ptr());
                            InvalidateRect(b, ptr::null(), 0);
                        }
                    } else if field(h, 1105) != "Встановити й увімкнути" {
                        let b = GetDlgItem(h, 1105);
                        SetWindowTextW(b, wide("Встановити й увімкнути").as_ptr());
                        InvalidateRect(b, ptr::null(), 0);
                    }
                }
            }
            return 0;
        }
        WM_LBUTTONDOWN if ((l >> 16) & 65535) < px(80) as isize => {
            SendMessageW(h, WM_NCLBUTTONDOWN, 2, 0);
            return 0;
        }
        WM_DESTROY => {
            KillTimer(h, 1);
            PostQuitMessage(0);
            return 0;
        }
        WM_NCDESTROY => {
            skin::clear_paint_cache();
            for obj in [EDIT_FONT.replace(0), BRUSH.replace(0)] {
                if obj != 0 {
                    DeleteObject(obj);
                }
            }
        }
        WM_COMMAND if w >> 16 == 0x300 => {
            DIRTY.set(true);
            refresh(h);
            return 0;
        }
        WM_COMMAND if matches!(w >> 16, 0x100 | 0x200) => {
            InvalidateRect(h, ptr::null(), 0);
            return 0;
        }
        _ => {}
    }
    if msg == WM_COMMAND && w >> 16 == 0 {
        let id = w & 65535;
        if (200..209).contains(&id) {
            switch(h, id - 200);
            return 0;
        }
        if (84..=86).contains(&id) {
            set_mode(h, id as i32);
            DIRTY.set(true);
            return 0;
        }
        if id == 88 {
            note(h, &crate::router::summary());
            return 0;
        }
        if id == 87 {
            let Some(sh) = SHARED.get() else { return 0 };
            if let Err(active) = begin_download(&sh.dl_busy, DL_TEXT) {
                if active == DL_TEXT {
                    crate::local_ai::cancel();
                } else {
                    note(h, "Спочатку заверши інше завантаження.");
                }
                return 0;
            }
            if MessageBoxW(h,wide("Завантажити офіційний llama.cpp та Qwen 0.5B (~500 МБ)? Модель працює локально; якість української потребує перевірки.").as_ptr(),wide("Локальний AI").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{end_download(&sh.dl_busy,DL_TEXT);return 0;}
            let bg = sh.clone();
            SetWindowTextW(
                GetDlgItem(h, 87),
                wide("Завантаження… · скасувати").as_ptr(),
            );
            refresh(h);
            thread::spawn(move || {
                let result = crate::local_ai::install(|msg| set_status(&bg, Some(msg.into()), 60))
                    .and_then(|_| {
                        let mut cfg = bg.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        cfg.local_ai = true;
                        config::save_config(&cfg).map_err(|e| e.to_string())?;
                        let _ = bg.tx.send(InputEvent::Apply(cfg));
                        Ok(())
                    });
                end_download(&bg.dl_busy, DL_TEXT);
                match result {
                    Ok(()) => {
                        if IsWindow(h) != 0 {
                            PostMessageW(h, WM_TEXT_INSTALLED, 0, 0);
                        }
                        note(0, "Локальний AI встановлено й увімкнено.");
                    }
                    Err(e) => {
                        if IsWindow(h) != 0 {
                            PostMessageW(h, WM_TEXT_FAILED, 0, 0);
                        }
                        note(0, &e);
                    }
                }
            });
            return 0;
        }
        if (31..=38).contains(&id) {
            let b = GetDlgItem(h, id as i32);
            SetWindowLongPtrW(b, GWLP_USERDATA, (!checked(h, id as i32)) as isize);
            if id == 32 {
                set_mode(h, if checked(h, 32) { 85 } else { 84 });
            }
            DIRTY.set(true);
            refresh(h);
            return 0;
        }
        if matches!(id, 53 | 55 | 60..=64) {
            let field_id = if id < 60 { 15 } else { 20 };
            SetWindowTextW(GetDlgItem(h, field_id), wide(&field(h, id as i32)).as_ptr());
            DIRTY.set(true);
            refresh(h);
            return 0;
        }
        if matches!(id, 2 | 42 | 43) {
            DestroyWindow(h);
            return 0;
        }
        if (70..=79).contains(&id) {
            match id {
                70 | 71 => {
                    let gain = field(h, 25).parse::<i32>().unwrap_or(100);
                    SetWindowTextW(
                        GetDlgItem(h, 25),
                        wide(
                            &(gain + if id == 70 { -25 } else { 25 })
                                .clamp(25, 300)
                                .to_string(),
                        )
                        .as_ptr(),
                    );
                }
                72 => note(h, &crate::voice::mic_devices()),

                74 => {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg("https://aistudio.google.com/apikey")
                        .spawn();
                }
                75 => {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg("https://console.groq.com/keys")
                        .spawn();
                }
                76 => {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg("https://developers.cloudflare.com/workers-ai/get-started/rest-api/")
                        .spawn();
                }
                77 => {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg("https://openrouter.ai/keys")
                        .spawn();
                }
                78 => {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg("https://openrouter.ai/collections/free-models")
                        .spawn();
                }
                79 => {
                    let key = field(h, 30);
                    thread::spawn(move || {
                        let msg = if key.is_empty() {
                            "Ключ відсутній".into()
                        } else {
                            match ureq::AgentBuilder::new()
                                .redirects(0)
                                .timeout(std::time::Duration::from_secs(10))
                                .build()
                                .get("https://openrouter.ai/api/v1/key")
                                .set("Authorization", &format!("Bearer {key}"))
                                .call()
                            {
                                Ok(_) => "Ключ OpenRouter активний".into(),
                                Err(e) => format!("OpenRouter: {e}"),
                            }
                        };
                        note(0, &msg);
                    });
                }
                _ => {}
            }
            return 0;
        }
        if (80..=83).contains(&id) {
            let tier = ["tiny", "base", "small", "medium"][(id - 80) as usize];
            SetWindowTextW(GetDlgItem(h, 28), wide(tier).as_ptr());
            DIRTY.set(true);
            refresh(h);
            return 0;
        }
        if id == 1105 {
            let Some(sh) = SHARED.get() else { return 0 };
            if let Err(active) = begin_download(&sh.dl_busy, DL_VOICE) {
                if active == DL_VOICE {
                    crate::voice::cancel_download();
                    set_status(sh, Some("Скасування завантаження…".into()), 60);
                } else {
                    note(h, "Спочатку заверши інше завантаження.");
                }
                return 0;
            }
            let tier = field(h, 28).to_lowercase();
            if !["tiny", "base", "small", "medium"].contains(&tier.as_str()) {
                end_download(&sh.dl_busy, DL_VOICE);
                note(h, "Вибери модель");
                return 0;
            }
            let bg = sh.clone();
            thread::spawn(move || {
                let result = crate::voice::install_offline_whisper(&tier, |msg| {
                    set_status(&bg, Some(msg.to_string()), 60)
                });
                let result = result.and_then(|_| {
                    let mut cfg = bg.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    cfg.voice_model = tier.clone();
                    cfg.offline = true;
                    config::save_config(&cfg).map_err(|e| {
                        format!("Модель готова, але не вдалося зберегти параметри: {e}")
                    })?;
                    let _ = bg.tx.send(InputEvent::Apply(cfg));
                    Ok(())
                });
                end_download(&bg.dl_busy, DL_VOICE);
                match result {
                    Ok(()) => {
                        let index = ["tiny", "base", "small", "medium"]
                            .iter()
                            .position(|v| *v == tier.as_str())
                            .unwrap_or(1);
                        if IsWindow(h) != 0 {
                            PostMessageW(h, WM_OFFLINE_INSTALLED, index, 0);
                        }
                        note(
                            0,
                            "Готово! Офлайн-голос увімкнено. Gemini та API-ключі збережено.",
                        );
                        set_status(&bg, Some("Офлайн-модель готова".into()), 5);
                    }
                    Err(e) => note(0, &e),
                }
            });
            return 0;
        }
        if id >= 1000 {
            if PAUSED.get() && !matches!(id, 1103 | 1102) {
                note(h, "Спершу вимкни інкогніто в розділі «Приватність».");
                return 0;
            }
            if DIRTY.get()
                && MessageBoxW(
                    h,
                    wide("Закрити налаштування без збереження й виконати дію?").as_ptr(),
                    wide("Незбережені зміни").as_ptr(),
                    MB_YESNO | MB_DEFBUTTON2,
                ) != IDYES
            {
                return 0;
            }
            TASK.set(id as u32);
            DestroyWindow(h);
            return 0;
        }
        if id == 40 || id == 41 {
            let Some(sh) = SHARED.get() else { return 0 };
            let old = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let c = match values(h, old.clone()) {
                Ok(c) => c,
                Err(e) => {
                    note(h, e);
                    return 0;
                }
            };
            if id == 41 {
                thread::spawn(move || {
                    let a = test("Google", &c.gemini_api_key, &c.gemini_model);
                    let b = test("Groq", &c.groq_api_key, &c.groq_model);
                    note(0, &format!("{a}\n{b}"));
                });
                return 0;
            }
            if c.openrouter_enabled && (!old.openrouter_enabled||old.openrouter_key!=c.openrouter_key) && MessageBoxW(h,wide("OpenRouter отримуватиме до 8 останніх слів за низької впевненості локального прогнозу. Дозволити?").as_ptr(),wide("OpenRouter").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{return 0}
            if !c.offline && (old.offline||c.groq_api_key!=old.groq_api_key||c.gemini_api_key!=old.gemini_api_key||c.cf_api_token!=old.cf_api_token) && (!c.groq_api_key.is_empty()||!c.gemini_api_key.is_empty()||!c.cf_api_token.is_empty()) &&
                MessageBoxW(h,wide("За натисканням мікрофона аудіо може надсилатися налаштованим Gemini, Groq або Cloudflare. Дозволити?").as_ptr(),wide("Голос").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{return 0}
            if c.voice_polish && (!old.voice_polish||(!c.offline&&old.offline)||c.openrouter_enabled!=old.openrouter_enabled||c.openrouter_key!=old.openrouter_key||c.gemini_api_key!=old.gemini_api_key) && MessageBoxW(h,wide("Gemini та дозволений OpenRouter можуть отримати розпізнаний текст для виправлення. В офлайні текст не надсилається. Дозволити?").as_ptr(),wide("AI-корекція диктування").as_ptr(),MB_YESNO|MB_DEFBUTTON2)!=IDYES{return 0}
            if config::save_config(&c).is_err() {
                note(h, "Не вдалося записати конфігурацію або ключі");
                return 0;
            }
            for (name, before, after) in [
                ("Gemini", &old.gemini_api_key, &c.gemini_api_key),
                ("Groq", &old.groq_api_key, &c.groq_api_key),
                ("Cloudflare", &old.cf_api_token, &c.cf_api_token),
                ("OpenRouter", &old.openrouter_key, &c.openrouter_key),
            ] {
                if !before.is_empty() && after.is_empty() && crate::vault::store(name, "").is_err()
                {
                    note(h, "Не вдалося видалити ключ");
                    return 0;
                }
            }
            let _ = sh.tx.send(InputEvent::Apply(c));
            DestroyWindow(h);
            return 0;
        }
    }
    DefWindowProcW(h, msg, w, l)
}

use super::{
    CHAT, EXPORT, FOLDER, GEMINI, IMPORT, MENU_AUTOSTART, MENU_DOWNLOAD, MENU_OPEN_CFG,
    MENU_PROFILE, MENU_RELOAD, MENU_RESET_MEM, MENU_STATS,
};
#[path = "skin.rs"]
mod skin;
use skin::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;

fn tab(id: i32) -> Option<usize> {
    match id {
        15 | 17 | 31 | 33 | 34 | 53 | 55 => Some(0),
        16 | 19 | 20 | 60..=64 => Some(1),
        1001 | 1011..=1013 | 1099 => Some(2),
        11 | 12 | 13 | 14 | 18 | 22 | 23 | 24 | 32 | 36 | 41 | 1015 | 1106 | 74..=76 => Some(3),
        25..=29 | 35 | 70..=72 | 80..=83 | 1105 => Some(6),
        1017 => Some(7),
        30 | 37 | 38 | 77..=79 | 84..=88 => Some(8),
        21 | 1103 | 1004 => Some(4),
        1002 | 1005 | 1006 | 1014 | 1102 | 1104 => Some(5),
        _ => None,
    }
}
unsafe fn switch(h: HWND, page: usize) {
    if page >= NAV.len() {
        return;
    }
    PAGE.set(page);
    skin::refresh_model_status(h);
    let mut ctrl = GetWindow(h, GW_CHILD);
    while ctrl != 0 {
        let id = GetDlgCtrlID(ctrl);
        if let Some(t) = tab(id) {
            ShowWindow(
                ctrl,
                if t == page && id != 15 {
                    SW_SHOWNA
                } else {
                    SW_HIDE
                },
            );
        }
        ctrl = GetWindow(ctrl, GW_HWNDNEXT);
    }
    refresh(h);
}
// Compact native sheet: prefer a non-overlapping zone beside the keyboard, then above it.
fn menu_placement(work: RECT, blocked: Option<RECT>, dpi: f32) -> (f32, i32, i32) {
    const GAP: i32 = 8;
    let desired = 0.80 * dpi;
    let fit = |r: RECT| {
        desired
            .min((r.right - r.left).max(0) as f32 / W as f32)
            .min((r.bottom - r.top).max(0) as f32 / H as f32)
    };
    let area = RECT {
        left: work.left + GAP,
        top: work.top + GAP,
        right: work.right - GAP,
        bottom: work.bottom - GAP,
    };
    let whole = fit(area).max(0.30);
    let position = |r: RECT, scale: f32, x: i32, y: i32| {
        let w = (W as f32 * scale).round() as i32;
        let h = (H as f32 * scale).round() as i32;
        (
            scale,
            x.clamp(r.left, (r.right - w).max(r.left)),
            y.clamp(r.top, (r.bottom - h).max(r.top)),
        )
    };
    if let Some(b) = blocked {
        let zones = [
            RECT {
                right: b.left - GAP,
                ..area
            },
            RECT {
                bottom: b.top - GAP,
                ..area
            },
            RECT {
                left: b.right + GAP,
                ..area
            },
            RECT {
                top: b.bottom + GAP,
                ..area
            },
        ];
        let mut best = None;
        let mut scale = 0.0f32;
        for (i, r) in zones.into_iter().enumerate() {
            let f = fit(r);
            if f >= whole - 0.01 {
                return position(
                    r,
                    f,
                    if i == 0 {
                        r.right - (W as f32 * f).round() as i32
                    } else {
                        b.left
                    },
                    b.top - (H as f32 * f).round() as i32,
                );
            }
            if f > scale {
                scale = f;
                best = Some((i, r));
            }
        }
        // Preserve readability on small displays. If the keyboard covers almost everything,
        // keep the compact sheet inside the monitor, in front of the keyboard.
        if let Some((i, r)) = best {
            if scale >= 0.58 * dpi.min(1.0) {
                return position(
                    r,
                    scale,
                    if i == 0 {
                        r.right - (W as f32 * scale).round() as i32
                    } else {
                        b.left
                    },
                    b.top - (H as f32 * scale).round() as i32,
                );
            }
        }
        return position(
            area,
            whole,
            b.left - (W as f32 * whole).round() as i32,
            b.top - (H as f32 * whole).round() as i32,
        );
    }
    position(
        area,
        whole,
        area.left + (area.right - area.left - (W as f32 * whole).round() as i32) / 2,
        area.top + (area.bottom - area.top - (H as f32 * whole).round() as i32) / 2,
    )
}
unsafe fn build_window(c: Config) -> HWND {
    PAGE.set(0);
    TASK.set(0);
    DIRTY.set(false);
    HOVER.set(0);
    let inst = GetModuleHandleW(ptr::null());
    let class = wide("HvkOptionsV3");
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(proc);
    wc.hInstance = inst;
    wc.lpszClassName = class.as_ptr();
    wc.hCursor = LoadCursorW(0, IDC_ARROW);
    RegisterClassW(&wc);
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let mut anchor: RECT = std::mem::zeroed();
    let attached = SHARED
        .get()
        .is_some_and(|sh| GetWindowRect(sh.bar_hwnd.load(Ordering::Acquire), &mut anchor) != 0);
    if attached {
        pt = POINT {
            x: anchor.left + (anchor.right - anchor.left) / 2,
            y: anchor.top,
        };
    }
    let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut info: MONITORINFO = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(monitor, &mut info);
    let work = info.rcWork;
    let h = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_APPWINDOW,
        class.as_ptr(),
        wide("HVK AI Bar — Налаштування").as_ptr(),
        WS_POPUP | WS_CLIPCHILDREN | WS_SYSMENU,
        pt.x,
        pt.y,
        1,
        1,
        0,
        0,
        inst,
        ptr::null(),
    );
    if h == 0 {
        return 0;
    }
    let blocked = if attached {
        let mut k: RECT = std::mem::zeroed();
        if SHARED
            .get()
            .is_some_and(|sh| GetWindowRect(sh.hvk_hwnd.load(Ordering::Acquire), &mut k) != 0)
        {
            Some(RECT {
                left: anchor.left.min(k.left),
                top: anchor.top.min(k.top),
                right: anchor.right.max(k.right),
                bottom: anchor.bottom.max(k.bottom),
            })
        } else {
            Some(anchor)
        }
    } else {
        None
    };
    let (scale, x, anchor_y) =
        menu_placement(work, blocked, (GetDpiForWindow(h).max(96) as f32) / 96.0);
    SCALE.set(scale);
    SetWindowPos(h, HWND_TOPMOST, x, anchor_y, px(W), px(H), SWP_NOACTIVATE);
    let region = CreateRoundRectRgn(0, 0, px(W) + 1, px(H) + 1, px(28), px(28));
    if SetWindowRgn(h, region, 0) == 0 {
        DeleteObject(region);
    }
    EDIT_FONT.set(font(15, false, false));
    BRUSH.set(CreateSolidBrush(0x121214));
    let add = |id: i32, text: &str, x: i32, y: i32, w: i32, height: i32| {
        let edit = (11..=30).contains(&id);
        let style = if edit {
            128 | if matches!(id, 11 | 13 | 24 | 30) {
                32
            } else {
                0
            }
        } else {
            11
        };
        let ctrl = CreateWindowExW(
            0,
            wide(if edit { "EDIT" } else { "BUTTON" }).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_TABSTOP | style | if tab(id).is_none() { WS_VISIBLE } else { 0 },
            px(x),
            px(y),
            px(w),
            px(height),
            h,
            id as isize,
            inst,
            ptr::null(),
        );
        SendMessageW(ctrl, WM_SETFONT, EDIT_FONT.get() as usize, 0);
        if edit {
            SendMessageW(ctrl, 0xc5, 2048, 0);
        }
        ctrl
    };
    for (i, (_, name, _)) in NAV.iter().enumerate() {
        add(200 + i as i32, name, 12, 96 + 46 * i as i32, 180, 42);
    }
    add(
        MENU_PROFILE as i32,
        if c.profile == "work" {
            "Робочий  ⇄"
        } else {
            "Особистий  ⇄"
        },
        12,
        590,
        180,
        38,
    );
    add(43, "Закрити", W - 52, 18, 32, 32);
    let data = [
        c.gemini_api_key,
        c.gemini_model,
        c.groq_api_key,
        c.groq_model,
        c.num_suggestions.to_string(),
        c.bar_height.to_string(),
        c.min_prefix.to_string(),
        c.threshold.to_string(),
        c.opacity.to_string(),
        format!("{:06X}", c.accent),
        c.exclude,
        c.mic.to_string(),
        c.cf_account_id,
        c.cf_api_token,
        c.mic_gain.to_string(),
        c.noise_gate.to_string(),
        c.voice_seconds.to_string(),
        c.voice_model,
        c.voice_threads.to_string(),
        c.openrouter_key,
    ];
    for page in 0..NAV.len() {
        for &(id, row, _) in fields(page) {
            if page == 3 {
                let (fx, fy, fw) = match id {
                    11 => (COL1_X + 8, 310, COL_W - 16),
                    12 => (COL2_X + 8, 310, COL_W - 16),
                    13 => (COL1_X + 8, 368, COL_W - 16),
                    14 => (COL2_X + 8, 368, COL_W - 16),
                    23 => (COL1_X + 8, 426, COL_W - 16),
                    24 => (COL2_X + 8, 426, COL_W - 16),
                    18 => (COL1_X + 8, 516, 94),
                    22 => (COL1_X + 136, 516, 94),
                    _ => (COL1_X + 8, 310, COL_W - 16),
                };
                add(id, &data[(id - 11) as usize], fx, fy, fw, 20);
            } else {
                let (x, w) = if matches!(id, 21 | 30) {
                    (410, WIDTH - 208)
                } else {
                    (LEFT + WIDTH - 100, 76)
                };
                add(id, &data[(id - 11) as usize], x, y(row) + 15, w, 22);
            }
        }
    }
    for (id, row, label, on) in [
        (31, 2, "Підказувати виправлення", c.corrections),
        (33, 3, "Розумна пунктуація", c.smart_punct),
        (34, 4, "Навчатися під час набору", c.learn_enabled),
        (32, 0, "Розпізнавати офлайн  ·  whisper.cpp", c.offline),
        (
            35,
            5,
            "Автоматично надіслати Enter після диктування",
            c.voice_send,
        ),
        (36, 0, "AI-корекція голосу", c.voice_polish),
        (
            37,
            1,
            "OpenRouter: лише безкоштовний маршрутизатор",
            c.openrouter_enabled,
        ),
        (38, 4, "Локальна мовна модель · Qwen 0.5B", c.local_ai),
    ] {
        let (tx, tw, ty, th) = if id == 32 {
            (COL2_X, COL_W, 492, 34)
        } else if id == 36 {
            (COL2_X, COL_W, 530, 34)
        } else {
            (LEFT, WIDTH, y(row), 52)
        };
        let control = add(id, label, tx, ty, tw, th);
        SetWindowLongPtrW(control, GWLP_USERDATA, on as isize);
    }
    add(53, "3", LEFT + WIDTH - 122, y(0) + 9, 50, 34);
    add(55, "5", LEFT + WIDTH - 66, y(0) + 9, 50, 34);
    for (i, color) in COLORS.iter().enumerate() {
        add(
            60 + i as i32,
            &format!("{color:06X}"),
            LEFT + WIDTH - 305 + i as i32 * 37,
            y(4) + 10,
            32,
            32,
        );
    }
    for (id, row, label) in [
        (
            MENU_DOWNLOAD,
            0,
            "Оновити український та англійський словники",
        ),
        (CHAT, 1, "Навчити з діалогу"),
        (EXPORT, 2, "Експортувати пам’ять"),
        (IMPORT, 3, "Імпортувати пам’ять"),
        (1099, 4, "Відновити приховані слова"),
        (
            GEMINI,
            3,
            if c.gemini_enabled {
                "Вимкнути Gemini"
            } else {
                "Увімкнути Gemini"
            },
        ),
        (41, 4, "Перевірити API"),
        (
            1103,
            0,
            if PAUSED.get() {
                "Вимкнути інкогніто"
            } else {
                "Увімкнути інкогніто"
            },
        ),
        (MENU_STATS, 6, "Детальна статистика прогнозів"),
        (MENU_RESET_MEM, 4, "Скинути пам’ять профілю…"),
        (
            MENU_AUTOSTART,
            0,
            if config::is_autostart_enabled() {
                "Вимкнути автозапуск"
            } else {
                "Увімкнути автозапуск"
            },
        ),
        (FOLDER, 1, "Відкрити папку даних"),
        (MENU_OPEN_CFG, 2, "Редагувати config.ini"),
        (MENU_RELOAD, 3, "Перечитати параметри та словники"),
        (1102, 4, "Діагностика"),
    ] {
        {
            let (bx, by, bw, bh) = match id {
                GEMINI => (LEFT + 16, 222, 190, 28),
                41 => (LEFT + 216, 222, 190, 28),
                1102 => (LEFT, y(row), 250, 51),
                _ => (LEFT, y(row), WIDTH, 51),
            };
            add(id as i32, label, bx, by, bw, bh);
        }
    }
    add(1104, "Збірки на GitHub", LEFT + 260, y(4), WIDTH - 260, 51);
    add(1105, "Встановити й увімкнути", LEFT, 542, 260, 30);
    add(70, "−", LEFT + WIDTH - 206, y(0) + 10, 40, 32);
    add(71, "+", LEFT + WIDTH - 160, y(0) + 10, 40, 32);
    add(72, "Мікрофони", LEFT + 268, 542, 356, 30);
    for (i, tier) in ["tiny", "base", "small", "medium"].iter().enumerate() {
        add(
            80 + i as i32,
            tier,
            LEFT + 16 + 94 * i as i32,
            y(3) + 10,
            88,
            32,
        );
    }
    add(74, "Отримати ключ", COL1_X + 145, 282, 145, 19);
    add(75, "Отримати ключ", COL1_X + 145, 340, 145, 19);
    add(76, "Інструкція Token", COL2_X + 145, 398, 145, 19);
    add(77, "Створити ключ", LEFT, y(2), 206, 52);
    add(78, "Безкоштовні моделі", LEFT + 212, y(2), 206, 52);
    add(79, "Перевірити ключ", LEFT + 424, y(2), WIDTH - 424, 52);
    for (id, label, x) in [
        (84, "Автоматичний", LEFT),
        (85, "Офлайн", LEFT + 212),
        (86, "Хмарний", LEFT + 424),
    ] {
        let b = add(id, label, x, y(3), 206, 52);
        SetWindowLongPtrW(
            b,
            GWLP_USERDATA,
            (if c.offline {
                id == 85
            } else if c.cloud_first {
                id == 86
            } else {
                id == 84
            }) as isize,
        );
    }
    add(
        87,
        if crate::local_ai::ready() {
            "Локальна модель готова ✓"
        } else {
            "Встановити локальний AI · ~500 МБ"
        },
        LEFT,
        y(5),
        WIDTH,
        52,
    );
    add(88, "Квоти, помилки та швидкість AI", LEFT, y(6), WIDTH, 52);
    add(1106, "Статистика квот", LEFT + 416, 222, 192, 28);
    add(42, "Скасувати", W - 278, 590, 118, 38);
    add(40, "Зберегти", W - 150, 590, 124, 38);
    switch(h, if PAUSED.get() { 4 } else { 0 });
    DIRTY.set(false);
    SetTimer(h, 1, 60, None);
    h
}

pub fn open(sh: Arc<AppShared>) {
    if sh.voice.is_busy()
        || sh.voice.is_recording()
        || sh.dl_busy.load(Ordering::Acquire) != DL_IDLE
    {
        set_status(&sh, Some("Заверш поточну операцію".into()), 3);
        return;
    }
    if sh.editing.swap(true, Ordering::AcqRel) {
        return;
    }
    let paused = sh.suspended.swap(true, Ordering::AcqRel);
    sh.ai_req_id.fetch_add(1, Ordering::AcqRel);
    let _ = sh.tx.send(InputEvent::ResetHistory);
    thread::spawn(move || unsafe {
        let c = sh.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone();
        PAUSED.set(paused);
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = sh.tx.send(InputEvent::ShowStats(tx));
        PRED_STATS.with(|p| {
            *p.borrow_mut() = rx
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap_or_default()
        });
        VOICE_STATS.with(|p| {
            *p.borrow_mut() = [1, 7, 30]
                .iter()
                .map(|days| crate::voice::history_summary(*days))
                .collect()
        });
        let h = build_window(c);
        if h != 0 {
            if AnimateWindow(h, 120, AW_HOR_POSITIVE | AW_SLIDE) == 0 {
                ShowWindow(h, SW_SHOW);
            }
            SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetForegroundWindow(h);
            SetFocus(GetDlgItem(h, 200 + PAGE.get() as i32));
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, 0, 0, 0) > 0 {
                if m.message == WM_KEYDOWN && m.wParam == 27 {
                    DestroyWindow(h);
                    continue;
                }
                if IsDialogMessageW(h, &m) == 0 {
                    TranslateMessage(&m);
                    DispatchMessageW(&m);
                }
            }
        }
        sh.mods_down.store(0, Ordering::Release);
        sh.suspended.store(paused, Ordering::Release);
        sh.editing.store(false, Ordering::Release);
        if TASK.get() != 0 {
            PostMessageW(
                sh.bar_hwnd.load(Ordering::Acquire),
                super::WM_PANEL_COMMAND,
                TASK.get() as usize,
                0,
            );
        }
    });
}
#[test]
fn model_names() {
    assert!(model("gemini-3.5-flash-lite"));
    assert!(!model("../bad?x"));
}

#[test]
fn native_dialog_roundtrip() {
    unsafe {
        let h = build_window(Config::default());
        assert_ne!(h, 0);
        for id in (11..=30).chain(31..=37).chain(40..=42) {
            assert_ne!(GetDlgItem(h, id), 0, "field {id}");
        }
        for id in [11, 13] {
            assert_ne!(GetWindowLongW(GetDlgItem(h, id), GWL_STYLE) & 32, 0);
        }
        for id in [
            1001, 1002, 1004, 1005, 1006, 1011, 1012, 1013, 1014, 1015, 1017, 1099, 1102, 1103,
            1104, 1105, 1106,
        ] {
            assert_ne!(GetDlgItem(h, id), 0, "command {id}");
        }
        for page in 0..NAV.len() {
            SendMessageW(h, WM_COMMAND, 200 + page, 0);
            assert_eq!(PAGE.get(), page);
            for id in 11..=22 {
                assert_eq!(
                    GetWindowLongW(GetDlgItem(h, id), GWL_STYLE) as u32 & WS_VISIBLE != 0,
                    tab(id) == Some(page) && id != 15
                );
            }
        }
        switch(h, 0);
        SendMessageW(h, WM_COMMAND, 55, 0);
        assert_eq!(field(h, 15), "5");
        SendMessageW(h, WM_COMMAND, 53, 0);
        SendMessageW(h, WM_COMMAND, 31, 0);
        assert!(!checked(h, 31));
        SendMessageW(h, WM_COMMAND, 31, 0);
        let c = values(h, Config::default()).unwrap();
        assert_eq!(c.min_prefix, 2);
        assert!(c.learn_enabled && c.corrections && !c.offline);
        SendMessageW(h, WM_COMMAND, 85, 0);
        assert!(values(h, Config::default()).unwrap().offline);
        SendMessageW(h, WM_COMMAND, 86, 0);
        let mode = values(h, Config::default()).unwrap();
        assert!(mode.cloud_first && !mode.offline);
        SendMessageW(h, WM_COMMAND, 84, 0);
        SetWindowTextW(GetDlgItem(h, 15), wide("4").as_ptr());
        assert!(values(h, c).is_err());
        DestroyWindow(h);
    }
}

#[test]
fn compact_menu_avoids_keyboard() {
    let work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    for b in [
        RECT {
            left: 500,
            top: 454,
            right: 1700,
            bottom: 1040,
        },
        RECT {
            left: 20,
            top: 750,
            right: 1500,
            bottom: 1040,
        },
        RECT {
            left: 1250,
            top: 360,
            right: 1900,
            bottom: 1040,
        },
    ] {
        let (s, x, y) = menu_placement(work, Some(b), 1.0);
        let w = (W as f32 * s).round() as i32;
        let h = (H as f32 * s).round() as i32;
        assert!(w <= 704 && h <= 512);
        assert!(x >= work.left && y >= work.top && x + w <= work.right && y + h <= work.bottom);
        assert!(x + w <= b.left || x >= b.right || y + h <= b.top || y >= b.bottom);
    }
}
