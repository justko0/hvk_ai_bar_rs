use super::*;

fn transfer_memory(
    db: &std::path::Path,
    dir: &std::path::Path,
    action: u32,
) -> Result<String, Box<dyn std::error::Error>> {
    use rusqlite::params;
    use std::collections::HashMap;
    use std::fs;
    type Feedback = Vec<(String, f64, i64)>;
    type Memory = (Vec<(String, i64)>, Vec<(String, String, i64)>);
    let mut conn = rusqlite::Connection::open(db)?;
    predictor::init_schema(&conn)?;
    predictor::recover(&mut conn, db)?;
    if action == EXPORT {
        let mut w = conn.prepare("SELECT word,freq FROM user_words")?;
        let mut n = conn.prepare("SELECT ctx,next,freq FROM ngrams")?;
        let snapshot: Memory = (
            w.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?,
            n.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
        );
        let mut q = conn.prepare("SELECT k,v,d FROM feedback")?;
        let feedback: Feedback = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let name = if db.ends_with("hvk_work.db") {
            "memory-work.json"
        } else {
            "memory.json"
        }
        .to_string();
        let dest = dir.join(&name);
        let tmp = dir.join(format!("memory-{stamp}.tmp"));
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut out = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut out, &(snapshot.0, snapshot.1, feedback))?;
        std::io::Write::flush(&mut out)?;
        out.get_ref().sync_all()?;
        drop(out);
        if fs::metadata(&tmp)?.len() > 64 * 1024 * 1024 {
            fs::remove_file(&tmp)?;
            return Err("Експорт перевищує 64 МБ. Використай резервну копію SQLite".into());
        }
        if dest.exists() {
            fs::copy(&dest, dir.join(format!("memory-{stamp}.json")))?;
        }
        fs::rename(tmp, dest)?;
        return Ok(name);
    }
    let chat = action == CHAT;
    let input = dir.join(if chat {
        "dialog.txt"
    } else if db.ends_with("hvk_work.db") {
        "memory-work.json"
    } else {
        "memory.json"
    });
    if fs::metadata(&input)?.len() > 64 * 1024 * 1024 {
        return Err("Файл більший за 64 МБ".into());
    }
    let raw = fs::read_to_string(input)?;
    let data = raw.trim_start_matches('\u{feff}');
    let mut feedback = Feedback::new();
    let (words, pairs): Memory = if chat {
        let mut lines = data.lines();
        let author = lines.next().unwrap_or("").trim();
        if author.is_empty() || author.contains(':') {
            return Err("Перший рядок — твоє ім’я".into());
        }
        let mut counts = HashMap::<String, i64>::new();
        let mut links = HashMap::<(String, String), i64>::new();
        for line in lines {
            let Some((who, message)) = line.split_once(':') else {
                continue;
            };
            if who.trim() != author {
                continue;
            }
            for sentence in message.split(['.', '!', '?']) {
                let mut hist = Vec::<String>::new();
                for token in sentence.split_whitespace() {
                    if token.contains('@')
                        || token.contains('/')
                        || token.chars().any(|c| c.is_numeric())
                    {
                        hist.clear();
                        continue;
                    }
                    let word = clean_token(token);
                    if !crate::text::valid_len(&word) || word == BOS {
                        hist.clear();
                        continue;
                    }
                    *counts.entry(word.clone()).or_default() += 1;
                    for n in 1..=hist.len() {
                        let ctx = hist[hist.len() - n..].join(" ");
                        *links.entry((ctx.clone(), word.clone())).or_default() +=
                            predictor::NG_USER_INC;
                        *links.entry((format!("@{ctx}"), word.clone())).or_default() += 1;
                    }
                    if hist.len() == 5 {
                        hist.remove(0);
                    }
                    hist.push(word);
                }
            }
        }
        if counts.is_empty() {
            return Err("Немає реплік вибраного автора".into());
        }
        (
            counts.into_iter().collect(),
            links.into_iter().map(|((c, w), f)| (c, w, f)).collect(),
        )
    } else if let Ok((w, n, f)) =
        serde_json::from_str::<(Vec<(String, i64)>, Vec<(String, String, i64)>, Feedback)>(data)
    {
        feedback = f;
        (w, n)
    } else {
        serde_json::from_str(data)?
    };
    let tx = conn.transaction()?;
    let valid = |w: &str| w != BOS && crate::text::valid_len(w) && clean_token(w) == w;
    let size = words.len();
    for (w, f) in words {
        if !valid(&w) || !(1..=1_000_000_000).contains(&f) {
            return Err("Некоректний словник".into());
        }
        let freq = if chat {
            let current: i64 = tx.query_row(
                "SELECT COALESCE(MAX(freq),0) FROM user_words WHERE word=?1",
                [&w],
                |r| r.get(0),
            )?;
            current + f * 40
        } else {
            f
        };
        tx.execute("INSERT INTO user_words VALUES (?1,?2) ON CONFLICT(word) DO UPDATE SET freq=MAX(freq,excluded.freq)",params![w,freq])?;
    }
    for (ctx, w, f) in pairs {
        let context = ctx.trim_start_matches('@');
        if !valid(&w)
            || !(1..=1_000_000_000).contains(&f)
            || context.split(' ').count() > 5
            || !context.split(' ').all(|s| s == BOS || valid(s))
        {
            return Err("Некоректна фраза".into());
        }
        tx.execute("INSERT INTO ngrams(ctx,next,freq) VALUES (?1,?2,?3) ON CONFLICT(ctx,next) DO UPDATE SET freq=CASE WHEN ?4 THEN freq+excluded.freq ELSE MAX(freq,excluded.freq) END",params![ctx,w,f,chat])?;
    }
    for (k, v, d) in feedback {
        if k.len() > 512 || !v.is_finite() || v.abs() > 1e12 || !(0..=1000000).contains(&d) {
            return Err("Некоректні дані моделі".into());
        }
        tx.execute("INSERT INTO feedback VALUES (?1,?2,?3) ON CONFLICT(k) DO UPDATE SET v=excluded.v,d=excluded.d WHERE excluded.d>feedback.d",params![k,v,d])?;
    }
    tx.commit()?;
    Ok(format!("Імпортовано слів: {size}"))
}

