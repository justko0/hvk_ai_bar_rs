use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub const MIN_PREFIX_LEN: usize = 2;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WordEntry {
    pub user_count: u32,
    pub base_freq: u32,
    pub last_used_ts: u64,
}

impl WordEntry {
    pub fn score(&self, now_ts: u64) -> u64 {
        let age_hours = now_ts.saturating_sub(self.last_used_ts) / 3600;
        let recency_bonus = match age_hours {
            0..=1 => 50,
            2..=24 => 20,
            25..=168 => 5,
            _ => 0,
        };
        (self.user_count as u64) * 100 + self.base_freq as u64 + recency_bonus
    }
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn record_word(words: &mut HashMap<String, WordEntry>, raw: &str) {
    let key = raw.trim().to_lowercase();
    if key.chars().count() < MIN_PREFIX_LEN {
        return;
    }
    let entry = words.entry(key).or_default();
    entry.user_count = entry.user_count.saturating_add(1);
    entry.last_used_ts = now_ts();
}

pub fn suggest(words: &HashMap<String, WordEntry>, raw_prefix: &str, limit: usize) -> Vec<String> {
    if raw_prefix.chars().count() < MIN_PREFIX_LEN {
        return Vec::new();
    }

    let prefix_lower = raw_prefix.to_lowercase();
    let capitalize_first = raw_prefix
        .chars()
        .next()
        .map(|c| c.is_uppercase())
        .unwrap_or(false);
    let now = now_ts();

    let mut matches: Vec<(&String, u64)> = words
        .iter()
        .filter(|(word, _)| word.starts_with(&prefix_lower) && *word != &prefix_lower)
        .map(|(word, entry)| (word, entry.score(now)))
        .collect();

    matches.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    matches.truncate(limit);

    matches
        .into_iter()
        .map(|(word, _)| {
            if capitalize_first {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            } else {
                word.clone()
            }
        })
        .collect()
}
