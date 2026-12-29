use super::super::{AI_COLOR, BTN_HOVER, PAUSE_COLOR, TEXT_COLOR};
use super::{checked, field, wide};
use crate::voice;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    time::{Duration, Instant},
};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub const W: i32 = 880;
pub const H: i32 = 640;
pub const NAV: [(&str, &str, &str); 9] = [
    (
        "\u{e765}",
        "Підказки",
        "Вибери, як клавіатура доповнює твої слова.",
    ),
    (
        "\u{e790}",
        "Вигляд",
        "Зміни вигляд панелі та переглянь результат.",
    ),
    (
        "\u{e82d}",
        "Словники",
        "Керуй словниками й пам’яттю поточного профілю.",
    ),
    (
        "\u{e720}",
        "Голос і API",
        "Голос: локальна модель та резервні API.",
    ),
    (
        "\u{e72e}",
        "Приватність",
        "Визнач, у яких програмах підказки мають бути вимкнені.",
    ),
    (
        "\u{e713}",
        "Система",
        "Запуск, файли програми та діагностика.",
    ),
    (
        "\u{e720}",
        "Мікрофон",
        "Чутливість, тривалість, запис та локальна модель.",
    ),
    (
        "\u{e9d2}",
        "Статистика",
        "Результати локальної моделі й голосового введення.",
    ),
    (
        "\u{e774}",
        "AI Engine",
        "Автоматичний, офлайн або хмарний режим.",
    ),
];
pub const COLORS: [u32; 5] = [0x99ffcc, 0x4fc3f7, 0xc792ea, 0xffbb82, 0xff8fa3];
pub const BASE: u32 = 0x161618;
const SIDE_BG: u32 = 0x1c1c1e;
const CARD_BG: u32 = 0x222225;
const CARD_EDGE: u32 = 0x333338;
const SUB: u32 = 0x9e9ea7;
const EDGE: u32 = 0x3d3d44;
const DARK: u32 = 0x121214;
const TRACK_BG: u32 = 0x2f2f35;

thread_local! {
    pub static PAGE:Cell<usize>=const{Cell::new(0)};
    pub static PRED_STATS:std::cell::RefCell<String>=const{std::cell::RefCell::new(String::new())};
    pub static VOICE_STATS:std::cell::RefCell<Vec<String>>=const{std::cell::RefCell::new(Vec::new())};
    pub static SCALE:Cell<f32>=const{Cell::new(1.0)};
    pub static HOVER:Cell<HWND>=const{Cell::new(0)};
    pub static EDIT_FONT:Cell<isize>=const{Cell::new(0)};
    pub static BRUSH:Cell<isize>=const{Cell::new(0)};
    pub static TASK:Cell<u32>=const{Cell::new(0)};
    pub static PAUSED:Cell<bool>=const{Cell::new(false)};
    pub static DIRTY:Cell<bool>=const{Cell::new(false)};
    static FONTS:RefCell<HashMap<(i32,u8,u32),isize>>=RefCell::new(HashMap::new());
    static BRUSHES:RefCell<HashMap<u32,isize>>=RefCell::new(HashMap::new());
    static PENS:RefCell<HashMap<u32,isize>>=RefCell::new(HashMap::new());
    static MODEL_STATUS:RefCell<Option<(String,bool,Instant)>>=const{RefCell::new(None)};
}