#[test]
fn dialog_roundtrip() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("hvk-chat-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let db = dir.join("first.db");
    fs::write(
        dir.join("dialog.txt"),
        "Я\nЯ: Привіт як ти?\nДруг: чужий текст\nЯ: привіт як ти",
    )
    .unwrap();
    transfer_memory(&db, &dir, CHAT).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("INSERT INTO feedback VALUES ('net:1',0.12,20500)", [])
        .unwrap();
    let name = transfer_memory(&db, &dir, EXPORT).unwrap();
    assert_eq!(name, "memory.json");
    let work = dir.join("hvk_work.db");
    assert_eq!(
        transfer_memory(&work, &dir, EXPORT).unwrap(),
        "memory-work.json"
    );
    assert!(!fs::read_to_string(dir.join("memory-work.json"))
        .unwrap()
        .contains("привіт"));
    let raw = fs::read_to_string(dir.join(&name)).unwrap();
    assert!(!raw.contains("чужий"));
    assert!(raw.contains("@привіт як"));
    fs::write(dir.join("memory.json"), raw).unwrap();
    let db2 = dir.join("second.db");
    for _ in 0..2 {
        transfer_memory(&db2, &dir, IMPORT).unwrap();
    }
    let c = rusqlite::Connection::open(db2).unwrap();
    let n: i64 = c
        .query_row(
            "SELECT freq FROM ngrams WHERE ctx='@привіт як' AND next='ти'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 2);
    let weight: f64 = c
        .query_row("SELECT v FROM feedback WHERE k='net:1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(weight, 0.12);
    drop(c);
    for file in [
        "memory-work.json",
        "hvk_work.db",
        "first.db",
        "second.db",
        "dialog.txt",
        &name,
    ] {
        fs::remove_file(dir.join(file)).unwrap();
    }
    let _ = fs::remove_dir(dir);
}

struct WorkerState {
    page: u64,
    times: std::collections::VecDeque<u64>,
    edited: Option<String>,
    sample: Option<Vec<String>>,
    windows: std::collections::HashMap<(isize, String), Vec<String>>,
    active: Option<(isize, String)>,
    pred: Option<SwiftPredictor>,
    cfg: Config,
    context: Vec<String>,
    prefix: String,
    after_space: bool,
    auto_space: bool,
    shared: Arc<AppShared>,
}

impl WorkerState {
    fn sync_auto_space(&self) {
        self.shared
            .auto_space
            .store(self.auto_space && self.cfg.smart_punct, Ordering::Release);
    }

    fn clear_prefix(&mut self, clear_history: bool) {
        self.edited = None;
        self.sample = None;
        self.prefix.clear();
        if clear_history {
            self.context.clear();
        }
        self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
        self.after_space = false;
        self.auto_space = false;
        self.sync_auto_space();
        publish_suggestions(&self.shared, Vec::new(), HashSet::new());
    }

    fn append_ctx(&mut self, tok: &str) {
        if self.cfg.learn_enabled {
            if let Some(pred) = self.pred.as_mut() {
                let start = self.context.len().saturating_sub(5);
                let hist = self.context[start..].to_vec();
                pred.learn(tok, &hist);
            }
        }
        self.context.push(tok.to_string());
        if self.context.len() > CONTEXT_LIMIT {
            self.context.remove(0);
        }
    }

    fn timing(&mut self, start: Instant) {
        if self.times.len() >= 512 {
            self.times.pop_front();
        }
        self.times.push_back(start.elapsed().as_micros() as u64);
    }
    fn trigger_next(&mut self, snapshot: Vec<String>, req_id: u64) {
        let caps = snapshot.last().map(String::as_str) == Some(BOS);
        let started = Instant::now();
        let mut local = self
            .pred
            .as_ref()
            .map(|p| p.predict_next(&snapshot, self.cfg.num_suggestions))
            .unwrap_or_default();
        self.timing(started);
        if caps {
            local = local.into_iter().map(|w| cap_first(&w)).collect();
        }
        publish_suggestions(&self.shared, local.clone(), HashSet::new());

        let route = crate::router::TextRoute::from_config(&self.cfg);
        if !snapshot.is_empty()
            && self.pred.as_ref().is_some_and(|p| {
                let c = p.confidence(&snapshot);
                c < self.cfg.threshold
                    && (local.len() < self.cfg.num_suggestions || c < self.cfg.threshold / 2)
            })
            && self.cfg.learn_enabled
            && route.prediction_available()
        {
            let shared_cb = Arc::clone(&self.shared);
            let blocked = self
                .pred
                .as_ref()
                .map(|p| p.model.blocked.clone())
                .unwrap_or_default();
            self.shared.ai.spawn_fetch(
                route,
                snapshot,
                local,
                self.cfg.num_suggestions,
                caps,
                req_id,
                Arc::clone(&self.shared.ai_req_id),
                self.active.as_ref().map(|v| v.0).unwrap_or(0),
                self.page,
                move |merged, ai_set| {
                    let filtered = merged
                        .into_iter()
                        .filter(|s| {
                            !blocked
                                .contains(&clean_token(s.split_whitespace().next().unwrap_or("")))
                        })
                        .collect();
                    if shared_cb.ai_req_id.load(Ordering::Acquire) == req_id {
                        publish_suggestions(&shared_cb, filtered, ai_set);
                    }
                },
            );
        }
    }

    fn commit_word(&mut self, word: &str, boundary: &str) {
        let tok = if word.is_empty() {
            String::new()
        } else {
            clean_token(word)
        };
        if let Some(before) = self.edited.take() {
            if self.cfg.learn_enabled && !tok.is_empty() && before != tok {
                if let Some(p) = self.pred.as_mut() {
                    p.learn_edit(&before, &tok);
                }
            }
        }
        if let Some(sample) = self.sample.take() {
            if self.cfg.learn_enabled && tok.chars().count() > 2 {
                if let Some(p) = self.pred.as_mut() {
                    p.model.measure(&sample, &tok);
                }
            }
        }
        self.prefix.clear();
        if !tok.is_empty() {
            self.append_ctx(&tok);
        }
        if boundary == "sentence"
            && !self.context.is_empty()
            && self.context.last().map(String::as_str) != Some(BOS)
        {
            self.context.push(BOS.to_string());
        }
        let req_id = self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel) + 1;
        let snapshot = self.context.clone();
        if matches!(boundary, "space" | "sentence") && !snapshot.is_empty() {
            self.trigger_next(snapshot, req_id);
        } else {
            publish_suggestions(&self.shared, Vec::new(), HashSet::new());
        }
    }

    fn show_prefix(&mut self) {
        let n = self.prefix.chars().count();
        if n < 2 {
            self.sample = None;
        }
        if n < self.cfg.min_prefix {
            publish_suggestions(&self.shared, vec![], HashSet::new());
            return;
        }
        if let Some(p) = self.pred.as_mut() {
            p.corrections_enabled = self.cfg.corrections;
        }
        let cap_start = self.context.last().map(String::as_str) == Some(BOS);
        let started = Instant::now();
        let matches = self
            .pred
            .as_mut()
            .map(|p| {
                p.get_prefix_matches(
                    &self.prefix,
                    &self.context,
                    self.cfg.num_suggestions,
                    cap_start,
                )
            })
            .unwrap_or_default();
        self.timing(started);
        if self.cfg.learn_enabled && n == 2 {
            self.sample = Some(matches.clone());
        }
        if self.cfg.learn_enabled && !matches.is_empty() {
            let key = clean_token(&self.prefix);
            if !key.is_empty() {
                if let Some(pred) = self.pred.as_mut() {
                    pred.model.shown();
                }
            }
        }
        publish_suggestions(&self.shared, matches, HashSet::new());
    }

    fn handle(&mut self, ev: InputEvent) -> bool {
        if matches!(
            &ev,
            InputEvent::ToggleProfile
                | InputEvent::ResetMemory(_)
                | InputEvent::ToggleLearn
                | InputEvent::SwapPredictor(..)
                | InputEvent::Transfer(_)
        ) {
            self.windows.clear();
            self.active = None;
        }
        match ev {
            InputEvent::Quit => return false,
            InputEvent::BanWord(word) => {
                if let Some(pred) = self.pred.as_mut() {
                    pred.model.hide(&word);
                    self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                }
                set_status(&self.shared, Some(format!("Приховано: {word}")), 3);
                self.show_prefix();
            }
            InputEvent::RestoreWords => {
                if let Some(p) = self.pred.as_mut() {
                    p.model.restore();
                }
                self.show_prefix();
            }
            InputEvent::Apply(c) => {
                self.windows.clear();
                self.active = None;
                self.cfg = c.clone();
                if let Ok(mut cfg) = self.shared.cfg.lock() {
                    *cfg = c;
                }
                self.shared
                    .smart_punct
                    .store(self.cfg.smart_punct, Ordering::Release);
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.num_suggestions = self.cfg.num_suggestions;
                    ui.learning = self.cfg.learn_enabled;
                }
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let h = self.shared.bar_hwnd.load(Ordering::Acquire);
                unsafe {
                    PostMessageW(h, WM_APP_REPOS, 0, 0);
                }
                set_status(&self.shared, Some("Налаштування збережено".into()), 2);
            }
            InputEvent::ToggleProfile => {
                let next_profile = if self.cfg.profile == "work" {
                    "personal"
                } else {
                    "work"
                };
                let mut next_cfg = self.cfg.clone();
                next_cfg.profile = next_profile.to_string();
                if config::save_config(&next_cfg).is_err() {
                    set_status(&self.shared, Some("Помилка збереження".into()), 4);
                    return true;
                }
                if let Ok(mut c) = self.shared.cfg.lock() {
                    *c = next_cfg.clone();
                }
                self.pred = None;
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &next_cfg.ua_dict_path,
                    &next_cfg.en_dict_path,
                    &next_cfg.profile,
                ));
                self.cfg = next_cfg;
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let label = if self.cfg.profile == "work" {
                    "Профіль: Робочий"
                } else {
                    "Профіль: Особистий"
                };
                set_status(&self.shared, Some(label.into()), 4);
            }
            InputEvent::ShowStats(tx) => {
                let stats = self
                    .pred
                    .as_ref()
                    .map(|p| p.model.stats())
                    .unwrap_or_default();
                let mut t: Vec<_> = self.times.iter().copied().collect();
                t.sort_unstable();
                let text = if t.is_empty() {
                    stats
                } else {
                    format!(
                        "{stats}\nЛокальний прогноз • {} вимірів\nМедіана {} мкс • p95 {} мкс",
                        t.len(),
                        t[t.len() / 2],
                        t[(t.len() * 95 - 1) / 100]
                    )
                };
                let _ = tx.send(text);
            }
            InputEvent::Shortcut | InputEvent::Nav => {
                self.clear_prefix(true);
            }
            InputEvent::Window(h) => {
                if self.windows.len() >= 12 {
                    self.windows.clear();
                }
                if self.cfg.learn_enabled && !self.context.is_empty() {
                    if let Some(old) = self.active.take() {
                        if !focus::browser(&old.1) {
                            self.windows.insert(old, self.context.clone());
                        }
                    }
                }
                self.clear_prefix(true);
                self.page = 0;
                self.active = focus::app(h).map(|name| (h, name));
                if let Some(key) = &self.active {
                    if let Some(ctx) = self.windows.remove(key) {
                        self.context = ctx;
                    }
                }
            }
            InputEvent::Incognito => {
                self.windows.clear();
                self.active = None;
                self.clear_prefix(true);
            }
            InputEvent::ResetHistory => {
                self.clear_prefix(true);
            }
            InputEvent::ToggleLearn => {
                self.clear_prefix(true);
                self.shared.ai.clear_cache();
                self.cfg.learn_enabled = !self.cfg.learn_enabled;
                if let Ok(mut c) = self.shared.cfg.lock() {
                    c.learn_enabled = self.cfg.learn_enabled;
                    let _ = config::save_config(&c);
                }
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.learning = self.cfg.learn_enabled;
                }
                let hwnd = self.shared.bar_hwnd.load(Ordering::Acquire);
                if hwnd != 0 {
                    unsafe { PostMessageW(hwnd, WM_APP_UPDATE, 0, 0) };
                }
            }
            InputEvent::ToggleGemini => {
                self.clear_prefix(true);
                self.shared.ai.clear_cache();
                let mut next = self.cfg.clone();
                next.gemini_enabled = !next.gemini_enabled;
                if next.gemini_enabled && next.gemini_api_key.trim().is_empty() {
                    set_status(
                        &self.shared,
                        Some("Додай ключ Gemini в налаштуваннях".into()),
                        8,
                    );
                } else if config::save_config(&next).is_err() {
                    set_status(
                        &self.shared,
                        Some("Не вдалося зберегти config.ini".into()),
                        6,
                    );
                } else {
                    self.cfg = next;
                    if let Ok(mut cfg) = self.shared.cfg.lock() {
                        *cfg = self.cfg.clone();
                    }
                    let msg = if self.cfg.gemini_enabled {
                        "Gemini увімкнено"
                    } else {
                        "Gemini вимкнено"
                    };
                    set_status(&self.shared, Some(msg.into()), 3);
                }
            }
            InputEvent::SwapPredictor(new_pred, new_cfg) => {
                self.pred = Some(*new_pred);
                self.cfg = new_cfg;
                self.shared
                    .smart_punct
                    .store(self.cfg.smart_punct, Ordering::Release);
                self.shared.ai.clear_cache();
                if let Ok(mut ui) = self.shared.ui.lock() {
                    ui.num_suggestions = self.cfg.num_suggestions;
                    ui.learning = self.cfg.learn_enabled;
                    ui.slots = vec![String::new(); ui.num_suggestions];
                    ui.ai_set.clear();
                }
                self.clear_prefix(true);
                let hwnd = self.shared.bar_hwnd.load(Ordering::Acquire);
                if hwnd != 0 {
                    unsafe { PostMessageW(hwnd, WM_APP_REPOS, 0, 0) };
                }
            }
            InputEvent::Transfer(action) => {
                let Some(old) = self.pred.take() else {
                    return true;
                };
                let path = old.db_path.clone();
                drop(old);
                let result = transfer_memory(&path, &config::base_dir(), action);
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &self.cfg.ua_dict_path,
                    &self.cfg.en_dict_path,
                    &self.cfg.profile,
                ));
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                set_status(
                    &self.shared,
                    Some(result.unwrap_or_else(|e| format!("Помилка: {e}"))),
                    10,
                );
            }
            InputEvent::ResetMemory(done_tx) => {
                let db_path = self
                    .pred
                    .as_ref()
                    .map(|p| p.db_path.clone())
                    .unwrap_or_else(|| {
                        config::resolve_db_path_for_profile(
                            &self.cfg.ua_dict_path,
                            &self.cfg.en_dict_path,
                            &self.cfg.profile,
                        )
                    });
                let ua = self.cfg.ua_dict_path.clone();
                let en = self.cfg.en_dict_path.clone();
                // Drop старого SwiftPredictor гарантовано завершує writer-потік і закриває SQLite перед VACUUM
                self.pred = None;
                let res = predictor::clear_learned_memory(&db_path).map_err(|e| e.to_string());
                self.pred = Some(SwiftPredictor::new_with_profile(
                    &ua,
                    &en,
                    &self.cfg.profile,
                ));
                self.shared.ai.clear_cache();
                self.clear_prefix(true);
                let _ = done_tx.send(res);
            }
            InputEvent::ClickSuggestion(idx, epoch) => {
                if self.shared.input_epoch.load(Ordering::Acquire) != epoch {
                    self.clear_prefix(true);
                    return true;
                }
                let chosen = self
                    .shared
                    .ui
                    .lock()
                    .ok()
                    .and_then(|ui| ui.slots.get(idx).cloned())
                    .unwrap_or_default();
                if chosen.is_empty() {
                    return true;
                }
                self.sample = None;
                if self
                    .active
                    .as_ref()
                    .is_none_or(|(h, _)| *h != focus::current())
                {
                    self.clear_prefix(true);
                    return true;
                }
                if self.shared.input_epoch.load(Ordering::Acquire) != epoch {
                    self.clear_prefix(true);
                    return true;
                }
                let typed = std::mem::take(&mut self.prefix);
                let inserted = if !typed.is_empty() && chosen.starts_with(&typed) {
                    paste_text_instantly(&format!("{} ", &chosen[typed.len()..]), 0)
                } else {
                    paste_text_instantly(&format!("{chosen} "), typed.chars().count())
                };
                if !inserted {
                    self.clear_prefix(true);
                    set_status(
                        &self.shared,
                        Some("Вставлення неповне. Перевір текст".into()),
                        4,
                    );
                    return true;
                }
                if self.cfg.learn_enabled {
                    if let Some(pred) = self.pred.as_mut() {
                        pred.model.record_usage(&typed, &chosen);
                        if !typed.is_empty() {
                            pred.model.correction(&typed, &chosen);
                        }
                        if let Ok(ui) = self.shared.ui.lock() {
                            let center = ui.slots.len() / 2;
                            let prev = self.context.last().map(String::as_str).unwrap_or("");
                            for (i, w) in ui.slots.iter().enumerate() {
                                if !w.is_empty() {
                                    pred.model.vote(w, prev, i.abs_diff(center), i == idx);
                                }
                            }
                            pred.model.record(idx == center);
                        }
                    }
                }
                if self.cfg.learn_enabled && !typed.is_empty() && typed == chosen {
                    if let Some(pred) = self.pred.as_mut() {
                        pred.confirm_spelling(&typed);
                    }
                }
                for part in chosen.split_whitespace() {
                    let tok = clean_token(part);
                    if !tok.is_empty() {
                        self.append_ctx(&tok);
                    }
                }
                let req_id = self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel) + 1;
                let snapshot = self.context.clone();
                self.after_space = true;
                self.auto_space = self.cfg.smart_punct;
                self.sync_auto_space();

                self.trigger_next(snapshot, req_id);
            }
            InputEvent::Backspace => {
                let after_space = self.after_space;
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                if !self.prefix.is_empty() {
                    if self.edited.is_none() && self.prefix.chars().count() >= 3 {
                        self.edited = Some(clean_token(&self.prefix));
                    }
                    self.prefix.pop();
                    if self.prefix.is_empty() {
                        self.edited = None;
                        self.sample = None;
                    }
                } else if after_space
                    && !self.context.is_empty()
                    && self.context.last().map(String::as_str) != Some(BOS)
                {
                    if let Some(prev) = self.context.pop() {
                        self.prefix = prev;
                    }
                }
                self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                if !self.prefix.is_empty() {
                    self.show_prefix();
                } else {
                    publish_suggestions(&self.shared, Vec::new(), HashSet::new());
                }
            }
            InputEvent::Space => {
                self.auto_space = false;
                self.sync_auto_space();
                let w = self.prefix.clone();
                self.commit_word(&w, "space");
                self.after_space = !w.is_empty();
            }
            InputEvent::Enter => {
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                let w = self.prefix.clone();
                self.commit_word(&w, "sentence");
            }
            InputEvent::Char(ch) => {
                self.after_space = false;
                self.auto_space = false;
                self.sync_auto_space();
                if is_sent_end(ch) || is_mid_punct(ch) {
                    let w = self.prefix.clone();
                    self.commit_word(&w, if is_sent_end(ch) { "sentence" } else { "punct" });
                } else if is_word_char(ch) {
                    if self.prefix.is_empty() && matches!(ch, '\'' | '’' | 'ʼ' | '-') {
                        return true;
                    }
                    self.prefix.push(ch);
                    self.shared.ai_req_id.fetch_add(1, Ordering::AcqRel);
                    self.show_prefix();
                } else {
                    let w = self.prefix.clone();
                    self.commit_word(&w, "other");
                }
            }
        }
        true
    }
}

