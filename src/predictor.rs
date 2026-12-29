use crate::{adaptive, quality};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rusqlite::{params, Connection};

use crate::config::resolve_db_path_for_profile;
use crate::text::{
    cap_first, clean_token, detect_lang, is_dic_word, norm_apos, valid_len, Lang, BOS,
};

pub const NG_USER_INC: i64 = 5;
pub const NG_STARTER: i64 = 8;
const LEARN_NEW_FREQ: i64 = 60;
const LEARN_BOOST: i64 = 40;
const MAX_NGRAMS: i64 = 300_000;
const BUCKET_REBUILD_COOLDOWN: Duration = Duration::from_secs(30);

pub(crate) enum DbOp {
    Feedback(String, f64, i64),
    Word(String, i64),
    Ngram(String, String, i64),
    Stop,
}

pub(crate) fn recover(c: &mut Connection, path: &Path) -> rusqlite::Result<()> {
    let pending = path.with_extension("pending.db");
    if !pending.exists() {
        return Ok(());
    }
    c.execute(
        "ATTACH DATABASE ?1 AS pending",
        [pending.to_string_lossy().as_ref()],
    )?;
    let result = (|| -> rusqlite::Result<()> {
        let tx = c.transaction()?;
        for table in ["user_words", "feedback", "ngrams"] {
            tx.execute_batch(&format!("INSERT OR REPLACE INTO main.{table} SELECT * FROM pending.{table};DELETE FROM pending.{table};"))?;
        }
        tx.commit()
    })();
    c.execute_batch("DETACH DATABASE pending;")?;
    result?;
    let _ = fs::remove_file(pending);
    Ok(())
}
fn backup(c: &Connection, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if !c.query_row("SELECT EXISTS(SELECT 1 FROM user_words) OR EXISTS(SELECT 1 FROM feedback) OR EXISTS(SELECT 1 FROM ngrams WHERE ctx LIKE '@%')", [], |r| r.get::<_,bool>(0))? { return Ok(()); }
    let day = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        / 86400;
    let dir = path.with_extension("backups");
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{day}.db"));
    if dest.exists() {
        return Ok(());
    }
    let tmp = dir.join(format!("{day}-{}.tmp", std::process::id()));
    c.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
    fs::rename(tmp, dest)?;
    let mut copies: Vec<_> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            Some((name.strip_suffix(".db")?.parse::<u64>().ok()?, e.path()))
        })
        .collect();
    copies.sort();
    for (_, file) in copies.into_iter().rev().skip(7) {
        fs::remove_file(file)?;
    }
    Ok(())
}

pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS feedback(k TEXT PRIMARY KEY,v REAL,d INTEGER);
         CREATE TABLE IF NOT EXISTS user_words (word TEXT PRIMARY KEY, freq INTEGER);
         CREATE TABLE IF NOT EXISTS ngrams (ctx TEXT, next TEXT, freq INTEGER, PRIMARY KEY (ctx, next));",
    )
}

pub fn clear_learned_memory(db_path: &Path) -> rusqlite::Result<()> {
    if !db_path.exists() {
        return Ok(());
    }
    let mut conn = Connection::open(db_path)?;
    init_schema(&conn)?;
    recover(&mut conn, db_path)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    conn.execute("DELETE FROM user_words", [])?;
    conn.execute("DELETE FROM feedback", [])?;
    conn.execute("DELETE FROM ngrams", [])?;
    let _ = conn.execute("DELETE FROM word_pairs", []);
    let _ = conn.execute("DELETE FROM word_trigrams", []);
    conn.execute_batch("COMMIT; VACUUM;")?;
    Ok(())
}

pub struct SwiftPredictor {
    pub corrections_enabled: bool,
    pub model: adaptive::Model,
    pub db_path: PathBuf,
    storage_dir: PathBuf,
    freq: [HashMap<String, i64>; 2],
    display: [HashMap<String, String>; 2],
    sorted_words: [Vec<String>; 2],
    bucket_cache: HashMap<(usize, char), Arc<Vec<String>>>,
    bucket_dirty: HashSet<(usize, char)>,
    bucket_ts: HashMap<(usize, char), Instant>,
    ngrams: HashMap<String, HashMap<String, i64>>,
    ngram_tot: HashMap<String, i64>,
    pending: HashMap<String, u8>,
    uses: HashMap<String, i64>,
    everyday: [HashSet<String>; 2],
    db_tx: Sender<DbOp>,
    writer: Option<JoinHandle<()>>,
}