pub fn px(n: i32) -> i32 {
    (n as f32 * SCALE.get()).round() as i32
}
pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: px(x),
        top: px(y),
        right: px(x + w),
        bottom: px(y + h),
    }
}
pub unsafe fn font(size: i32, bold: bool, icon: bool) -> isize {
    CreateFontW(
        -((size as f32 * SCALE.get() * 1.10).round() as i32).max(9),
        0,
        0,
        0,
        if bold { 600 } else { 400 },
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        wide(if icon {
            "Segoe MDL2 Assets"
        } else {
            "Segoe UI"
        })
        .as_ptr(),
    )
}
unsafe fn cached<K: std::hash::Hash + Eq>(
    m: &RefCell<HashMap<K, isize>>,
    k: K,
    make: impl FnOnce() -> isize,
) -> isize {
    let mut m = m.borrow_mut();
    if let Some(&h) = m.get(&k) {
        return h;
    }
    if m.len() >= 64 {
        for (_, h) in m.drain() {
            DeleteObject(h);
        }
    }
    let h = make();
    if h != 0 {
        m.insert(k, h);
    }
    h
}
pub unsafe fn clear_paint_cache() {
    FONTS.with(|m| {
        for (_, h) in m.borrow_mut().drain() {
            DeleteObject(h);
        }
    });
    BRUSHES.with(|m| {
        for (_, h) in m.borrow_mut().drain() {
            DeleteObject(h);
        }
    });
    PENS.with(|m| {
        for (_, h) in m.borrow_mut().drain() {
            DeleteObject(h);
        }
    });
    MODEL_STATUS.with(|s| *s.borrow_mut() = None);
}
pub unsafe fn refresh_model_status(h: HWND) {
    if PAGE.get() != 6 {
        return;
    }
    let tier = field(h, 28);
    let changed = MODEL_STATUS.with(|s| {
        let mut s = s.borrow_mut();
        if s.as_ref()
            .is_some_and(|(k, _, t)| k == &tier && t.elapsed() < Duration::from_secs(1))
        {
            return false;
        }
        let ready = voice::model_ready(&tier);
        let changed = s
            .as_ref()
            .map(|(k, v, _)| k != &tier || *v != ready)
            .unwrap_or(true);
        *s = Some((tier, ready, Instant::now()));
        changed
    });
    if changed {
        InvalidateRect(h, std::ptr::null(), 0);
    }
}
fn bgr(col: u32) -> u32 {
    col.swap_bytes() >> 8
}
unsafe fn accent(h: HWND) -> u32 {
    let n = u32::from_str_radix(&field(h, 20), 16).unwrap_or(0x99ffcc);
    let c = bgr(n);
    if luminosity(c) < 75 {
        bgr(0x99ffcc)
    } else {
        c
    }
}
fn luminosity(c: u32) -> u32 {
    ((c & 255) * 3 + ((c >> 8) & 255) * 6 + ((c >> 16) & 255)) / 10
}
unsafe fn fill(dc: HDC, r: RECT, c: u32) {
    let brush = BRUSHES.with(|m| cached(m, c, || CreateSolidBrush(c)));
    FillRect(dc, &r, brush);
}
unsafe fn rounded(dc: HDC, r: RECT, c: u32, edge: u32, rad: i32) {
    let pen = PENS.with(|m| cached(m, edge, || CreatePen(PS_SOLID, 1, edge)));
    let brush = BRUSHES.with(|m| cached(m, c, || CreateSolidBrush(c)));
    let p = SelectObject(dc, pen);
    let b = SelectObject(dc, brush);
    RoundRect(
        dc,
        r.left,
        r.top,
        r.right,
        r.bottom,
        px(rad * 2),
        px(rad * 2),
    );
    SelectObject(dc, p);
    SelectObject(dc, b);
    // Cached handles are retained until the dialog closes.
}
unsafe fn label(dc: HDC, mut r: RECT, s: &str, c: u32, size: i32, weight: u8, center: bool) {
    let f = FONTS.with(|m| {
        cached(m, (size, weight, SCALE.get().to_bits()), || {
            font(size, weight == 1, weight == 2)
        })
    });
    let old = SelectObject(dc, f);
    SetBkMode(dc, 1);
    SetTextColor(dc, c);
    let mut t = wide(s);
    DrawTextW(
        dc,
        t.as_mut_ptr(),
        -1,
        &mut r,
        DT_SINGLELINE
            | DT_VCENTER
            | DT_END_ELLIPSIS
            | DT_NOPREFIX
            | if center { DT_CENTER } else { 0 },
    );
    SelectObject(dc, old);
}

pub const LEFT: i32 = 228;
pub const WIDTH: i32 = 624;
pub fn y(i: i32) -> i32 {
    106 + i * 62
}

