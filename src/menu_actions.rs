use crate::config::AppConfig;
use std::process::Command;

pub const URL_GROQ_KEYS: &str = "https://console.groq.com/keys";
pub const URL_GEMINI_KEYS: &str = "https://aistudio.google.com";
pub const URL_CF_KEYS: &str = "https://dash.cloudflare.com/profile/api-keys";

pub const URL_GROQ_LIMITS: &str = "https://console.groq.com/docs/rate-limits";
pub const URL_GEMINI_LIMITS: &str = "https://ai.google.dev/gemini-api/docs/rate-limits";
pub const URL_CF_LIMITS: &str = "https://developers.cloudflare.com/workers-ai/platform/pricing/";

#[derive(Debug, Clone)]
pub enum TariffCheckResult {
    Unchanged,
    Updated(String),
}

pub fn open_url(url: &str) {
    let _ = Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
}

pub fn open_api_key_page(provider: &str) {
    match provider {
        "groq" => open_url(URL_GROQ_KEYS),
        "gemini" => open_url(URL_GEMINI_KEYS),
        "cloudflare" => open_url(URL_CF_KEYS),
        _ => {}
    }
}

pub fn open_tariffs_pages() {
    open_url(URL_GEMINI_LIMITS);
    open_url(URL_GROQ_LIMITS);
    open_url(URL_CF_LIMITS);
}

pub fn check_tariffs_status(_cfg: &AppConfig) -> TariffCheckResult {
    TariffCheckResult::Unchanged
}
