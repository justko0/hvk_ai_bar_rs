use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::thread;
use std::time::Duration;

use rusqlite::{params, Connection};

use crate::predictor::{init_schema, NG_STARTER};
use crate::text::{
    has_bad_chars, is_en_lower, is_en_word, is_uk_lower, is_uk_word, norm_apos, valid_len, BOS,
};

const UK_FREQ_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/hermitdave/FrequencyWords/master/content/2018/uk/uk_full.txt",
    "https://huggingface.co/datasets/StephanAkkerman/frequency-words-2018/resolve/main/uk/uk_full.txt",
];
const EN_FREQ_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/hermitdave/FrequencyWords/master/content/2018/en/en_50k.txt",
    "https://huggingface.co/datasets/StephanAkkerman/frequency-words-2018/resolve/main/en/en_50k.txt",
];
const GOOGLE_EN_URLS: &[&str] = &[
    "https://raw.githubusercontent.com/first20hours/google-10000-english/master/google-10000-english-usa-no-swears.txt",
];
const VESUM_URL: &str =
    "https://raw.githubusercontent.com/brown-uk/dict_uk/master/data/dict/base.lst";

const UK_MAX_WORDS: usize = 60_000;
const EN_MAX_WORDS: usize = 50_000;
const MAX_BODY_BYTES: u64 = 80 * 1024 * 1024;

const EN_JUNK: &[&str] = &[
    "ll", "ve", "re", "didn", "don", "isn", "doesn", "wasn", "couldn", "wouldn", "shouldn", "aren",
    "haven", "hasn", "weren", "hadn", "ain", "em", "mm", "hmm", "uh", "um", "ah", "oh", "ha",
    "huh", "ya", "yeah",
];

const STARTER_UK: &[&str] = &[
    "привіт як справи",
    "привіт як ти",
    "привіт що робиш",
    "привіт друже як справи",
    "привіт підкажи будь ласка",
    "доброго ранку як спалося",
    "доброго ранку гарного дня",
    "добрий день підкажіть будь ласка",
    "добрий вечір як пройшов день",
    "дякую велике за допомогу",
    "дякую за швидку відповідь",
    "дякую все добре",
    "будь ласка звертайся якщо що",
    "як справи що нового",
    "все добре а у тебе",
    "все нормально працюю потроху",
    "що робиш сьогодні ввечері",
    "які плани на сьогодні",
    "коли будеш вдома",
    "де ти зараз знаходишся",
    "я зараз зайнятий передзвоню пізніше",
    "вибач зараз не можу говорити",
    "напиши мені коли звільнишся",
    "домовилися тоді до зустрічі",
    "добре я тебе зрозумів",
    "згоден з тобою повністю",
    "немає проблем зараз зроблю",
    "секунду зараз подивлюся",
    "хвилину зараз перевірю інформацію",
    "на жаль зараз не вийде",
    "можливо трохи пізніше",
    "підкажи будь ласка скільки коштує",
    "скинь будь ласка посилання",
    "надішли мені номер телефону",
    "я вже на місці",
    "буду через десять хвилин",
    "трохи запізнюся вибач",
    "на добраніч солодких снів",
    "до завтра гарного вечора",
];

const STARTER_EN: &[&str] = &[
    "hi how are you",
    "hello how are you doing",
    "i am fine thank you",
    "thank you very much",
    "thanks for your help",
    "see you later",
    "good morning have a nice day",
    "good night sweet dreams",
    "what are you doing",
    "i will call you later",
    "sorry i can't talk right now",
    "let me know when you are free",
    "i am on my way",
    "i will be there in ten minutes",
    "please send me the link",
    "can you help me please",
    "no problem i will do it",
    "sounds good to me",
    "i don't know",
    "i think so",
    "what do you think",
    "how was your day",
    "talk to you soon",
    "have a great weekend",
    "i am at home",
];

pub struct DownloadResult {
    pub uk_path: String,
    pub en_path: String,
    pub uk_count: usize,
    pub en_count: usize,
}

fn http_get_text(agent: &ureq::Agent, urls: &[&str]) -> Option<String> {
    for &url in urls {
        for attempt in 0..2 {
            if let Ok(resp) = agent.get(url).timeout(Duration::from_secs(30)).call() {
                if resp.status() == 200 {
                    let mut buf = Vec::new();
                    if resp
                        .into_reader()
                        .take(MAX_BODY_BYTES)
                        .read_to_end(&mut buf)
                        .is_ok()
                        && !buf.is_empty()
                    {
                        return Some(String::from_utf8_lossy(&buf).into_owned());
                    }
                }
            }
            if attempt == 0 {
                thread::sleep(Duration::from_millis(600));
            }
        }
    }
    None
}