impl SwiftPredictor {
    #[cfg(test)]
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
            corrections_enabled: true,
            model: adaptive::Model::default(),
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
            db_tx,
            writer: Some(writer),
        };
        pred.load(ua_dict_path, en_dict_path);
        pred
    }

    fn writer_loop(db_path: PathBuf, rx: mpsc::Receiver<DbOp>) {
        let mut connection: Option<Connection> = None;
        let mut batch = Vec::new();
        let log = db_path.with_extension("write-error.log");
        let mut failures = 0;

        let mut done = false;
        while !done || !batch.is_empty() {
            if batch.is_empty() {
                match rx.recv() {
                    Ok(DbOp::Stop) | Err(_) => break,
                    Ok(op) => batch.push(op),
                }
            }
            let since = Instant::now();
            while batch.len() < 200 && !done && since.elapsed() < Duration::from_millis(250) {
                match rx.recv_timeout(Duration::from_millis(75)) {
                    Ok(DbOp::Stop) | Err(RecvTimeoutError::Disconnected) => {
                        done = true;
                        break;
                    }
                    Err(RecvTimeoutError::Timeout) => break,
                    Ok(op) => batch.push(op),
                }
            }
            let save = |c: &mut Connection| -> rusqlite::Result<()> {
                let tx = c.transaction()?;
                for op in &batch {
                    match op {
                        DbOp::Feedback(k, v, d) => {
                            tx.execute(
                                "INSERT OR REPLACE INTO feedback VALUES (?1,?2,?3)",
                                params![k, v, d],
                            )?;
                        }
                        DbOp::Word(w, f) => {
                            tx.execute(
                                "INSERT OR REPLACE INTO user_words(word,freq) VALUES (?1,?2)",
                                params![w, f],
                            )?;
                        }
                        DbOp::Ngram(k, w, f) => {
                            tx.execute(
                                "INSERT OR REPLACE INTO ngrams(ctx,next,freq) VALUES (?1,?2,?3)",
                                params![k, w, f],
                            )?;
                        }
                        DbOp::Stop => {}
                    }
                }
                tx.commit()
            };
            let result = (|| -> rusqlite::Result<()> {
                if connection.is_none() {
                    let mut c = Connection::open(&db_path)?;
                    c.busy_timeout(Duration::from_millis(900))?;
                    init_schema(&c)?;
                    recover(&mut c, &db_path)?;
                    connection = Some(c);
                }
                save(connection.as_mut().unwrap())
            })();
            if result.is_ok() {
                if failures > 0 || log.exists() {
                    let _ = fs::remove_file(&log);
                }
                batch.clear();
                failures = 0;
            } else {
                connection = None;
                failures += 1;
                let _ = fs::write(&log, "SQLite unavailable. Pending changes will be retried.");
                let fallback = (|| -> rusqlite::Result<()> {
                    let mut c = Connection::open(db_path.with_extension("pending.db"))?;
                    init_schema(&c)?;
                    save(&mut c)
                })();
                if fallback.is_ok() {
                    batch.clear();
                    failures = 0;
                } else if failures < 4 {
                    thread::sleep(Duration::from_millis(250));
                    continue;
                } else {
                    let _ = fs::write(
                        &log,
                        "Both SQLite stores failed. Some changes could not be saved.",
                    );
                    if done {
                        break;
                    }
                    thread::sleep(Duration::from_millis(500));
                    {
                        for _ in 0..4096 {
                            match rx.try_recv() {
                                Ok(DbOp::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                                    done = true;
                                    break;
                                }
                                Ok(op) => batch.push(op),
                                Err(_) => break,
                            }
                        }
                    }
                }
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
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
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
        let custom_dic = self
            .storage_dir
            .join(if self.db_path.ends_with("hvk_work.db") {
                "work.dic"
            } else {
                "custom.dic"
            });
        for li in 0..2 {
            let mut common: Vec<_> = self.freq[li].iter().filter(|(_, f)| **f > 4).collect();
            common.sort_unstable_by(|(a, fa), (b, fb)| fb.cmp(fa).then_with(|| a.cmp(b)));
            if let Some((_, threshold)) = common.get(9999) {
                let cutoff = **threshold;
                self.everyday[li] = common
                    .iter()
                    .take_while(|(_, f)| **f >= cutoff)
                    .map(|(w, _)| (*w).clone())
                    .collect();
            }
        }
        self.read_dic_file(&custom_dic, None, 50);

        if let Ok(mut conn) = Connection::open(&self.db_path) {
            let _ = init_schema(&conn);
            if recover(&mut conn, &self.db_path).is_err() {
                let _ = fs::write(
                    self.db_path.with_extension("write-error.log"),
                    "Recovery pending",
                );
            }
            self.model = adaptive::Model::load(&conn, self.db_tx.clone());
            let path = self.db_path.with_extension("shortcuts.txt");
            if !cfg!(test) && !path.exists() {
                let _ = fs::write(&path, "# код=повна фраза\n");
            }
            if let Ok(text) = fs::read_to_string(path) {
                for line in text.lines().filter(|l| !l.starts_with('#')) {
                    if let Some((key, val)) = line.split_once('=') {
                        if !key.trim().is_empty() && !val.trim().is_empty() && val.len() <= 500 {
                            self.model
                                .shortcuts
                                .insert(clean_token(key), val.trim().to_string());
                        }
                    }
                }
            }
            Self::migrate_old_tables(&conn);
            if backup(&conn, &self.db_path).is_ok() {
                Self::prune_ngrams(&conn);
            }

            if let Ok(mut stmt) = conn.prepare("SELECT word, freq FROM user_words") {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                {
                    for row in rows.flatten() {
                        let w = clean_token(&row.0);
                        if valid_len(&w) {
                            let lang = detect_lang(&w);
                            let count = if row.1 == 300 {
                                1
                            } else {
                                match self.freq[lang.idx()].get(&w) {
                                    Some(base) => row.1.saturating_sub(*base) / LEARN_BOOST,
                                    None => 2 + row.1.saturating_sub(LEARN_NEW_FREQ) / LEARN_BOOST,
                                }
                            };
                            self.uses.insert(w.clone(), count.max(1));
                            self.set_word(lang, &w, row.1, true, false);
                        }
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
        let _=conn.execute_batch("PRAGMA optimize;
            DELETE FROM feedback WHERE v=0.0 AND instr(k,':')=0;
            DELETE FROM feedback WHERE (k LIKE 'ctx:%' OR k LIKE 'miss:%' OR k LIKE 'fix:%') AND d < CAST(strftime('%s','now') AS INTEGER)/86400-365 AND ABS(v)<0.3;");
        if n > MAX_NGRAMS {
            let _ = conn.execute(
                "DELETE FROM ngrams WHERE rowid IN
                (SELECT rowid FROM ngrams ORDER BY freq ASC, rowid ASC LIMIT ?1)",
                params![n - MAX_NGRAMS],
            );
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

    pub fn confirm_spelling(&mut self, word: &str) {
        let w = clean_token(word);
        if valid_len(&w) && !self.is_known(&w) {
            self.pending.insert(w, 1);
        }
    }

    pub fn learn(&mut self, word: &str, history: &[String]) {
        let w = clean_token(word);
        if !valid_len(&w) {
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
        self.model.touch(&w);
        let _ = self.db_tx.send(DbOp::Word(w.clone(), new_f));

        let start = history
            .len()
            .saturating_sub(5)
            .max(history.iter().rposition(|w| w == BOS).unwrap_or(0));
        let hist = &history[start..];
        for n in 1..=5 {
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
        let start = context
            .len()
            .saturating_sub(5)
            .max(context.iter().rposition(|w| w == BOS).unwrap_or(0));
        let ctx = &context[start..];
        let mut dist: HashMap<String, f64> = HashMap::new();
        for &(n, wt) in &[(5usize, 0.4f64), (4, 0.28), (3, 0.22), (2, 0.12), (1, 0.08)] {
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
            let key = format!("@{}", ctx[ctx.len() - n..].join(" "));
            if let Some(personal) = self.ngrams.get(&key) {
                let mut matched = false;
                for (word, &count) in personal {
                    if count >= 2 {
                        *dist.entry(word.clone()).or_default() +=
                            2.0 + (count as f64).ln() * n as f64;
                        matched = true;
                    }
                }
                if matched {
                    break;
                }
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
            if chain.len() >= 3 {
                let mut picked = None;
                for n in (3..=chain.len().min(5)).rev() {
                    let key = format!("@{}", chain[chain.len() - n..].join(" "));
                    if let Some(d) = self.ngrams.get(&key) {
                        if let Some((word, &count)) = d.iter().max_by_key(|kv| kv.1) {
                            if count >= 2 && count as f64 >= 0.7 * self.ngram_tot[&key] as f64 {
                                picked = Some(word.clone());
                                break;
                            }
                        }
                    }
                }
                if let Some(word) = picked {
                    chain.push(word.clone());
                    extra.push(word);
                    continue;
                }
            }
            if chain.len() < 2 {
                break;
            }
            let key = chain[chain.len() - 2..].join(" ");
            let personal = format!("@{key}");
            if let Some(d) = self.ngrams.get(&personal) {
                if let Some((word, &count)) = d.iter().max_by_key(|kv| kv.1) {
                    if count >= 2 && count as f64 >= 0.6 * self.ngram_tot[&personal] as f64 {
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

    pub fn confidence(&self, ctx: &[String]) -> usize {
        let d = self.next_dist(ctx);
        let total: f64 = d.values().sum();
        let best = d.values().copied().fold(0.0, f64::max);
        (100.0 * best / (total + 0.04)) as usize
    }
    pub fn predict_next(&self, context: &[String], limit: usize) -> Vec<String> {
        if context.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut dist = self.next_dist(context);
        dist.remove(BOS);
        let prev = context.last().map(String::as_str).unwrap_or("");
        let hour = quality::hour();
        let mut ranked: Vec<(String, f64)> = dist
            .into_iter()
            .map(|(w, v)| {
                let prior = quality::prior(prev, &w, hour);
                (w, v + prior)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for (w, _) in ranked {
            if self.model.blocked.contains(&w) {
                continue;
            }
            if !seen.insert(w.clone()) {
                continue;
            }
            let mut parts = vec![self.fmt(&w, false)];
            for r in self.extend_phrase(context, &w, 4) {
                if self.model.blocked.contains(&r)
                    || parts.last().is_some_and(|last| clean_token(last) == r)
                {
                    break;
                }
                parts.push(self.fmt(&r, false));
            }
            out.push(parts.join(" "));
            if out.len() >= limit.max(40) {
                break;
            }
        }
        self.model
            .rerank(&mut out, context.last().map(String::as_str).unwrap_or(""));
        out.truncate(limit);
        out
    }

    pub fn learn_edit(&mut self, before: &str, after: &str) {
        if !self.is_known(after) || before.len() > 96 || after.len() > 96 {
            return;
        }
        let a: Vec<_> = before.chars().collect();
        let b: Vec<_> = after.chars().collect();
        if Self::osa(&a, &b, 1) == 1 {
            self.model.correction(before, after);
        }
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
                if dict.contains_key(buf.as_str()) {
                    hits.insert(buf.clone());
                }
            };
            if i < chars.len() {
                check(&[], 1);
            }
            if i + 1 < chars.len() {
                check(&[chars[i + 1], chars[i]], 2);
            }
            for c in alphabet.chars() {
                check(&[c], 0);
                if i < chars.len() && chars[i] != c {
                    check(&[c], 1);
                }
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

    fn bucket(&mut self, lang: Lang, ch: char) -> Arc<Vec<String>> {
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
            self.bucket_cache.insert(key, Arc::new(bucket));
            self.bucket_dirty.remove(&key);
            self.bucket_ts.insert(key, now);
        }
        self.bucket_cache.get(&key).cloned().unwrap_or_default()
    }

    pub fn get_prefix_matches(
        &mut self,
        prefix: &str,
        context_words: &[String],
        limit: usize,
        cap_start: bool,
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

        let mut pool: Vec<String> = if p_chars.len() == 1 {
            let mut v: Vec<String> = self
                .bucket(lang, first_ch)
                .iter()
                .take(250)
                .cloned()
                .collect();
            let seen_pool: HashSet<String> = v.iter().cloned().collect();
            for w in dist.keys() {
                if w != BOS
                    && !seen_pool.contains(w)
                    && w.starts_with(first_ch)
                    && self.freq[li].contains_key(w)
                {
                    v.push(w.clone());
                }
            }
            v
        } else {
            let words = &self.sorted_words[li];
            let lo = words.partition_point(|w| w.as_str() < p.as_str());
            let hi_key = format!("{p}\u{10FFFF}");
            let hi = lo + words[lo..].partition_point(|w| w.as_str() < hi_key.as_str());
            words[lo..hi].to_vec()
        };

        let freq = &self.freq[li];
        let score_of = |w: &str| -> f64 {
            let base = *freq.get(w).unwrap_or(&0) as f64;
            let context = *dist.get(w).unwrap_or(&0.0);
            if p_chars.len() >= 2 {
                let repeats = (self.uses.get(w).copied().unwrap_or(0) - 1).clamp(0, 20);
                base.min(5000.0)
                    + 2800.0 * repeats as f64 * self.model.decay(w)
                    + 4000.0 * context
                    + if context >= 2.0 { 65000.0 } else { 0.0 }
            } else {
                base + 20_000.0 * context
            }
        };
        let core = &self.everyday[li];
        let short = p_chars.len() <= 3
            && !core.is_empty()
            && pool
                .iter()
                .any(|w| core.contains(w) || self.uses.contains_key(w) || dist.contains_key(w));
        let mut ranked: Vec<_> = pool
            .drain(..)
            .filter(|w| {
                !short
                    || core.contains(w)
                    || self.uses.contains_key(w)
                    || dist.contains_key(w)
                    || w == &p
            })
            .map(|w| (score_of(&w), w))
            .collect();
        let compare =
            |a: &(f64, String), b: &(f64, String)| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1));
        let pool_size = limit.max(40);
        if ranked.len() > pool_size {
            ranked.select_nth_unstable_by(pool_size, compare);
            ranked.truncate(pool_size);
        }
        ranked.sort_by(compare);
        if self.corrections_enabled
            && p_chars.len() >= 2
            && p_chars.len() <= 36
            && !freq.contains_key(&p)
        {
            let mut fixes: Vec<_> = self
                .corrections(&p_chars, lang)
                .into_iter()
                .filter(|w| !w.starts_with(&p))
                .map(|w| {
                    (
                        score_of(&w)
                            + 6000.0 * self.model.preference(&p, &w)
                            + if quality::adjacent(&p_chars, &w) {
                                850.0
                            } else {
                                0.0
                            },
                        w,
                    )
                })
                .collect();
            fixes.sort_by(compare);
            for (score, word) in fixes.into_iter().take(3) {
                if p_chars.len() == 2 && !ranked.is_empty() && score < ranked[0].0 + 1500.0 {
                    continue;
                }
                if !ranked.iter().any(|(_, w)| w == &word) {
                    ranked.push((score, word));
                }
            }
            ranked.sort_by(compare);
            ranked.truncate(pool_size);
        }
        let prev = context_words.last().map(String::as_str).unwrap_or("");
        let hour = quality::hour();
        let mut candidates: Vec<_> = ranked
            .into_iter()
            .enumerate()
            .filter(|(_, (_, w))| !self.model.blocked.contains(w))
            .map(|(i, (_, w))| {
                let score = self.model.score(&w, prev, i)
                    + quality::prior(prev, &w, hour)
                    + self.model.preference(&p, &w);
                (score, w)
            })
            .collect();
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        pool.extend(candidates.into_iter().take(limit).map(|(_, w)| w));

        let mut seen: HashSet<String> = pool.iter().cloned().collect();
        let mut results: Vec<String> = pool.into_iter().map(|w| self.fmt(&w, is_cap)).collect();

        if self.corrections_enabled && results.len() < limit && (4..=36).contains(&p_chars.len()) {
            let max_d = if p_chars.len() <= 4 { 1 } else { 2 };
            let lp = p_chars.len();
            let candidates = self.bucket(lang, first_ch);
            let mut fuzzy: Vec<(f32, f64, String)> = Vec::new();
            for w in candidates.iter() {
                if seen.contains(w) {
                    continue;
                }
                let lw = w.chars().count();
                if lw.abs_diff(lp) > max_d && lw <= lp {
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
                    let sc = *self.freq[li].get(w).unwrap_or(&0) as f64
                        + 20_000.0 * *dist.get(w).unwrap_or(&0.0);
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
        if limit >= 2
            && (3..=35).contains(&p_chars.len())
            && !self.is_known(&p)
            && !results.iter().any(|s| clean_token(s) == p)
        {
            results.insert(1.min(results.len()), prefix.to_string());
            results.truncate(limit);
        }
        results.retain(|w| !self.model.blocked.contains(&adaptive::first(w)));
        if self.corrections_enabled && p_chars.len() >= 2 && !self.is_known(&p) {
            if let Some(other) = adaptive::layout(&p) {
                if self.is_known(&other) && !self.model.blocked.contains(&other) {
                    results.insert(0, self.fmt(&other, is_cap));
                }
            }
        }
        if let Some(expansion) = self.model.shortcuts.get(&p) {
            if !self.model.blocked.contains(&adaptive::first(expansion)) {
                results.insert(0, expansion.clone());
            }
        }
        let mut unique = HashSet::new();
        results.retain(|s| unique.insert(clean_token(s)));
        results.truncate(limit);
        results
    }
}

impl Drop for SwiftPredictor {
    fn drop(&mut self) {
        let _ = self.db_tx.send(DbOp::Stop);
        if let Some(h) = self.writer.take() {
            let _ = h.join();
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
            for (prefix, word) in [("пр", "привіт"), ("ма", "магазин"), ("he", "hello")]
            {
                if first {
                    for _ in 0..3 {
                        p.learn(word, &[]);
                    }
                }
                assert_eq!(p.get_prefix_matches(prefix, &[], 1, false), vec![word]);
                assert_eq!(
                    p.get_prefix_matches(prefix, &[], 1, true),
                    vec![cap_first(word)]
                );
            }
            assert!(p
                .get_prefix_matches("pr", &[], 3, false)
                .iter()
                .all(|w| w != "привіт"));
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
            for typo in [
                "пивіт",
                "приивіт",
                "привит",
                "првиіт",
                "оривіт",
                "ривіт",
                "првіт",
                "пирвіт",
                "привіь",
                "ghbdsn",
            ] {
                assert_eq!(
                    p.get_prefix_matches(typo, &[], 1, false),
                    vec!["привіт"],
                    "{typo}"
                );
            }
            p.learn_edit("привт", "привіт");
            assert!(p.model.preference("привт", "привіт") > 0.0);
            for i in 0..12 {
                let word = format!("test{}", (b'a' + i) as char);
                p.set_word(Lang::En, &word, 5000 - i as i64, false, true);
                p.everyday[1].insert(word);
            }
            p.model.vote("testl", "", 10, true);
            assert_eq!(p.get_prefix_matches("test", &[], 3, false)[0], "testl");
            assert_eq!(p.get_prefix_matches("hlelo", &[], 1, false), vec!["hello"]);
            assert_eq!(
                p.predict_next(&["привіт".into(), BOS.into()], 3),
                Vec::<String>::new()
            );
        }
        let backups = dir.join("hvk_context_memory.backups");
        let copy = fs::read_dir(&backups)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let snapshot = Connection::open(&copy).unwrap();
        let count: i64 = snapshot
            .query_row("SELECT count(*) FROM user_words", [], |r| r.get(0))
            .unwrap();
        assert!(count > 0);
        drop(snapshot);
        fs::remove_file(copy).unwrap();
        fs::remove_dir(backups).unwrap();
        for name in ["test.dic", "hvk_context_memory.db"] {
            fs::remove_file(dir.join(name)).unwrap();
        }
        let _ = fs::remove_dir(dir);
    }
}

#[test]
fn pending_replay() {
    let path = std::env::temp_dir().join(format!("hvk-replay-{}.db", std::process::id()));
    let p = Connection::open(path.with_extension("pending.db")).unwrap();
    init_schema(&p).unwrap();
    p.execute("INSERT INTO user_words VALUES('hello',10)", [])
        .unwrap();
    drop(p);
    let mut c = Connection::open_in_memory().unwrap();
    init_schema(&c).unwrap();
    recover(&mut c, &path).unwrap();
    recover(&mut c, &path).unwrap();
    assert_eq!(
        c.query_row("SELECT SUM(freq) FROM user_words", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        10
    );
}
