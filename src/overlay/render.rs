use super::*;

pub(super) struct GdiCache {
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
    pub(super) fn empty() -> Self {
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

    pub(super) unsafe fn release(&mut self) {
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

pub(super) struct Layout {
    lang: RECT,
    sugs: Vec<RECT>,
    mic: RECT,
    learn: RECT,
    settings: RECT,
    close: RECT,
}

pub(super) fn compute_layout(w: i32, h: i32, num_sugs: usize, scale: f32) -> Layout {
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

pub(super) fn hit_test(layout: &Layout, x: i32, y: i32) -> Hit {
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

pub(super) unsafe fn paint_bar(hwnd: HWND, sh: &Arc<AppShared>, local: &mut LocalUi) {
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
