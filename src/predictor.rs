use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::config::{load_snippets, resolve_db_path_for_profile};
use crate::text::{cap_first, clean_token, detect_lang, flip_layout, is_dic_word, norm_apos, valid_len, Lang, BOS};

pub const NG_USER_INC: i64 = 5;
pub const NG_STARTER: i64 = 8;
const LEARN_NEW_FREQ: i64 = 60;
const LEARN_BOOST: i64 = 40;
const MAX_NGRAMS: i64 = 300_000;
const BUCKET_REBUILD_COOLDOWN: Duration = Duration::from_secs(30);

enum DbOp {
    Word(String, i64),
    Ngram(String, String, i64),
    Choice(String, String, i64, i64, i64),
    Ban(String),
    Stop,
}

fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn decay_factor(last_used: i64, now: i64) -> f64 {
    if last_used <= 0 || now <= last_used {
        return 1.0;
    }
    let days = (now - last_used) as f64 / 86400.0;
    0.5_f64.powf(days / 90.0)
}

fn backup(c: &Connection, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if cfg!(test) || !c.query_row("SELECT EXISTS(SELECT 1 FROM user_words)", [], |r| r.get::<_,bool>(0))? { return Ok(()); }
    let day = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs()/86400;
    let dir = path.with_extension("backups");
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{day}.db"));
    if dest.exists() { return Ok(()); }
    let tmp = dir.join(format!("{day}-{}.tmp", std::process::id()));
    c.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
    fs::rename(tmp,dest)?;
    let mut copies: Vec<_> = fs::read_dir(dir)?.flatten().filter_map(|e| {
        let name = e.file_name().into_string().ok()?;
        Some((name.strip_suffix(".db")?.parse::<u64>().ok()?,e.path()))
    }).collect();
    copies.sort();
    for (_,file) in copies.into_iter().rev().skip(7) { fs::remove_file(file)?; }
    Ok(())
}

pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS user_words (word TEXT PRIMARY KEY, freq INTEGER);
         CREATE TABLE IF NOT EXISTS ngrams (ctx TEXT, next TEXT, freq INTEGER, PRIMARY KEY (ctx, next));
         CREATE TABLE IF NOT EXISTS choice_stats (ctx TEXT, word TEXT, accepted INTEGER DEFAULT 0, shown INTEGER DEFAULT 0, last_used INTEGER DEFAULT 0, PRIMARY KEY (ctx, word));
         CREATE TABLE IF NOT EXISTS banned_words (word TEXT PRIMARY KEY);",
    )
}

pub fn clear_learned_memory(db_path: &Path) -> rusqlite::Result<()> {
    if !db_path.exists() {
        return Ok(());
    }
    let _ = fs::copy(db_path, db_path.with_extension("bak"));
    let conn = Connection::open(db_path)?;
    let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    init_schema(&conn)?;
    conn.execute("DELETE FROM user_words", [])?;
    conn.execute("DELETE FROM ngrams", [])?;
    let _ = conn.execute("DELETE FROM choice_stats", []);
    let _ = conn.execute("DELETE FROM banned_words", []);
    let _ = conn.execute("DELETE FROM word_pairs", []);
    let _ = conn.execute("DELETE FROM word_trigrams", []);
    conn.execute_batch("VACUUM;")?;
    Ok(())
}

pub struct SwiftPredictor {
    pub db_path: PathBuf,
    storage_dir: PathBuf,
    freq: [HashMap<String, i64>; 2],
    display: [HashMap<String, String>; 2],
    sorted_words: [Vec<String>; 2],
    bucket_cache: HashMap<(usize, char), Vec<String>>,
    bucket_dirty: HashSet<(usize, char)>,
    bucket_ts: HashMap<(usize, char), Instant>,
    ngrams: HashMap<String, HashMap<String, i64>>,
    ngram_tot: HashMap<String, i64>,
    pending: HashMap<String, u8>,
    uses: HashMap<String, i64>,
    everyday: [HashSet<String>; 2],
    choice_stats: HashMap<String, HashMap<String, (i64, i64, i64)>>,
    choice_dirty: HashSet<(String, String)>,
    last_choice_flush: Instant,
    banned: HashSet<String>,
    snippets: HashMap<String, String>,
    shown_total: u64,
    accepted_total: u64,
    db_tx: Sender<DbOp>,
    writer: Option<JoinHandle<()>>,
}

impl SwiftPredictor {
    pub fn new(ua_dict_path: &str, en_dict_path: &str) -> Self {
        Self::new_with_profile(ua_dict_path, en_dict_path, "personal")
    }