fn normalize_word(s: &str) -> String {
    s.chars()
        .map(norm_apos)
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_freq_lines(
    text: &str,
    is_valid: fn(&str) -> bool,
    min_count: u64,
    extra_bad: &HashSet<&str>,
) -> Vec<(String, u64)> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(raw_w), Some(raw_c)) = (it.next(), it.next()) else {
            continue;
        };
        let w = normalize_word(raw_w);
        if !is_valid(&w)
            || has_bad_chars(&w)
            || w.ends_with(['\'', '-'])
            || extra_bad.contains(w.as_str())
            || !valid_len(&w)
        {
            continue;
        }
        if let Ok(cnt) = raw_c.parse::<u64>() {
            if cnt >= min_count {
                out.push((w, cnt));
            }
        }
    }
    out
}

fn weight(count: u64, top: u64) -> i64 {
    5 + (4995.0 * (count as f64 / top.max(1) as f64).powf(0.35)) as i64
}

fn parse_lemmas(text: &str) -> HashSet<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut set = HashSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let tok = line
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let w = normalize_word(tok);
        if is_uk_word(&w) && !has_bad_chars(&w) {
            set.insert(w);
        }
    }
    set
}

fn lemma_stems(lemmas: &HashSet<String>) -> HashSet<String> {
    let mut stems = HashSet::new();
    for lemma in lemmas {
        let chars: Vec<char> = lemma.chars().collect();
        if chars.len() < 4 {
            continue;
        }
        for cut in 0..4 {
            if chars.len() >= cut + 4 {
                let s: String = chars[..chars.len() - cut].iter().collect();
                stems.insert(s);
            }
        }
    }
    stems
}

fn is_inflection(word: &str, stems: &HashSet<String>) -> bool {
    let chars: Vec<char> = word.chars().collect();
    for cut in 0..4 {
        if chars.len() >= cut + 4 {
            let s: String = chars[..chars.len() - cut].iter().collect();
            if stems.contains(&s) {
                return true;
            }
        }
    }
    false
}

fn build_uk_scores(agent: &ureq::Agent, cb: &dyn Fn(&str)) -> HashMap<String, i64> {
    cb("UA: завантаження частотного словника...");
    let Some(text) = http_get_text(agent, UK_FREQ_URLS) else {
        return HashMap::new();
    };
    let empty = HashSet::new();
    let freq = parse_freq_lines(&text, is_uk_word, 3, &empty);
    if freq.is_empty() {
        return HashMap::new();
    }

    cb("UA: завантаження ВЕСУМ...");
    let lemmas = http_get_text(agent, &[VESUM_URL])
        .map(|t| parse_lemmas(&t))
        .unwrap_or_default();
    let stems = if !lemmas.is_empty() {
        lemma_stems(&lemmas)
    } else {
        HashSet::new()
    };

    let top = freq[0].1;
    let mut scores: HashMap<String, i64> = HashMap::new();
    for (w, cnt) in freq {
        let bonus = if !lemmas.is_empty() {
            if lemmas.contains(&w) {
                15
            } else if cnt >= 25 {
                0
            } else if is_inflection(&w, &stems) {
                5
            } else {
                continue;
            }
        } else if cnt < 10 {
            continue;
        } else {
            0
        };
        let sc = weight(cnt, top) + bonus;
        scores
            .entry(w)
            .and_modify(|e| {
                if sc > *e {
                    *e = sc;
                }
            })
            .or_insert(sc);
        if scores.len() >= UK_MAX_WORDS {
            break;
        }
    }
    for lemma in lemmas {
        if scores.len() >= UK_MAX_WORDS {
            break;
        }
        if valid_len(&lemma) {
            scores.entry(lemma).or_insert(4);
        }
    }
    scores
}

fn build_en_scores(agent: &ureq::Agent, cb: &dyn Fn(&str)) -> HashMap<String, i64> {
    cb("EN: завантаження частотного словника...");
    let Some(text) = http_get_text(agent, EN_FREQ_URLS) else {
        return HashMap::new();
    };
    let junk: HashSet<&str> = EN_JUNK.iter().copied().collect();
    let freq = parse_freq_lines(&text, is_en_word, 20, &junk);
    if freq.is_empty() {
        return HashMap::new();
    }

    cb("EN: завантаження Google 10k...");
    let mut google = Vec::new();
    if let Some(g_text) = http_get_text(agent, GOOGLE_EN_URLS) {
        let g_text = g_text.strip_prefix('\u{feff}').unwrap_or(&g_text);
        for line in g_text.lines() {
            let w = line.trim().to_ascii_lowercase();
            if is_en_word(&w) && valid_len(&w) && !junk.contains(w.as_str()) {
                google.push(w);
            }
        }
    }
    let google_set: HashSet<String> = google.iter().cloned().collect();

    let top = freq[0].1;
    let mut scores: HashMap<String, i64> = HashMap::new();
    for (w, cnt) in freq {
        let bonus = if google_set.contains(&w) { 150 } else { 0 };
        let sc = weight(cnt, top) + bonus;
        scores
            .entry(w)
            .and_modify(|e| {
                if sc > *e {
                    *e = sc;
                }
            })
            .or_insert(sc);
        if scores.len() >= EN_MAX_WORDS {
            break;
        }
    }
    for (rank, w) in google.into_iter().enumerate() {
        scores
            .entry(w)
            .or_insert(40 + (200 - (rank as i64) / 50).max(0));
    }
    scores
}

