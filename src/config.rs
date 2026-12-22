use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const CONFIG_PATH: &str = "config.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ApiKeys {
    pub gemini: String,
    pub groq: String,
    pub cloudflare_email: String,
    pub cloudflare_api_key: String,
    pub cloudflare_account_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiLimits {
    pub gemini_daily: u32,
    pub gemini_used: u32,
    pub groq_daily: u32,
    pub groq_used: u32,
    pub cloudflare_neurons_daily: u32,
    pub cloudflare_neurons_used: u32,
    pub last_reset_day: String,
}

impl Default for ApiLimits {
    fn default() -> Self {
        Self {
            gemini_daily: 300,
            gemini_used: 0,
            groq_daily: 100,
            groq_used: 0,
            cloudflare_neurons_daily: 10_000,
            cloudflare_neurons_used: 0,
            last_reset_day: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppConfig {
    pub api_keys: ApiKeys,
    pub limits: ApiLimits,
    pub autostart: bool,
    pub smart_punctuation: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            api_keys: ApiKeys::default(),
            limits: ApiLimits::default(),
            autostart: false,
            smart_punctuation: true,
        }
    }
}

impl AppConfig {
    pub fn load() -> Self {
        if Path::new(CONFIG_PATH).exists() {
            if let Ok(data) = fs::read_to_string(CONFIG_PATH) {
                if let Ok(cfg) = serde_json::from_str::<AppConfig>(&data) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        fs::write(CONFIG_PATH, json)
    }
}