    pub fn new_with_profile(ua_dict_path: &str, en_dict_path: &str, profile: &str) -> Self {
        let db_path = resolve_db_path_for_profile(ua_dict_path, en_dict_path, profile);
        let storage_dir = db_path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        let (db_tx, db_rx) = mpsc::channel::<DbOp>();
        let writer_db_path = db_path.clone();
        let writer = thread::spawn(move || Self::writer_loop(writer_db_path, db_rx));

        let mut pred = Self {
            db_path,
            storage_dir,
            freq: [HashMap::new(), HashMap::new()],
            display: [HashMap::new(), HashMap::new()],
            sorted_words: [Vec::new(), Vec::new()],
            bucket_cache: HashMap::new(),
            bucket_dirty: HashSet::new(),
            bucket_ts: HashMap::new(),
            ngrams: HashMap::new(),
            ngram_tot: HashMap::new(),
            pending: HashMap::new(),
            uses: HashMap::new(),
            everyday: [HashSet::new(), HashSet::new()],
            choice_stats: HashMap::new(),
            choice_dirty: HashSet::new(),
            last_choice_flush: Instant::now(),
            banned: HashSet::new(),
            snippets: load_snippets().into_iter().collect(),
            shown_total: 0,
            accepted_total: 0,
            db_tx,
            writer: Some(writer),
        };
        pred.load(ua_dict_path, en_dict_path);
        pred
    }

    fn writer_loop(db_path: PathBuf, rx: mpsc::Receiver<DbOp>) {
        let mut batch = Vec::new();
        let mut conn_opt: Option<Connection> = None;
        let mut done = false;
        while !done {
            if batch.is_empty() { match rx.recv() {
                Ok(DbOp::Stop) | Err(_) => break,
                Ok(op) => batch.push(op),
            } }
            while batch.len() < 100 {
                match rx.recv_timeout(Duration::from_millis(75)) {
                    Ok(DbOp::Stop) | Err(RecvTimeoutError::Disconnected) => { done = true; break; }
                    Err(RecvTimeoutError::Timeout) => break,
                    Ok(op) => batch.push(op),
                }
            }
            let save = |conn_opt: &mut Option<Connection>| -> rusqlite::Result<()> {
                if conn_opt.is_none() {
                    let c = Connection::open(&db_path)?;
                    c.busy_timeout(Duration::from_secs(2))?;
                    let _ = c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
                    init_schema(&c)?;
                    *conn_opt = Some(c);
                }
                let c = conn_opt.as_mut().unwrap();
                let tx = c.transaction()?;
                for op in &batch {
                    match op {
                        DbOp::Word(w,f) => { tx.execute("INSERT OR REPLACE INTO user_words(word,freq) VALUES (?1,?2)",params![w,f])?; }
                        DbOp::Ngram(k,w,f) => { tx.execute("INSERT OR REPLACE INTO ngrams(ctx,next,freq) VALUES (?1,?2,?3)",params![k,w,f])?; }
                        DbOp::Choice(ctx,w,acc,sh,ts) => { tx.execute("INSERT OR REPLACE INTO choice_stats(ctx,word,accepted,shown,last_used) VALUES (?1,?2,?3,?4,?5)",params![ctx,w,acc,sh,ts])?; }
                        DbOp::Ban(w) => {
                            let _ = tx.execute("INSERT OR IGNORE INTO banned_words(word) VALUES (?1)", params![w]);
                            let _ = tx.execute("DELETE FROM user_words WHERE word=?1", params![w]);
                            let _ = tx.execute("DELETE FROM ngrams WHERE next=?1", params![w]);
                            let _ = tx.execute("DELETE FROM choice_stats WHERE word=?1", params![w]);
                        }
                        DbOp::Stop => {}
                    }
                }
                tx.commit()
            };
            if save(&mut conn_opt).is_ok() || { conn_opt = None; save(&mut conn_opt).is_ok() } {
                batch.clear();
            } else {
                let _ = fs::write(db_path.with_extension("write-error.log"),"SQLite write failed. Check disk space and permissions.");
                thread::sleep(Duration::from_millis(500));
                if done || batch.len() >= 100 { conn_opt = None; if save(&mut conn_opt).is_err() { break; } batch.clear(); }
            }
        }
    }
    fn set_word(&mut self, lang: Lang, w: &str, f: i64, keep_max: bool, insort: bool) {
        let li = lang.idx();
        let Some(first_ch) = w.chars().next() else {
            return;
        };
        if let Some(cur) = self.freq[li].get_mut(w) {
            if !keep_max || f > *cur {
                *cur = f;
                self.bucket_dirty.insert((li, first_ch));
            }
        } else {
            self.freq[li].insert(w.to_string(), f);
            if insort {
                let pos = self.sorted_words[li].partition_point(|x| x.as_str() < w);
                self.sorted_words[li].insert(pos, w.to_string());
            }
            self.bucket_dirty.insert((li, first_ch));
        }
    }

    fn decode_text(bytes: &[u8]) -> String {
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            return String::from_utf8_lossy(&bytes[3..]).into_owned();
        }
        if bytes.starts_with(&[0xFF, 0xFE]) {
            let (cow, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
            return cow.into_owned();
        }
        if bytes.starts_with(&[0xFE, 0xFF]) {
            let (cow, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
            return cow.into_owned();
        }
        match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => encoding_rs::WINDOWS_1251.decode(bytes).0.into_owned(),
        }
    }