fn write_dic(path: &Path, scores: &HashMap<String, i64>) -> Result<(), String> {
    let mut ordered: Vec<(&String, &i64)> = scores.iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let tmp = path.with_extension(format!("dic.{}.tmp", std::process::id()));
    let file = File::create(&tmp).map_err(|e| e.to_string())?;
    let mut w = BufWriter::new(file);
    for (word, wt) in ordered {
        writeln!(w, "{word}\t{wt}").map_err(|e| e.to_string())?;
    }
    w.flush()
        .and_then(|_| w.get_ref().sync_all())
        .map_err(|e| e.to_string())?;
    drop(w);
    fs::rename(tmp, path).map_err(|e| e.to_string())
}

fn split_tokens(phrase: &str, ok_char: fn(char) -> bool) -> Vec<String> {
    let mut toks = vec![BOS.to_string()];
    let mut cur = String::new();
    for c in phrase.chars().flat_map(char::to_lowercase) {
        if ok_char(c) || c == '\'' || c == '-' {
            if cur.chars().count() < 35 {
                cur.push(c);
            }
        } else if !cur.is_empty() {
            toks.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        toks.push(cur);
    }
    toks
}

fn seed_context_db(db_path: &Path) -> Result<(), String> {
    let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    init_schema(&conn).map_err(|e| e.to_string())?;

    let mut word_rows: Vec<(String, i64)> = Vec::new();
    let mut ng_rows: HashMap<(String, String), i64> = HashMap::new();

    for &(phrases, ok_char) in &[
        (STARTER_UK, is_uk_lower as fn(char) -> bool),
        (STARTER_EN, is_en_lower as fn(char) -> bool),
    ] {
        for phrase in phrases {
            let tokens = split_tokens(phrase, ok_char);
            for i in 1..tokens.len() {
                let w = &tokens[i];
                if valid_len(w) {
                    word_rows.push((w.clone(), 300));
                }
                for n in 1..=3 {
                    if i < n {
                        break;
                    }
                    let ctx = tokens[i - n..i].join(" ");
                    *ng_rows.entry((ctx, w.clone())).or_insert(0) += NG_STARTER;
                }
            }
        }
    }

    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(|e| e.to_string())?;
    for (w, f) in word_rows {
        conn.execute(
            "INSERT INTO user_words (word, freq) VALUES (?1, ?2) \
             ON CONFLICT(word) DO UPDATE SET freq = MAX(freq, excluded.freq)",
            params![w, f],
        )
        .map_err(|e| e.to_string())?;
    }
    for ((ctx, nxt), f) in ng_rows {
        conn.execute(
            "INSERT INTO ngrams (ctx, next, freq) VALUES (?1, ?2, ?3) \
             ON CONFLICT(ctx, next) DO UPDATE SET freq = MAX(freq, excluded.freq)",
            params![ctx, nxt, f],
        )
        .map_err(|e| e.to_string())?;
    }
    conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    Ok(())
}

pub fn download_and_build_best_dict(
    target_dir: &Path,
    cb: impl Fn(&str),
) -> Result<DownloadResult, String> {
    fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(30))
        .build();

    let mut res = DownloadResult {
        uk_path: String::new(),
        en_path: String::new(),
        uk_count: 0,
        en_count: 0,
    };

    let uk = build_uk_scores(&agent, &cb);
    if !uk.is_empty() {
        let p = target_dir.join("best_uk_custom.dic");
        write_dic(&p, &uk)?;
        res.uk_count = uk.len();
        res.uk_path = p.to_string_lossy().into_owned();
    }

    let en = build_en_scores(&agent, &cb);
    if !en.is_empty() {
        let p = target_dir.join("best_en_custom.dic");
        write_dic(&p, &en)?;
        res.en_count = en.len();
        res.en_path = p.to_string_lossy().into_owned();
    }

    if res.uk_count == 0 && res.en_count == 0 {
        return Err("не вдалося завантажити жоден словник (перевірте інтернет/GitHub)".into());
    }

    cb("Формування бази контексту...");
    seed_context_db(&target_dir.join("hvk_context_memory.db"))?;
    Ok(res)
}