// Two-column layout geometry for Page 3 ("Голос і API")
pub const COL_W: i32 = 290;
pub const COL1_X: i32 = LEFT + 16;
pub const COL2_X: i32 = LEFT + 16 + COL_W + 12;

pub fn fields(page: usize) -> &'static [(i32, i32, &'static str)] {
    match page {
        0 => &[
            (15, 0, "Кількість підказок"),
            (17, 1, "Починати з літер  ·  1–4"),
        ],
        1 => &[
            (16, 2, "Висота панелі  ·  28–72 пкс"),
            (19, 3, "Непрозорість  ·  100–255"),
            (20, 4, "Акцент  ·  HEX"),
        ],
        3 => &[
            (11, 0, "Gemini API Key"),
            (12, 1, "Gemini модель"),
            (13, 2, "Groq API Key"),
            (14, 3, "Groq модель"),
            (23, 4, "Cloudflare Account ID"),
            (24, 5, "Cloudflare API Token"),
            (18, 6, "Поріг Gemini (0–100%)"),
            (22, 7, "Індекс мікрофона (0–128)"),
        ],
        4 => &[(21, 1, "Винятки")],
        6 => &[
            (25, 0, "Чутливість (%) · 25–300"),
            (26, 1, "Шумовий поріг (0–100)"),
            (27, 2, "Максимум: 60 / 300 / 600 секунд"),
            (28, 3, ""),
            (29, 4, "Потоки CPU · 1–32"),
        ],
        8 => &[(30, 0, "OpenRouter API Key")],
        _ => &[],
    }
}

unsafe fn draw_quota_bar(
    d: HDC,
    x: i32,
    top: i32,
    w: i32,
    title: &str,
    used: u32,
    limit: u32,
    unit: &str,
    bar_color: u32,
) {
    let pct = if limit > 0 {
        ((used as f32 / limit as f32) * 100.0).min(100.0) as i32
    } else {
        0
    };
    let info = format!("{title}: {used} / {limit} {unit}");
    label(d, rect(x, top, w - 60, 18), &info, TEXT_COLOR, 12, 0, false);
    let pct_str = format!("{pct}%");
    let mut pr = rect(x + w - 56, top, 56, 18);
    let f = font(12, true, false);
    let old = SelectObject(d, f);
    SetBkMode(d, 1);
    SetTextColor(d, bar_color);
    let mut t = wide(&pct_str);
    DrawTextW(
        d,
        t.as_mut_ptr(),
        -1,
        &mut pr,
        DT_SINGLELINE | DT_VCENTER | DT_RIGHT | DT_NOPREFIX,
    );
    SelectObject(d, old);
    DeleteObject(f);

    rounded(d, rect(x, top + 20, w, 6), TRACK_BG, TRACK_BG, 3);
    let fill_w = ((w as f32) * (pct as f32 / 100.0)).round() as i32;
    if fill_w > 2 {
        rounded(
            d,
            rect(x, top + 20, fill_w.max(6), 6),
            bar_color,
            bar_color,
            3,
        );
    }
}