pub(super) fn spawn(
    cfg: Config,
    pred: SwiftPredictor,
    worker_shared: Arc<AppShared>,
    rx: mpsc::Receiver<InputEvent>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut st = WorkerState {
            edited: None,
            page: 0,
            times: Default::default(),
            sample: None,
            windows: Default::default(),
            active: None,
            pred: Some(pred),
            cfg,
            context: Vec::new(),
            prefix: String::new(),
            after_space: false,
            auto_space: false,
            shared: worker_shared,
        };
        let mut guard = privacy::Guard::new();
        while let Ok(ev) = rx.recv() {
            if matches!(
                &ev,
                InputEvent::Char(_)
                    | InputEvent::Space
                    | InputEvent::Enter
                    | InputEvent::Backspace
                    | InputEvent::ClickSuggestion(..)
            ) {
                let h = focus::current();
                if st.active.as_ref().is_some_and(|(old, _)| *old != h) {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    if matches!(ev, InputEvent::ClickSuggestion(..)) {
                        continue;
                    }
                }
                if st.active.is_none() {
                    st.active = focus::app(h).map(|name| (h, name));
                }
                let name = st.active.as_ref().map(|x| x.1.as_str()).unwrap_or("");
                let browser = focus::browser(name);
                if name.is_empty()
                    || st.shared.suspended.load(Ordering::Acquire)
                    || focus::excluded(name, &st.cfg.exclude)
                    || focus::current() != h
                {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                }
                let Some(changed) = guard.changed(browser) else {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                };
                if focus::current() != h {
                    st.clear_prefix(true);
                    st.active = None;
                    st.page = 0;
                    continue;
                }
                if browser {
                    let page = focus::page(h);
                    if changed || page == 0 || page != st.page {
                        st.clear_prefix(true);
                        st.page = page;
                        if page == 0 || matches!(ev, InputEvent::ClickSuggestion(..)) {
                            continue;
                        }
                    }
                }
            }
            if !st.handle(ev) {
                break;
            }
        }
    })
}
