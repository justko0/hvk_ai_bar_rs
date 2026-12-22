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
    pub gemini_enabled: bool,
    pub gemini_api_key: String,
    pub gemini_model: String,
    pub groq_api_key: String,
    pub groq_model: String,
    pub ua_dict_path: String,
    pub en_dict_path: String,
    pub bar_height: i32,
    pub num_suggestions: usize,
    pub learn_enabled: bool,
    pub smart_punct: bool,
    pub profile: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gemini_enabled: false,
            gemini_api_key: String::new(),
            gemini_model: "gemini-2.5-flash".to_string(),
            groq_api_key: String::new(),
            groq_model: "whisper-large-v3-turbo".to_string(),
            ua_dict_path: String::new(),
            en_dict_path: String::new(),
            bar_height: 38,
            num_suggestions: 3,
            learn_enabled: true,
            smart_punct: true,
            profile: "personal".to_string(),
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
    if fs::create_dir_all(&data).is_ok() { return data; }
    let fallback = env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or(root).join("HVK_Data");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

pub fn config_path() -> PathBuf {
    base_dir().join("config.ini")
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
    let path = config_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        if !path.exists() { let _ = save_config(&cfg); }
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
            "gemini_enabled" => cfg.gemini_enabled = val == "1",
            "gemini_api_key" => cfg.gemini_api_key = val.to_string(),
            "gemini_model" if !val.is_empty() => cfg.gemini_model = val.to_string(),
            "groq_api_key" => cfg.groq_api_key = val.to_string(),
            "groq_model" if !val.is_empty() => cfg.groq_model = val.to_string(),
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
            "profile" if !val.is_empty() => cfg.profile = val.to_ascii_lowercase(),
            _ => {}
        }
    }
    cfg
}

pub fn save_config(cfg: &Config) -> std::io::Result<()> {
    let content = format!(
        "[SETTINGS]\n\
gemini_enabled = {}\n\
gemini_api_key = {}\n\
gemini_model = {}\n\
groq_api_key = {}\n\
groq_model = {}\n\
ua_dict_path = {}\n\
en_dict_path = {}\n\
bar_height = {}\n\
num_suggestions = {}\n\
learn_enabled = {}\n\
smart_punct = {}\nprofile = {}\n",
        u8::from(cfg.gemini_enabled),
        cfg.gemini_api_key,
        cfg.gemini_model,
        cfg.groq_api_key,
        cfg.groq_model,
        cfg.ua_dict_path,
        cfg.en_dict_path,
        cfg.bar_height,
        cfg.num_suggestions.clamp(3, 5),
        if cfg.learn_enabled { 1 } else { 0 },
        if cfg.smart_punct { 1 } else { 0 },
        cfg.profile,
    );
    fs::write(config_path(), content)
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

pub fn resolve_db_path_for_profile(ua_dict_path: &str, en_dict_path: &str, profile: &str) -> PathBuf {
    let base = resolve_db_path(ua_dict_path, en_dict_path);
    let clean: String = profile
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    if clean.is_empty() || clean == "personal" {
        return base;
    }
    let dir = base.parent().map(|p| p.to_path_buf()).unwrap_or_else(base_dir);
    dir.join(format!("hvk_context_memory_{clean}.db"))
}

pub fn load_snippets() -> Vec<(String, String)> {
    let path = base_dir().join("snippets.txt");
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') || s.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = s.split_once('=') {
            let key = k.trim().to_lowercase();
            let val = v.trim().to_string();
            if !key.is_empty() && !val.is_empty() {
                out.push((key, val));
            }
        }
    }
    out
}