unsafe fn body(h: HWND, d: HDC) {
    let a = accent(h);
    let page = PAGE.get();
    fill(d, rect(0, 0, W, H), BASE);
    fill(d, rect(0, 0, 204, H), SIDE_BG);
    fill(d, rect(203, 0, 1, H), CARD_EDGE);

    // Brand header
    rounded(d, rect(20, 24, 36, 36), a, a, 10);
    label(d, rect(20, 24, 36, 36), "\u{e720}", DARK, 20, 2, true);
    label(
        d,
        rect(66, 18, 130, 27),
        "HVK AI Bar",
        TEXT_COLOR,
        17,
        1,
        false,
    );
    label(d, rect(67, 43, 128, 18), "Налаштування", SUB, 12, 0, false);
    fill(d, rect(18, 78, 168, 1), CARD_EDGE);

    // Page Title
    label(
        d,
        rect(LEFT, 20, 520, 34),
        NAV[page].1,
        TEXT_COLOR,
        24,
        1,
        false,
    );
    label(d, rect(LEFT, 56, WIDTH, 20), NAV[page].2, SUB, 13, 0, false);

    if page == 3 {
        // Card 1: Quota & Chain Dashboard
        rounded(d, rect(LEFT, 88, WIDTH, 174), CARD_BG, CARD_EDGE, 12);
        label(
            d,
            rect(LEFT + 16, 98, WIDTH - 32, 20),
            "Локальні обмеження API · режим у AI Engine",
            TEXT_COLOR,
            13,
            1,
            false,
        );
        let stats = voice::load_stats();
        draw_quota_bar(
            d,
            LEFT + 16,
            124,
            WIDTH - 32,
            "1. Gemini",
            stats.gemini_used,
            voice::GEMINI_DAILY_LIMIT,
            "зап./день",
            bgr(0x4fc3f7),
        );
        draw_quota_bar(
            d,
            LEFT + 16,
            156,
            WIDTH - 32,
            "2. Groq",
            stats.groq_used,
            voice::GROQ_DAILY_LIMIT,
            "зап./день",
            bgr(0xc792ea),
        );
        draw_quota_bar(
            d,
            LEFT + 16,
            188,
            WIDTH - 32,
            "3. Cloudflare",
            stats.cf_neurons_used,
            voice::CF_DAILY_NEURONS,
            "нейр./день",
            bgr(0xffbb82),
        );
        // Buttons inside Card 1 are placed at y=220 (GEMINI, 41)

        // Card 2: Two-column API Keys & Models
        rounded(d, rect(LEFT, 274, WIDTH, 196), CARD_BG, CARD_EDGE, 12);
        let rows = [
            (COL1_X, 284, "Gemini API Key", 11),
            (COL2_X, 284, "Gemini модель", 12),
            (COL1_X, 342, "Groq API Key", 13),
            (COL2_X, 342, "Groq модель", 14),
            (COL1_X, 400, "Cloudflare Account ID", 23),
            (COL2_X, 400, "Cloudflare API Token", 24),
        ];
        for (fx, fy, title, id) in rows {
            label(d, rect(fx, fy, COL_W, 18), title, SUB, 12, 0, false);
            let focus =
                windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == GetDlgItem(h, id);
            rounded(
                d,
                rect(fx, fy + 20, COL_W, 32),
                DARK,
                if focus { a } else { EDGE },
                7,
            );
        }

        // Card 3: Mic, Threshold, Offline whisper.cpp
        rounded(d, rect(LEFT, 482, WIDTH, 92), CARD_BG, CARD_EDGE, 12);
        label(
            d,
            rect(COL1_X, 492, 135, 18),
            "Поріг Gemini (%)",
            SUB,
            12,
            0,
            false,
        );
        let f18 = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == GetDlgItem(h, 18);
        rounded(
            d,
            rect(COL1_X, 512, 110, 28),
            DARK,
            if f18 { a } else { EDGE },
            6,
        );

        label(
            d,
            rect(COL1_X + 128, 492, 160, 18),
            "Мікрофон (0–128)",
            SUB,
            12,
            0,
            false,
        );
        let f22 = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == GetDlgItem(h, 22);
        rounded(
            d,
            rect(COL1_X + 128, 512, 110, 28),
            DARK,
            if f22 { a } else { EDGE },
            6,
        );
    } else if page == 7 {
        rounded(d, rect(LEFT, 96, WIDTH, 216), CARD_BG, CARD_EDGE, 12);
        label(
            d,
            rect(LEFT + 16, 103, WIDTH - 32, 26),
            "Прогнозування · профіль",
            a,
            16,
            1,
            false,
        );
        PRED_STATS.with(|p| {
            for (i, line) in p.borrow().lines().take(7).enumerate() {
                label(
                    d,
                    rect(LEFT + 16, 137 + 22 * i as i32, WIDTH - 32, 22),
                    line,
                    TEXT_COLOR,
                    14,
                    0,
                    false,
                );
            }
        });
        rounded(d, rect(LEFT, 322, WIDTH, 148), CARD_BG, CARD_EDGE, 12);
        label(
            d,
            rect(LEFT + 16, 330, WIDTH - 32, 25),
            "Голос · історія",
            a,
            16,
            1,
            false,
        );
        VOICE_STATS.with(|p| {
            for (i, line) in p.borrow().iter().enumerate() {
                label(
                    d,
                    rect(LEFT + 16, 361 + i as i32 * 30, WIDTH - 32, 27),
                    &format!("{}: {line}", ["Сьогодні", "7 днів", "30 днів"][i]),
                    TEXT_COLOR,
                    13,
                    0,
                    false,
                );
            }
        });
    } else {
        for &(id, row, title) in fields(page) {
            let top = y(row);
            rounded(d, rect(LEFT, top, WIDTH, 52), CARD_BG, CARD_EDGE, 10);
            let long = matches!(id, 21 | 30);
            label(
                d,
                rect(LEFT + 16, top, if long { 148 } else { 340 }, 52),
                title,
                TEXT_COLOR,
                14,
                0,
                false,
            );
            if id != 15 {
                let (x, w) = if long {
                    (400, WIDTH - 192)
                } else {
                    (LEFT + WIDTH - 108, 92)
                };
                let focus = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus()
                    == GetDlgItem(h, id);
                rounded(
                    d,
                    rect(x, top + 9, w, 34),
                    DARK,
                    if focus { a } else { EDGE },
                    7,
                );
            }
        }
        if page == 6 {
            rounded(d, rect(LEFT, y(6), WIDTH, 52), CARD_BG, CARD_EDGE, 10);
            label(
                d,
                rect(LEFT + 16, y(6), WIDTH - 32, 52),
                "Аудіо тимчасове · автоматичне видалення",
                SUB,
                14,
                0,
                false,
            );
            let tier = field(h, 28);
            let size = match tier.as_str() {
                "tiny" => "31 МБ",
                "small" => "488 МБ",
                "medium" => "539 МБ",
                _ => "60 МБ",
            };
            let ready = MODEL_STATUS.with(|s| {
                s.borrow()
                    .as_ref()
                    .is_some_and(|(k, v, _)| k == &tier && *v)
            });
            label(
                d,
                rect(LEFT + 405, y(3) + 9, 108, 34),
                &format!("{size} {}", if ready { "✓" } else { "↓" }),
                if ready { a } else { SUB },
                12,
                1,
                true,
            );
        }
        if page == 1 {
            let n = if field(h, 15) == "5" { 5 } else { 3 };
            let height = field(h, 16).parse::<i32>().unwrap_or(38).clamp(28, 72);
            let opacity = field(h, 19).parse::<u32>().unwrap_or(255).clamp(100, 255);
            let demo = if n == 3 {
                vec!["просто", "привіт", "приємно"]
            } else {
                vec!["проте", "просто", "привіт", "приємно", "прошу"]
            };
            rounded(d, rect(LEFT, 106, WIDTH, 109), SIDE_BG, CARD_EDGE, 12);
            let w = (WIDTH - 24) / n;
            for i in 0..n {
                let center = i == n / 2;
                let r = rect(LEFT + 12 + w * i, 160 - height / 2, w - 3, height);
                let c = if center { 0x3a3636 } else { CARD_BG };
                let blend = |v: u32| {
                    let mut out = 0;
                    for shift in [0, 8, 16] {
                        out |=
                            ((((v >> shift) & 255) * opacity + 30 * (255 - opacity)) / 255) << shift
                    }
                    out
                };
                rounded(d, r, blend(c), blend(c), 5);
                let raw = field(h, 20);
                label(
                    d,
                    r,
                    demo[i as usize],
                    blend(if center {
                        bgr(u32::from_str_radix(&raw, 16).unwrap_or(0x99ffcc))
                    } else {
                        TEXT_COLOR
                    }),
                    15,
                    1,
                    true,
                );
            }
        }
        let hint = match page {
            0 => "Найімовірніший варіант з’являється посередині.",
            1 => "Власний колір можна ввести шістьма цифрами HEX.",
            2 => "Експорт може містити приватні слова й фрази.",
            6 => "Моделі: tiny (швидка), base, small, medium (точніша).",
            8 => "Безкоштовні моделі мають змінні ліміти; текст надсилається лише за згодою.",
            4 => "Назви програм розділяй крапкою з комою, наприклад mail.exe;chat.exe.",
            _ => "Конфігурацію та словники можна перечитати без перезапуску.",
        };
        if page != 6 && page != 8 {
            label(d, rect(LEFT, 470, WIDTH, 26), hint, SUB, 13, 0, false);
        }
    }

    // Bottom footer bar
    fill(d, rect(LEFT, 580, WIDTH, 1), CARD_EDGE);
    label(
        d,
        rect(LEFT, 592, 280, 34),
        if DIRTY.get() {
            "Є незбережені зміни"
        } else {
            "Зміни діють після збереження"
        },
        if DIRTY.get() { a } else { SUB },
        13,
        0,
        false,
    );
    fill(d, rect(18, 580, 168, 1), CARD_EDGE);
}