    fn read_dic_file(&mut self, path: &Path, forced_lang: Option<Lang>, base_boost: i64) {
        if !path.is_file() {
            return;
        }
        let Ok(bytes) = fs::read(path) else {
            return;
        };
        let text = Self::decode_text(&bytes);
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if lines.is_empty() {
            return;
        }
        let flat = lines[0].chars().all(|c| c.is_ascii_digit())
            || lines.iter().take(50).any(|l| l.contains('/'));
        let total = lines.len() as i64;

        for (idx, raw) in lines.iter().enumerate() {
            let mut parts = raw.split('\t');
            let first = parts.next().unwrap_or("");
            let orig: String = first
                .split('/')
                .next()
                .unwrap_or("")
                .trim()
                .chars()
                .map(norm_apos)
                .collect();
            let low = orig.to_lowercase();
            if !valid_len(&low) || orig.chars().all(|c| c.is_ascii_digit()) || !is_dic_word(&low) {
                continue;
            }
            let lang = forced_lang.unwrap_or_else(|| detect_lang(&low));
            let f = if let Some(wt_str) = parts.next() {
                if let Ok(wt) = wt_str.trim().parse::<i64>() {
                    wt + base_boost
                } else if flat {
                    5 + base_boost
                } else {
                    ((total - idx as i64) / 500).max(1) + base_boost
                }
            } else if flat {
                5 + base_boost
            } else {
                ((total - idx as i64) / 500).max(1) + base_boost
            };

            self.set_word(lang, &low, f, true, false);
            let li = lang.idx();
            if base_boost > 0 && !self.everyday[li].is_empty() {
                self.everyday[li].insert(low.clone());
            }
            if orig != low && orig.chars().next().map(char::is_uppercase).unwrap_or(false) {
                self.display[li].entry(low).or_insert(orig);
            } else if orig == low {
                self.display[li].remove(&low);
            }
        }
    }

