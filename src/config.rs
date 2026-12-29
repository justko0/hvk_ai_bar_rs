use crate::vault;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

use crate::win_hvk::wide;

const RUN_REG_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_REG_NAME: &str = "HVK_AI_Bar";

#[derive(Clone, Debug)]
pub struct Config {
    pub offline: bool,
    pub cloud_first: bool,
    pub local_ai: bool,
    pub exclude: String,
    pub threshold: usize,
    pub opacity: u8,
    pub accent: u32,
    pub corrections: bool,
    pub min_prefix: usize,
    pub mic: u32,
    pub mic_gain: u32,
    pub noise_gate: u32,
    pub voice_seconds: u32,
    pub voice_model: String,
    pub voice_threads: u32,
    pub voice_send: bool,
    pub voice_polish: bool,
    pub profile: String,
    pub groq_api_key: String,
    pub groq_model: String,
    pub cf_account_id: String,
    pub cf_api_token: String,
    pub gemini_enabled: bool,
    pub openrouter_enabled: bool,
    pub openrouter_key: String,
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub ua_dict_path: String,
    pub en_dict_path: String,
    pub bar_height: i32,
    pub num_suggestions: usize,
    pub learn_enabled: bool,
    pub smart_punct: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            offline: false,
            cloud_first: false,
            local_ai: false,
            exclude: String::new(),
            threshold: 65,
            opacity: 255,
            accent: 0x99ffcc,
            corrections: true,
            min_prefix: 2,
            mic: 0,
            mic_gain: 100,
            noise_gate: 0,
            voice_seconds: 300,
            voice_model: "base".into(),
            voice_threads: 4,
            voice_send: false,
            voice_polish: false,
            profile: "personal".into(),
            groq_api_key: String::new(),
            groq_model: "whisper-large-v3-turbo".into(),
            cf_account_id: String::new(),
            cf_api_token: String::new(),
            gemini_enabled: false,
            openrouter_enabled: false,
            openrouter_key: String::new(),
            gemini_api_key: String::new(),
            gemini_model: "gemini-3.5-flash-lite".to_string(),
            ua_dict_path: String::new(),
            en_dict_path: String::new(),
            bar_height: 38,
            num_suggestions: 3,
            learn_enabled: true,
            smart_punct: true,
        }
    }
}

pub fn base_dir() -> PathBuf {
    let root = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    if root.join("config.ini").is_file() || root.join("hvk_context_memory.db").is_file() {
        return root;
    }
    let data = root.join("HVK_Data");
    if fs::create_dir_all(&data).is_ok() {
        return data;
    }
    let fallback = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or(root)
        .join("HVK_Data");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn config_path() -> PathBuf {
    base_dir().join("config.ini")
}

pub fn resolve_db_path_for_profile(ua: &str, en: &str, profile: &str) -> PathBuf {
    let path = resolve_db_path(ua, en);
    if profile == "work" {
        path.with_file_name("hvk_work.db")
    } else {
        path
    }
}

pub fn resolve_db_path(ua_dict_path: &str, en_dict_path: &str) -> PathBuf {
    let ref_path = if !ua_dict_path.is_empty() {
        ua_dict_path
    } else {
        en_dict_path
    };
    if !ref_path.is_empty() {
        if let Some(dir) = Path::new(ref_path).parent() {
            if dir.is_dir() {
                return dir.join("hvk_context_memory.db");
            }
        }
    }
    base_dir().join("hvk_context_memory.db")
}

pub fn load_config() -> Config {
    let mut cfg = Config::default();
    cfg.gemini_api_key = vault::read("Gemini");
    cfg.groq_api_key = vault::read("Groq");
    cfg.cf_api_token = vault::read("Cloudflare");
    cfg.openrouter_key = vault::read("OpenRouter");
    let mut legacy = false;
    let path = config_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        if !path.exists() {
            let _ = save_config(&cfg);
        }
        return cfg;
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut in_settings = false;
    for line in text.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            in_settings = s[1..s.len() - 1].trim().eq_ignore_ascii_case("SETTINGS");
            continue;
        }
        if !in_settings {
            continue;
        }
        let Some((k, v)) = s.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "offline" => cfg.offline = val == "1",
            "cloud_first" => cfg.cloud_first = val == "1",
            "local_ai" => cfg.local_ai = val == "1",
            "exclude" => cfg.exclude = val.to_lowercase(),
            "threshold" => cfg.threshold = val.parse::<usize>().unwrap_or(65).min(100),
            "opacity" => cfg.opacity = val.parse::<u8>().unwrap_or(255).max(100),
            "accent" => cfg.accent = u32::from_str_radix(val, 16).unwrap_or(0x99ffcc),
            "mic" => cfg.mic = val.parse().unwrap_or(0),
            "mic_gain" => cfg.mic_gain = val.parse::<u32>().unwrap_or(100).clamp(25, 300),
            "noise_gate" => cfg.noise_gate = val.parse::<u32>().unwrap_or(0).min(100),
            "voice_seconds" => {
                cfg.voice_seconds = val
                    .parse::<u32>()
                    .ok()
                    .filter(|v| [60, 300, 600].contains(v))
                    .unwrap_or(300)
            }
            "voice_model" if ["tiny", "base", "small", "medium"].contains(&val) => {
                cfg.voice_model = val.into()
            }
            "voice_threads" => cfg.voice_threads = val.parse::<u32>().unwrap_or(4).clamp(1, 32),
            "voice_send" => cfg.voice_send = val == "1",
            "voice_polish" => cfg.voice_polish = val == "1",
            "corrections" => cfg.corrections = val != "0",
            "min_prefix" => cfg.min_prefix = val.parse::<usize>().unwrap_or(2).clamp(1, 4),
            "profile" if val == "work" => cfg.profile = val.into(),
            "groq_api_key" if !val.is_empty() => {
                legacy = true;
                cfg.groq_api_key = val.into();
            }
            "groq_model" if !val.is_empty() => cfg.groq_model = val.into(),
            "cf_account_id" => cfg.cf_account_id = val.into(),
            "cf_api_token" if !val.is_empty() => {
                legacy = true;
                cfg.cf_api_token = val.into();
            }
            "gemini_enabled" => cfg.gemini_enabled = val == "1",
            "openrouter_enabled" => cfg.openrouter_enabled = val == "1",
            "gemini_api_key" if !val.is_empty() => {
                legacy = true;
                cfg.gemini_api_key = val.into();
            }
            "gemini_model" if !val.is_empty() => cfg.gemini_model = val.to_string(),
            "ua_dict_path" => cfg.ua_dict_path = val.to_string(),
            "en_dict_path" => cfg.en_dict_path = val.to_string(),
            "bar_height" => {
                if let Ok(h) = val.parse::<i32>() {
                    cfg.bar_height = h.clamp(28, 72);
                }
            }
            "num_suggestions" => {
                if let Ok(n) = val.parse::<usize>() {
                    cfg.num_suggestions = n.clamp(3, 5);
                }
            }
            "learn_enabled" => cfg.learn_enabled = val != "0",
            "smart_punct" => cfg.smart_punct = val != "0",
            _ => {}
        }
    }
    if cfg.gemini_model == "gemini-2.5-flash" {
        cfg.gemini_model = "gemini-3.5-flash-lite".into();
    }
    if legacy {
        let _ = save_config(&cfg);
    }
    cfg
}