pub unsafe fn paint(h: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(h, &mut ps);
    let mem = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, px(W), px(H));
    let old = SelectObject(mem, bmp);
    body(h, mem);
    BitBlt(dc, 0, 0, px(W), px(H), mem, 0, 0, SRCCOPY);
    SelectObject(mem, old);
    DeleteObject(bmp);
    DeleteDC(mem);
    EndPaint(h, &ps);
}

#[repr(C)]
struct Item {
    kind: u32,
    id: u32,
    index: u32,
    action: u32,
    state: u32,
    hwnd: HWND,
    dc: HDC,
    rect: RECT,
    data: usize,
}

pub unsafe fn draw(h: HWND, l: LPARAM) {
    let it = &*(l as *const Item);
    let id = it.id as i32;
    let d = it.dc;
    let r = it.rect;
    let a = accent(h);
    let text = field(h, id);
    let hover = HOVER.get() == it.hwnd;
    let bg = if it.state & 1 != 0 {
        0x44444c
    } else if hover {
        BTN_HOVER
    } else {
        CARD_BG
    };
    let focus = it.state & 16 != 0;
    let edge = if focus { a } else { CARD_EDGE };
    let nav = (200..209).contains(&id);
    let side = nav || id == super::super::MENU_PROFILE as i32;
    let in_card = matches!(id, 32 | 41 | 1015 | 1105 | 1106);
    fill(
        d,
        r,
        if side {
            SIDE_BG
        } else if in_card {
            CARD_BG
        } else {
            BASE
        },
    );
    let w = ((r.right - r.left) as f32 / SCALE.get()).round() as i32;
    let height = ((r.bottom - r.top) as f32 / SCALE.get()).round() as i32;
    if side {
        let active = nav && PAGE.get() == (id - 200) as usize;
        let c = if active { a } else { TEXT_COLOR };
        let back = if active {
            0x24332c
        } else if hover {
            0x28282c
        } else {
            SIDE_BG
        };
        let bd = if active {
            a
        } else if focus {
            a
        } else {
            back
        };
        rounded(d, r, back, bd, 9);
        if active {
            rounded(d, rect(2, 10, 3, 22), a, a, 2);
        }
        label(
            d,
            rect(10, 0, 26, height),
            if nav {
                NAV[(id - 200) as usize].0
            } else {
                "\u{e77b}"
            },
            if active { a } else { SUB },
            16,
            2,
            true,
        );
        label(
            d,
            rect(44, 0, w - 50, height),
            &text,
            c,
            14,
            if active { 1 } else { 0 },
            false,
        );
    } else if (84..=86).contains(&id) {
        let active = checked(h, id);
        rounded(
            d,
            rect(0, 0, w, height),
            if active { a } else { CARD_BG },
            if active { a } else { EDGE },
            10,
        );
        label(
            d,
            rect(0, 0, w, height),
            &text,
            if active { DARK } else { TEXT_COLOR },
            14,
            1,
            true,
        );
    } else if (31..=38).contains(&id) {
        let toggle_bg = if id == 32 { CARD_BG } else { bg };
        let toggle_edge = if id == 32 { CARD_BG } else { edge };
        rounded(d, r, toggle_bg, toggle_edge, 9);
        label(
            d,
            rect(12, 0, w - 72, height),
            &text,
            TEXT_COLOR,
            if id == 32 { 13 } else { 14 },
            0,
            false,
        );
        let on = checked(h, id);
        let track = if on { a } else { 0x55555c };
        let ty = (height - 22) / 2;
        rounded(d, rect(w - 54, ty, 44, 22), track, track, 11);
        let dot = if on { DARK } else { TEXT_COLOR };
        rounded(
            d,
            rect(w - if on { 30 } else { 51 }, ty + 3, 16, 16),
            dot,
            dot,
            8,
        );
    } else if (60..65).contains(&id) {
        let color = COLORS[(id - 60) as usize];
        let active = field(h, 20).eq_ignore_ascii_case(&format!("{color:06X}"));
        fill(d, r, CARD_BG);
        rounded(
            d,
            rect(3, 3, 26, 26),
            bgr(color),
            if hover || focus {
                TEXT_COLOR
            } else {
                bgr(color)
            },
            14,
        );
        if active {
            label(d, r, "\u{e73e}", DARK, 14, 2, true);
        }
    } else if id == 53 || id == 55 {
        fill(d, r, CARD_BG);
        let selected = field(h, 15) == text;
        rounded(
            d,
            r,
            if selected { a } else { DARK },
            if selected { a } else { edge },
            7,
        );
        label(
            d,
            r,
            &text,
            if selected { DARK } else { TEXT_COLOR },
            14,
            1,
            true,
        );
    } else if id == 43 {
        if hover || focus {
            rounded(d, r, BTN_HOVER, edge, 8);
        }
        label(d, r, "\u{e711}", TEXT_COLOR, 14, 2, true);
    } else if id == 40 || id == 42 {
        let primary = id == 40;
        let c = if primary {
            if hover {
                0xbaffdc
            } else {
                a
            }
        } else {
            bg
        };
        rounded(d, r, c, if primary && !focus { a } else { edge }, 9);
        label(
            d,
            r,
            &text,
            if primary { DARK } else { TEXT_COLOR },
            14,
            1,
            true,
        );
    } else if (80..=83).contains(&id) {
        let selected = field(h, 28) == text;
        rounded(
            d,
            r,
            if selected { a } else { DARK },
            if selected { a } else { edge },
            8,
        );
        label(
            d,
            r,
            &text,
            if selected { DARK } else { TEXT_COLOR },
            13,
            1,
            true,
        );
    } else if matches!(id, 41 | 1015 | 1105 | 1106 | 70..=79) {
        let c = if hover { 0x36363e } else { 0x2b2b31 };
        rounded(d, r, c, edge, 8);
        let tint = match id {
            1015 | 41 => a,
            _ => TEXT_COLOR,
        };
        label(d, rect(8, 0, w - 16, height), &text, tint, 12, 1, true);
    } else {
        rounded(d, r, bg, edge, 10);
        let tint = match id {
            1004 => PAUSE_COLOR,
            1015 | 41 => AI_COLOR,
            _ => TEXT_COLOR,
        };
        label(d, rect(16, 0, w - 64, height), &text, tint, 14, 0, false);
        label(d, rect(w - 44, 0, 30, height), "\u{e76c}", SUB, 13, 2, true);
    }
}

pub unsafe fn refresh(h: HWND) {
    InvalidateRect(h, ptr::null(), 0);
    let mut c = GetWindow(h, GW_CHILD);
    while c != 0 {
        if GetDlgCtrlID(c) > 30 {
            InvalidateRect(c, ptr::null(), 0);
        }
        c = GetWindow(c, GW_HWNDNEXT);
    }
}
use std::ptr;
pub unsafe fn hover(h: HWND) {
    let mut p = POINT { x: 0, y: 0 };
    GetCursorPos(&mut p);
    let mut target = WindowFromPoint(p);
    if GetParent(target) != h || GetDlgCtrlID(target) <= 30 {
        target = 0
    }
    let last = HOVER.replace(target);
    if last != target {
        for c in [last, target] {
            if c != 0 {
                InvalidateRect(c, ptr::null(), 0);
            }
        }
    }
}