    fn load(&mut self, ua_dict_path: &str, en_dict_path: &str) {
        if !ua_dict_path.is_empty() {
            self.read_dic_file(Path::new(ua_dict_path), Some(Lang::Uk), 0);
        }
        if !en_dict_path.is_empty() {
            self.read_dic_file(Path::new(en_dict_path), Some(Lang::En), 0);
        }
        let custom_dic = self.storage_dir.join("custom.dic");
        for li in 0..2 {
            let mut common: Vec<_> = self.freq[li].iter().filter(|(_, f)| **f > 4).collect();
            common.sort_unstable_by(|(a, fa), (b, fb)| fb.cmp(fa).then_with(|| a.cmp(b)));
            if let Some((_, threshold)) = common.get(9999) {
                let cutoff = **threshold;
                self.everyday[li] = common.iter().take_while(|(_, f)| **f >= cutoff)
                    .map(|(w, _)| (*w).clone()).collect();
            }
        }
        self.read_dic_file(&custom_dic, None, 50);

        if let Ok(conn) = Connection::open(&self.db_path) {
            let _ = init_schema(&conn);
            Self::migrate_old_tables(&conn);
            if backup(&conn, &self.db_path).is_ok() { Self::prune_ngrams(&conn); }

            if let Ok(mut stmt) = conn.prepare("SELECT word, freq FROM user_words") {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                {
                    for row in rows.flatten() {
                        let w = clean_token(&row.0);
                        if valid_len(&w) {
                            let lang = detect_lang(&w);
                            let count = if row.1 == 300 { 1 } else { match self.freq[lang.idx()].get(&w) {
                                Some(base) => row.1.saturating_sub(*base) / LEARN_BOOST,
                                None => 2 + row.1.saturating_sub(LEARN_NEW_FREQ) / LEARN_BOOST,
                            }};
                            self.uses.insert(w.clone(), count.max(1));
                            self.set_word(lang, &w, row.1, true, false);
                        }
                    }
                }
            }
            if let Ok(mut stmt) = conn.prepare("SELECT word FROM banned_words") {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for w in rows.flatten() {
                        self.banned.insert(w.clone());
                        for li in 0..2 {
                            self.freq[li].remove(&w);
                        }
                    }
                }
            }
            if let Ok(mut stmt) = conn.prepare("SELECT ctx, word, accepted, shown, last_used FROM choice_stats") {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                }) {
                    for (ctx, word, acc, sh, ts) in rows.flatten() {
                        self.accepted_total = self.accepted_total.saturating_add(acc.max(0) as u64);
                        self.shown_total = self.shown_total.saturating_add(sh.max(0) as u64);
                        self.choice_stats.entry(ctx).or_default().insert(word, (acc, sh, ts));
                    }
                }
            }
            if let Ok(mut stmt) = conn.prepare("SELECT ctx, next, freq FROM ngrams") {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                }) {
                    for row in rows.flatten() {
                        if !row.0.is_empty() && !row.1.is_empty() {
                            self.ng_add_mem(&row.0, &row.1, row.2, true);
                        }
                    }
                }
            }
        }

        for li in 0..2 {
            let mut words: Vec<String> = self.freq[li].keys().cloned().collect();
            words.sort();
            self.sorted_words[li] = words;
        }
    }

    fn migrate_old_tables(conn: &Connection) {
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM ngrams", [], |r| r.get(0))
            .unwrap_or(0);
        if count > 0 {
            return;
        }
        let mut tables = HashSet::new();
        if let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                for name in rows.flatten() {
                    tables.insert(name);
                }
            }
        }
        if tables.contains("word_pairs") {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO ngrams (ctx, next, freq) \
                 SELECT prev_word, next_word, freq FROM word_pairs",
                [],
            );
        }
        if tables.contains("word_trigrams") {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO ngrams (ctx, next, freq) \
                 SELECT w1 || ' ' || w2, w3, freq FROM word_trigrams",
                [],
            );
        }
    }

    fn prune_ngrams(conn: &Connection) {
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM ngrams", [], |r| r.get(0))
            .unwrap_or(0);
        if n > MAX_NGRAMS {
            let _ = conn.execute("DELETE FROM ngrams WHERE rowid IN
                (SELECT rowid FROM ngrams ORDER BY freq ASC, rowid ASC LIMIT ?1)",
                params![n - MAX_NGRAMS]);
        }
    }
    fn ng_add_mem(&mut self, ctx: &str, nxt: &str, value: i64, replace: bool) -> i64 {
        let d = self.ngrams.entry(ctx.to_string()).or_default();
        let old = d.get(nxt).copied().unwrap_or(0);
        let new_val = if replace { value } else { old + value };
        d.insert(nxt.to_string(), new_val);
        let tot = self.ngram_tot.entry(ctx.to_string()).or_insert(0);
        *tot += new_val - old;
        new_val
    }

    fn is_known(&self, tok: &str) -> bool {
        tok == BOS || self.freq[0].contains_key(tok) || self.freq[1].contains_key(tok)
    }

    pub fn accuracy_stats(&self) -> (u64, u64) {
        (self.accepted_total, self.shown_total)
    }

    pub fn flush_choices(&mut self) {
        if self.choice_dirty.is_empty() {
            return;
        }
        for key in self.choice_dirty.drain() {
            if let Some(&(acc, sh, last)) = self.choice_stats.get(&key.0).and_then(|m| m.get(&key.1)) {
                let _ = self.db_tx.send(DbOp::Choice(key.0, key.1, acc, sh, last));
            }
        }
        self.last_choice_flush = Instant::now();
    }

    pub fn record_shown(&mut self, ctx_key: &str, words: &[String]) {
        let ts = now_ts();
        for w in words {
            let tok = clean_token(w);
            if tok.is_empty() || self.banned.contains(&tok) {
                continue;
            }
            self.shown_total = self.shown_total.saturating_add(1);
            let entry = self
                .choice_stats
                .entry(ctx_key.to_string())
                .or_default()
                .entry(tok.clone())
                .or_insert((0, 0, ts));
            entry.1 += 1;
            self.choice_dirty.insert((ctx_key.to_string(), tok));
        }
        if self.last_choice_flush.elapsed() >= Duration::from_secs(5) {
            self.flush_choices();
        }
    }

    pub fn record_choice(&mut self, ctx_key: &str, chosen: &str) {
        let tok = clean_token(chosen);
        if tok.is_empty() {
            return;
        }
        let ts = now_ts();
        self.accepted_total = self.accepted_total.saturating_add(1);
        let entry = self
            .choice_stats
            .entry(ctx_key.to_string())
            .or_default()
            .entry(tok.clone())
            .or_insert((0, 0, ts));
        entry.0 += 1;
        entry.2 = ts;
        let _ = self.db_tx.send(DbOp::Choice(ctx_key.to_string(), tok, entry.0, entry.1, entry.2));
    }

    pub fn ban_word(&mut self, word: &str) {
        let tok = clean_token(word);
        if tok.is_empty() {
            return;
        }
        self.banned.insert(tok.clone());
        self.uses.remove(&tok);
        for li in 0..2 {
            self.freq[li].remove(&tok);
            self.sorted_words[li].retain(|w| w != &tok);
            if let Some(ch) = tok.chars().next() {
                self.bucket_dirty.insert((li, ch));
            }
        }
        for m in self.choice_stats.values_mut() {
            m.remove(&tok);
        }
        self.choice_stats.retain(|_, m| !m.is_empty());
        self.choice_dirty.retain(|(_, w)| w != &tok);
        for (ctx, d) in self.ngrams.iter_mut() {
            if let Some(removed_freq) = d.remove(&tok) {
                if let Some(tot) = self.ngram_tot.get_mut(ctx) {
                    *tot = (*tot - removed_freq).max(0);
                }
            }
        }
        self.ngrams.retain(|ctx, d| {
            let keep = !d.is_empty();
            if !keep {
                self.ngram_tot.remove(ctx);
            }
            keep
        });
        let _ = self.db_tx.send(DbOp::Ban(tok));
    }

    pub fn confirm_spelling(&mut self, word: &str) {
        let w = clean_token(word);
        if valid_len(&w) && !self.is_known(&w) {
            self.pending.insert(w, 1);
        }
    }

    pub fn learn(&mut self, word: &str, history: &[String]) {
        let w = clean_token(word);
        if !valid_len(&w) || self.banned.contains(&w) {
            return;
        }
        let lang = detect_lang(&w);
        let li = lang.idx();
        let new_f = match self.freq[li].get(&w).copied() {
            None => {
                let cnt = self.pending.entry(w.clone()).or_insert(0);
                *cnt += 1;
                if *cnt < 2 {
                    if self.pending.len() > 3000 {
                        self.pending.clear();
                    }
                    return;
                }
                self.pending.remove(&w);
                self.uses.insert(w.clone(), 1);
                LEARN_NEW_FREQ
            }
            Some(cur) => cur + LEARN_BOOST,
        };
        *self.uses.entry(w.clone()).or_default() += 1;
        self.set_word(lang, &w, new_f, false, true);
        let _ = self.db_tx.send(DbOp::Word(w.clone(), new_f));

        let start = history.len().saturating_sub(3).max(history.iter().rposition(|w| w == BOS).unwrap_or(0));
        let hist = &history[start..];
        for n in 1..=3 {
            if hist.len() < n {
                break;
            }
            let ctx_slice = &hist[hist.len() - n..];
            if !ctx_slice.iter().all(|t| self.is_known(t)) {
                continue;
            }
            let ctx = ctx_slice.join(" ");
            if !ctx_slice.iter().any(|t| t == BOS) {
                let key = format!("@{ctx}");
                let count = self.ng_add_mem(&key, &w, 1, false);
                let _ = self.db_tx.send(DbOp::Ngram(key, w.clone(), count));
            }
            let new_val = self.ng_add_mem(&ctx, &w, NG_USER_INC, false);
            let _ = self.db_tx.send(DbOp::Ngram(ctx, w.clone(), new_val));
        }
    }

    fn next_dist(&self, context: &[String]) -> HashMap<String, f64> {
        let start = context.len().saturating_sub(3).max(context.iter().rposition(|w| w == BOS).unwrap_or(0));
        let ctx = &context[start..];
        let mut dist: HashMap<String, f64> = HashMap::new();
        for &(n, wt) in &[(3usize, 0.5f64), (2, 0.3), (1, 0.2)] {
            if ctx.len() < n {
                continue;
            }
            let key = ctx[ctx.len() - n..].join(" ");
            if let Some(d) = self.ngrams.get(&key) {
                let total = (*self.ngram_tot.get(&key).unwrap_or(&1)).max(1) as f64;
                for (w, &c) in d {
                    *dist.entry(w.clone()).or_insert(0.0) += wt * (c as f64) / (total + 10.0);
                }
            }
        }
        for n in (1..=ctx.len()).rev() {
            let key = format!("@{}", ctx[ctx.len()-n..].join(" "));
            if let Some(personal) = self.ngrams.get(&key) {
                let mut matched = false;
                for (word, &count) in personal {
                    if count >= 2 {
                        *dist.entry(word.clone()).or_default() += 2.0 + (count as f64).ln() * n as f64;
                        matched = true;
                    }
                }
                if matched { break; }
            }
        }
        dist
    }

    fn fmt(&self, w: &str, cap: bool) -> String {
        if w == BOS {
            return w.to_string();
        }
        let li = detect_lang(w).idx();
        let form = self.display[li].get(w).map(String::as_str).unwrap_or(w);
        if cap {
            cap_first(form)
        } else {
            form.to_string()
        }
    }

    fn extend_phrase(&self, context: &[String], first: &str, max_extra: usize) -> Vec<String> {
        let mut chain: Vec<String> = context.to_vec();
        chain.push(first.to_string());
        let mut extra = Vec::new();
        for _ in 0..max_extra {
            if chain.len() < 2 {
                break;
            }
            let key = chain[chain.len() - 2..].join(" ");
            let personal = format!("@{key}");
            if let Some(d) = self.ngrams.get(&personal) {
                if let Some((word, &count)) = d.iter().max_by_key(|kv| kv.1) {
                    let p_total = self.ngram_tot.get(&personal).copied().unwrap_or(1).max(1) as f64;
                    if count >= 2 && count as f64 >= 0.6 * p_total {
                        extra.push(word.clone());
                        chain.push(word.clone());
                        continue;
                    }
                }
            }
            let Some(d) = self.ngrams.get(&key) else {
                break;
            };
            let total = (*self.ngram_tot.get(&key).unwrap_or(&1)).max(1) as f64;
            let Some((w, &cnt)) = d.iter().max_by_key(|kv| kv.1) else {
                break;
            };
            if w == BOS || cnt < NG_STARTER || (cnt as f64) / total < 0.6 {
                break;
            }
            extra.push(w.clone());
            chain.push(w.clone());
        }
        extra
    }

    pub fn predict_next(&self, context: &[String], limit: usize) -> Vec<String> {
        if context.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut dist = self.next_dist(context);
        dist.remove(BOS);
        let mut ranked: Vec<(String, f64)> = dist.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (w, _) in ranked {
            if self.banned.contains(&w) || !seen.insert(w.clone()) {
                continue;
            }
            let mut parts = vec![self.fmt(&w, false)];
            for r in self.extend_phrase(context, &w, 2) {
                parts.push(self.fmt(&r, false));
            }
            out.push(parts.join(" "));
            if out.len() >= limit {
                break;
            }
        }
        out
    }

    fn corrections(&self, chars: &[char], lang: Lang) -> HashSet<String> {
        let dict = &self.freq[lang.idx()];
        let alphabet = match lang {
            Lang::Uk => "абвгґдеєжзиіїйклмнопрстуфхцчшщьюя'-",
            Lang::En => "abcdefghijklmnopqrstuvwxyz'-",
        };
        let mut hits = HashSet::new();
        let mut buf = String::with_capacity(chars.len() * 4 + 4);
        for i in 0..=chars.len() {
            buf.clear();
            buf.extend(&chars[..i]);
            let end = buf.len();
            let mut check = |middle: &[char], skip: usize| {
                buf.truncate(end);
                buf.extend(middle);
                buf.extend(&chars[i + skip..]);
                if dict.contains_key(buf.as_str()) { hits.insert(buf.clone()); }
            };
            if i < chars.len() { check(&[], 1); }
            if i + 1 < chars.len() { check(&[chars[i + 1], chars[i]], 2); }
            for c in alphabet.chars() {
                check(&[c], 0);
                if i < chars.len() && chars[i] != c { check(&[c], 1); }
            }
        }
        hits
    }

    fn osa(a: &[char], b: &[char], max_d: usize) -> usize {
        let (la, lb) = (a.len(), b.len());
        if la.abs_diff(lb) > max_d {
            return max_d + 1;
        }
        // Усі три буфери мають сталу довжину lb + 1 для безпечного циклічного swap
        let mut prev2 = vec![0usize; lb + 1];
        let mut prev: Vec<usize> = (0..=lb).collect();
        let mut cur = vec![0usize; lb + 1];
        for i in 1..=la {
            cur[0] = i;
            let mut row_min = i;
            for j in 1..=lb {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    v = v.min(prev2[j - 2] + 1);
                }
                cur[j] = v;
                if v < row_min {
                    row_min = v;
                }
            }
            if row_min > max_d {
                return max_d + 1;
            }
            std::mem::swap(&mut prev2, &mut prev);
            std::mem::swap(&mut prev, &mut cur);
        }
        prev[lb]
    }

    fn bucket(&mut self, lang: Lang, ch: char) -> &[String] {
        let key = (lang.idx(), ch);
        let now = Instant::now();
        let need_rebuild = !self.bucket_cache.contains_key(&key)
            || (self.bucket_dirty.contains(&key)
                && self
                    .bucket_ts
                    .get(&key)
                    .map(|t| now.duration_since(*t) > BUCKET_REBUILD_COOLDOWN)
                    .unwrap_or(true));
        if need_rebuild {
            let li = lang.idx();
            let freq = &self.freq[li];
            let words = &self.sorted_words[li];
            let ch_s = ch.to_string();
            let hi_key = format!("{ch}\u{10FFFF}");
            let lo = words.partition_point(|w| w.as_str() < ch_s.as_str());
            let hi = lo + words[lo..].partition_point(|w| w.as_str() < hi_key.as_str());
            let mut bucket = words[lo..hi].to_vec();
            bucket.sort_by(|a, b| freq.get(b).unwrap_or(&0).cmp(freq.get(a).unwrap_or(&0)));
            bucket.truncate(6000);
            self.bucket_cache.insert(key, bucket);
            self.bucket_dirty.remove(&key);
            self.bucket_ts.insert(key, now);
        }
        self.bucket_cache.get(&key).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn get_prefix_matches(
        &mut self,
        prefix: &str,
        context_words: &[String],
        limit: usize,
        cap_start: bool,
    ) -> Vec<String> {
        self.get_prefix_matches_inner(prefix, context_words, limit, cap_start, true)
    }

    fn get_prefix_matches_inner(
        &mut self,
        prefix: &str,
        context_words: &[String],
        limit: usize,
        cap_start: bool,
        allow_flip: bool,
    ) -> Vec<String> {
        let p = clean_token(prefix);
        if p.is_empty() || limit == 0 {
            return Vec::new();
        }
        let is_cap = cap_start
            || prefix
                .chars()
                .next()
                .map(char::is_uppercase)
                .unwrap_or(false);
        let lang = detect_lang(&p);
        let li = lang.idx();
        let dist = if context_words.is_empty() {
            HashMap::new()
        } else {
            self.next_dist(context_words)
        };
        let p_chars: Vec<char> = p.chars().collect();
        let first_ch = p_chars[0];

        if p_chars.len() == 1 {
            let _ = self.bucket(lang, first_ch);
        }
        let pool: Vec<&str> = if p_chars.len() == 1 {
            let bucket = self.bucket_cache.get(&(li, first_ch)).map(Vec::as_slice).unwrap_or(&[]);
            let mut v: Vec<&str> = bucket.iter().take(250).map(String::as_str).collect();
            let seen_pool: HashSet<&str> = v.iter().copied().collect();
            for w in dist.keys() {
                if w != BOS
                    && !seen_pool.contains(w.as_str())
                    && w.starts_with(first_ch)
                    && self.freq[li].contains_key(w)
                {
                    v.push(w.as_str());
                }
            }
            v
        } else {
            let words = &self.sorted_words[li];
            let lo = words.partition_point(|w| w.as_str() < p.as_str());
            let hi_key = format!("{p}\u{10FFFF}");
            let hi = lo + words[lo..].partition_point(|w| w.as_str() < hi_key.as_str());
            words[lo..hi].iter().map(String::as_str).collect()
        };

        let freq = &self.freq[li];
        let now = now_ts();
        let choice_stats = &self.choice_stats;
        let score_of = |w: &str| -> f64 {
            let base = *freq.get(w).unwrap_or(&0) as f64;
            let context = *dist.get(w).unwrap_or(&0.0);
            let mut choice_bonus = 0.0;
            if let Some(&(acc, sh, last)) = choice_stats.get(p.as_str()).and_then(|m| m.get(w)) {
                let dec = decay_factor(last, now);
                if acc > 0 {
                    choice_bonus += 18_000.0 * (acc as f64 / (sh.max(1) as f64 + 1.0)) * dec;
                } else if sh >= 3 {
                    choice_bonus -= 400.0;
                }
            }
            if p_chars.len() >= 2 {
                let repeats = (self.uses.get(w).copied().unwrap_or(0) - 1).clamp(0, 20);
                base.min(5000.0) + 2800.0 * repeats as f64 + 4000.0 * context
                    + choice_bonus
                    + if context >= 2.0 { 65000.0 } else { 0.0 }
            } else {
                base + 20_000.0 * context + choice_bonus
            }
        };
        let core = &self.everyday[li];
        let short = p_chars.len() <= 3 && !core.is_empty() && pool.iter().any(|&w|
            core.contains(w) || self.uses.contains_key(w) || dist.contains_key(w));
        let mut ranked: Vec<(f64, String)> = pool.into_iter()
            .filter(|&w| !short || core.contains(w) || self.uses.contains_key(w)
                || dist.contains_key(w) || w == p.as_str())
            .map(|w| (score_of(w), w.to_string())).collect();
        let compare = |a: &(f64, String), b: &(f64, String)| {
            b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1))
        };
        if ranked.len() > limit {
            ranked.select_nth_unstable_by(limit, compare);
            ranked.truncate(limit);
        }
        ranked.sort_by(compare);
        if p_chars.len() >= 3 && p_chars.len() <= 36 && !freq.contains_key(&p) {
            let mut fixes: Vec<_> = self.corrections(&p_chars, lang).into_iter()
                .filter(|w| !w.starts_with(&p))
                .map(|w| (score_of(&w), w)).collect();
            fixes.sort_by(compare);
            if let Some((score, word)) = fixes.into_iter().next() {
                let position = if ranked.is_empty() || score > ranked[0].0 + 1500.0 { 0 } else { 1 };
                ranked.insert(position, (score, word));
                ranked.truncate(limit);
            }
        }
        let mut seen: HashSet<String> = ranked.iter().map(|(_, w)| w.clone()).collect();
        let mut results: Vec<String> = ranked.into_iter().map(|(_, w)| self.fmt(&w, is_cap)).collect();

        if results.len() < limit && (4..=36).contains(&p_chars.len()) {
            let max_d = if p_chars.len() <= 4 { 1 } else { 2 };
            let lp = p_chars.len();
            let _ = self.bucket(lang, first_ch);
            let candidates = self.bucket_cache.get(&(li, first_ch)).map(Vec::as_slice).unwrap_or(&[]);
            let mut fuzzy: Vec<(f32, f64, String)> = Vec::new();
            for w in candidates.iter().take(1500) {
                if seen.contains(w.as_str()) {
                    continue;
                }
                let wc: Vec<char> = w.chars().collect();
                let lw = wc.len();
                let mut d_opt = None;
                if lw.abs_diff(lp) <= max_d {
                    let dd = Self::osa(&p_chars, &wc, max_d);
                    if dd <= max_d {
                        d_opt = Some(dd as f32);
                    }
                }
                if d_opt.is_none() && lw > lp && Self::osa(&p_chars, &wc[..lp], 1) == 1 {
                    d_opt = Some(1.5);
                }
                if let Some(d) = d_opt {
                    let sc = *self.freq[li].get(w.as_str()).unwrap_or(&0) as f64
                        + 20_000.0 * *dist.get(w.as_str()).unwrap_or(&0.0);
                    fuzzy.push((d, -sc, w.clone()));
                }
            }
            fuzzy.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then_with(|| a.1.total_cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            for (_, _, w) in fuzzy {
                if results.len() >= limit {
                    break;
                }
                seen.insert(w.clone());
                results.push(self.fmt(&w, is_cap));
            }
        }
        if limit >= 2 && (3..=35).contains(&p_chars.len()) && !self.is_known(&p)
            && !results.iter().any(|s| clean_token(s) == p)
        {
            results.insert(1.min(results.len()), prefix.to_string());
            results.truncate(limit);
        }
        if allow_flip && results.is_empty() && p_chars.len() >= 2 {
            let flipped = flip_layout(&p);
            if flipped != p && !flipped.is_empty() && detect_lang(&flipped) != lang {
                let alt = self.get_prefix_matches_inner(&flipped, context_words, limit, cap_start, false);
                if !alt.is_empty() {
                    return alt;
                }
            }
        }
        if let Some(snip) = self.snippets.get(&p) {
            if !results.iter().any(|r| r == snip) {
                results.insert(0, snip.clone());
                results.truncate(limit);
            }
        }
        results
    }
}