pub fn save_config(cfg: &Config) -> std::io::Result<()> {
    for (name, key) in [
        ("Groq", &cfg.groq_api_key),
        ("Gemini", &cfg.gemini_api_key),
        ("Cloudflare", &cfg.cf_api_token),
        ("OpenRouter", &cfg.openrouter_key),
    ] {
        if !key.is_empty() && vault::read(name) != *key {
            vault::store(name, key)?;
        }
    }
    let content = format!(
        "[SETTINGS]\n\
offline = {}\ncloud_first = {}\nlocal_ai = {}\nexclude = {}\nthreshold = {}\nopacity = {}\naccent = {:06x}\nmic = {}\nmic_gain = {}\nnoise_gate = {}\nvoice_seconds = {}\nvoice_model = {}\nvoice_threads = {}\nvoice_send = {}\nvoice_polish = {}\ncorrections = {}\nmin_prefix = {}\nprofile = {}\ngroq_model = {}\ncf_account_id = {}\n\
gemini_enabled = {}\nopenrouter_enabled = {}\n\
gemini_model = {}\n\
ua_dict_path = {}\n\
en_dict_path = {}\n\
bar_height = {}\n\
num_suggestions = {}\n\
learn_enabled = {}\n\
smart_punct = {}\n",
        cfg.offline as u8,cfg.cloud_first as u8,cfg.local_ai as u8,cfg.exclude,cfg.threshold,cfg.opacity,cfg.accent,cfg.mic,cfg.mic_gain,cfg.noise_gate,cfg.voice_seconds,cfg.voice_model,cfg.voice_threads,cfg.voice_send as u8,cfg.voice_polish as u8,cfg.corrections as u8,cfg.min_prefix,cfg.profile,cfg.groq_model,cfg.cf_account_id,
        u8::from(cfg.gemini_enabled),u8::from(cfg.openrouter_enabled),
        cfg.gemini_model,
        cfg.ua_dict_path,
        cfg.en_dict_path,
        cfg.bar_height,
        cfg.num_suggestions.clamp(3, 5),
        if cfg.learn_enabled { 1 } else { 0 },
        if cfg.smart_punct { 1 } else { 0 },
    );
    static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _lock = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = config_path().with_extension("ini.tmp");
    fs::write(&tmp, content)?;
    fs::rename(tmp, config_path())
}

pub fn is_autostart_enabled() -> bool {
    let subkey = wide(RUN_REG_PATH);
    let name = wide(APP_REG_NAME);
    let mut hkey: HKEY = 0;
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut val_type: u32 = 0;
        let mut size: u32 = 0;
        let ok = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            ptr::null(),
            &mut val_type,
            ptr::null_mut(),
            &mut size,
        ) == 0
            && size > 2;
        RegCloseKey(hkey);
        ok
    }
}

pub fn set_autostart(enable: bool) {
    let subkey = wide(RUN_REG_PATH);
    let name = wide(APP_REG_NAME);
    let mut hkey: HKEY = 0;
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != 0
        {
            return;
        }
        if enable {
            if let Ok(exe) = env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let w = wide(&cmd);
                let byte_len = (w.len() * 2) as u32;
                RegSetValueExW(
                    hkey,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    w.as_ptr() as *const u8,
                    byte_len,
                );
            }
        } else {
            RegDeleteValueW(hkey, name.as_ptr());
        }
        RegCloseKey(hkey);
    }
}
