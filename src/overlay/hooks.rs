use super::*;

pub(super) unsafe extern "system" fn kb_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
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

                if is_down {
                    sh.input_epoch.fetch_add(1, Ordering::AcqRel);
                }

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
                                if win_hvk::replace_auto_space_with_punctuation(ch) {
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

pub(super) unsafe extern "system" fn mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && wparam == WM_LBUTTONDOWN as WPARAM {
        if let Some(sh) = SHARED.get() {
            if !sh.suspended.load(Ordering::Acquire) {
                let ms = &*(lparam as *const MSLLHOOKSTRUCT);
                let hvk = load_rect(&sh.hvk_rect);
                let bar = load_rect(&sh.bar_rect);
                let in_hvk = hvk.width() > 0 && hvk.contains(ms.pt.x, ms.pt.y);
                let in_bar = sh.visible.load(Ordering::Acquire) && bar.contains(ms.pt.x, ms.pt.y);
                if !in_hvk && !in_bar {
                    sh.input_epoch.fetch_add(1, Ordering::AcqRel);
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

pub(super) unsafe extern "system" fn win_event_proc(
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
            sh.input_epoch.fetch_add(1, Ordering::AcqRel);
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