impl Drop for SwiftPredictor {
    fn drop(&mut self) {
        self.flush_choices();
        let _ = self.db_tx.send(DbOp::Stop);
        if let Some(h) = self.writer.take() {
            let _ = h.join();
        }
        if let Ok(conn) = Connection::open(&self.db_path) {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frequent_words_from_two_letters() {
        let dir = std::env::temp_dir().join(format!("hvk-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("test.dic");
        fs::write(&file, "просто\t5000\nпривіт\t10\nмало\t5000\nмагазин\t10\n").unwrap();
        let path = file.to_str().unwrap();
        for first in [true, false] {
            let mut p = SwiftPredictor::new(path, "");
            if first {
                let choices = p.get_prefix_matches("зумокіт", &[], 3, false);
                assert!(choices.iter().any(|w| w == "зумокіт"));
                assert!(!p.is_known("зумокіт"));
                p.confirm_spelling("зумокіт");
                p.learn("зумокіт", &[]);
            }
            assert!(p.is_known("зумокіт"));
            for (prefix, word) in [("пр","привіт"),("ма","магазин"),("he","hello")] {
                if first {
                    for _ in 0..3 { p.learn(word, &[]); }
                }
                assert_eq!(p.get_prefix_matches(prefix, &[], 1, false), vec![word]);
                assert_eq!(p.get_prefix_matches(prefix, &[], 1, true), vec![cap_first(word)]);
            }
            assert!(p.get_prefix_matches("pr", &[], 3, false).iter().all(|w| w != "привіт"));
            let hello = vec!["привіт".to_string()];
            let how = vec!["привіт".to_string(), "як".to_string()];
            if first {
                p.ng_add_mem("привіт", "друже", 1000, false);
                for _ in 0..3 {
                    p.learn("як", &hello);
                    p.learn("ти", &how);
                }
            }
            assert_eq!(p.predict_next(&hello, 1), vec!["як ти"]);
            assert_eq!(p.predict_next(&how, 1), vec!["ти"]);
            p.everyday[0].insert("просто".into());
            p.set_word(Lang::Uk, "призма", 4, false, true);
            let early = p.get_prefix_matches("пр", &[], 5, false);
            assert_eq!(early[0], "привіт");
            assert!(!early.iter().any(|w| w == "призма"));
            assert_eq!(p.get_prefix_matches("приз", &[], 1, false), vec!["призма"]);
            for typo in ["пивіт", "приивіт", "привит", "првиіт", "оривіт", "ривіт"] {
                assert_eq!(p.get_prefix_matches(typo, &[], 1, false), vec!["привіт"], "{typo}");
            }
            assert_eq!(p.get_prefix_matches("hlelo", &[], 1, false), vec!["hello"]);
            assert_eq!(p.predict_next(&["привіт".into(), BOS.into()], 3), Vec::<String>::new());
        }
        for name in ["test.dic", "hvk_context_memory.db"] {
            fs::remove_file(dir.join(name)).unwrap();
        }
        let _ = fs::remove_dir(dir);
    }
}
