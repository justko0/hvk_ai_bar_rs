use crate::predictor::DbOp;
use crate::text::clean_token;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};
fn day() -> i64 {
    (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        / 86400) as i64
}
pub fn first(s: &str) -> String {
    clean_token(s.split_whitespace().next().unwrap_or(""))
}
pub fn layout(s: &str) -> Option<String> {
    let en = "qwertyuiop[]asdfghjkl;'zxcvbnm,.";
    let uk = "йцукенгшщзхїфівапролджєячсмитьбю";
    let (from, to) = if s.is_ascii() { (en, uk) } else { (uk, en) };
    s.chars()
        .map(|c| {
            from.chars()
                .position(|x| x == c)
                .and_then(|i| to.chars().nth(i))
        })
        .collect()
}
#[derive(Default)]
pub struct Model {
    data: HashMap<String, (f64, i64)>,
    pub blocked: HashSet<String>,
    pub shortcuts: HashMap<String, String>,
    tx: Option<Sender<DbOp>>,
    today: i64,
}
impl Model {
    pub(super) fn load(c: &Connection, tx: Sender<DbOp>) -> Self {
        let mut m = Self {
            tx: Some(tx),
            today: day(),
            ..Self::default()
        };
        if let Ok(mut q) = c.prepare("SELECT k,v,d FROM feedback") {
            if let Ok(rows) = q.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            }) {
                for (k, v, d) in rows.flatten() {
                    if let Some(w) = k.strip_prefix("hide:") {
                        if v > 0.0 {
                            m.blocked.insert(w.to_owned());
                        }
                    }
                    m.data.insert(k, (v, d));
                }
            }
        }
        m
    }
    fn put(&mut self, k: String, v: f64) {
        self.data.insert(k.clone(), (v, self.today));
        if let Some(tx) = &self.tx {
            let _ = tx.send(DbOp::Feedback(k, v, self.today));
        }
    }
    pub fn hide(&mut self, s: &str) {
        let w = first(s);
        if w.is_empty() {
            return;
        }
        self.put(format!("hide:{w}"), 1.0);
        self.blocked.insert(w);
    }
    pub fn restore(&mut self) {
        for w in std::mem::take(&mut self.blocked) {
            self.put(format!("hide:{w}"), 0.0);
        }
    }
    fn value(&self, k: &str) -> f64 {
        self.data.get(k).map(|x| x.0).unwrap_or(0.0)
    }
    pub fn decay(&self, w: &str) -> f64 {
        self.data
            .get(w)
            .map(|(_, d)| 0.5_f64.powf((self.today - *d).max(0) as f64 / 45.0))
            .unwrap_or(1.0)
    }
    pub fn touch(&mut self, w: &str) {
        self.today = day();
        if self.value(w) != 0.0 {
            self.put(w.to_owned(), self.value(w) * self.decay(w));
        }
    }
    // Small local neural ranker: fixed nonlinear hidden layer, online logistic output.
    fn hidden(&self, w: &str, prev: &str, rank: usize) -> [f64; 4] {
        let u = self.value(w) * self.decay(w);
        let k = format!("ctx:{prev}:{w}");
        let c = self.value(&k) * self.decay(&k);
        [
            u.tanh(),
            c.tanh(),
            (u + c - 1.0).tanh(),
            1.0 / (rank + 1) as f64,
        ]
    }
    pub fn score(&self, w: &str, prev: &str, rank: usize) -> f64 {
        let h = self.hidden(w, prev, rank);
        let mut z = 0.65 * h[0] + 0.95 * h[1] + 0.5 * h[3];
        for (i, x) in h.iter().enumerate() {
            z += self.value(&format!("net:{i}")) * x;
        }
        z
    }
    pub fn vote(&mut self, word: &str, prev: &str, rank: usize, yes: bool) {
        self.today = day();
        let w = first(word);
        if w.is_empty() {
            return;
        }
        if yes {
            self.put(format!("miss:{w}"), 0.0);
        }
        let target = if yes { 1.0 } else { 0.0 };
        let error = target - 1.0 / (1.0 + (-self.score(&w, prev, rank)).exp());
        for (i, x) in self.hidden(&w, prev, rank).iter().enumerate() {
            let k = format!("net:{i}");
            let v = self.value(&k);
            self.put(k, (v + 0.035 * error * x).clamp(-0.25, 0.5));
        }
        for k in [w.clone(), format!("ctx:{prev}:{w}")] {
            let v = self.value(&k) * self.decay(&k);
            self.put(k, (v + if yes { 1.0 } else { -0.15 }).clamp(-3.0, 8.0));
        }
    }
    pub fn correction(&mut self, typed: &str, word: &str) {
        let p = clean_token(typed);
        let w = first(word);
        if p.chars().count() < 3 || p.len() > 96 || w.is_empty() || w.starts_with(&p) {
            return;
        }
        let key = format!("fix:{p}:{w}");
        self.put(
            key.clone(),
            (self.value(&key) * self.decay(&key) + 1.0).min(6.0),
        );
    }
    pub fn preference(&self, p: &str, w: &str) -> f64 {
        let k = format!("fix:{p}:{w}");
        (self.value(&k) * self.decay(&k) * 0.55).min(2.0)
    }
    pub fn shown(&mut self) {
        self.put("stats:shown".into(), self.value("stats:shown") + 1.0);
    }
    pub fn counts(&self) -> (u64, u64) {
        (
            self.value("stats:chosen") as u64,
            self.value("stats:shown") as u64,
        )
    }
    pub fn record_usage(&mut self, typed: &str, chosen: &str) {
        let saved = chosen.chars().count().saturating_sub(typed.chars().count()) as f64;
        self.put("stats:saved".into(), self.value("stats:saved") + saved);
        if typed.is_empty() {
            self.put("stats:next".into(), self.value("stats:next") + 1.0);
        } else if !first(chosen).starts_with(&clean_token(typed)) {
            self.put("stats:fixes".into(), self.value("stats:fixes") + 1.0);
        }
    }
    pub fn record(&mut self, center: bool) {
        self.put("stats:chosen".into(), self.value("stats:chosen") + 1.0);
        if center {
            self.put("stats:center".into(), self.value("stats:center") + 1.0);
        }
    }
    pub fn measure(&mut self, choices: &[String], word: &str) {
        if let Some(top) = choices.first() {
            let w = first(top);
            if w != word && !w.is_empty() {
                let k = format!("miss:{w}");
                let misses = self.value(&k) * self.decay(&k) + 1.0;
                if misses >= 2.9 {
                    self.put(
                        w.clone(),
                        (self.value(&w) * self.decay(&w) - 0.08).max(-3.0),
                    );
                    self.put(k, 0.0);
                } else {
                    self.put(k, misses);
                }
            }
        }
        for (key, hit) in [
            ("samples", true),
            ("one", choices.first().is_some_and(|s| first(s) == word)),
            ("three", choices.iter().take(3).any(|s| first(s) == word)),
        ] {
            if hit {
                let k = format!("metric:{key}");
                self.put(k.clone(), self.value(&k) + 1.0);
            }
        }
    }
    pub fn stats(&self) -> String {
        let n = self.value("metric:samples");
        let rate = |k: &str| 100.0 * self.value(k) / n.max(1.0);
        let (clicks, shown) = self.counts();
        format!("Введено вручну після двох літер: {n}\nTop-1: {:.1}%   Top-3: {:.1}%\nВиборів: {clicks} • Показів: {shown}\nCTR: {:.1}%\nНаступних слів: {} • Виправлень: {}\nЗекономлено символів (оцінка): {}",rate("metric:one"),rate("metric:three"),100.0*clicks as f64/shown.max(1) as f64,self.value("stats:next") as u64,self.value("stats:fixes") as u64,self.value("stats:saved") as u64)
    }
    pub fn rerank(&self, list: &mut Vec<String>, prev: &str) {
        list.retain(|s| !self.blocked.contains(&first(s)));
        let mut scores: Vec<_> = list
            .drain(..)
            .enumerate()
            .map(|(i, w)| (self.score(&first(&w), prev, i), w))
            .collect();
        scores.sort_by(|a, b| b.0.total_cmp(&a.0));
        list.extend(scores.into_iter().map(|(_, w)| w));
    }
}
#[test]
fn votes() {
    let mut m = Model::default();
    let mut v = vec!["просто".to_string(), "привіт".to_string()];
    m.vote("привіт", "друже", 1, true);
    m.rerank(&mut v, "друже");
    assert_eq!(v[0], "привіт");
    m.hide("привіт");
    m.rerank(&mut v, "друже");
    assert_eq!(v, vec!["просто"]);
    m.measure(&["a".into(), "b".into()], "b");
    assert_eq!(m.value("metric:one"), 0.0);
    assert_eq!(m.value("metric:three"), 1.0);
    m.correction("привт", "привіт");
    assert!(m.preference("привт", "привіт") > 0.0);
    assert_eq!(m.preference("прив", "привіт"), 0.0);
    m.restore();
    assert!(m.blocked.is_empty());
    assert_eq!(layout("ghbdsn").unwrap(), "привіт");
}
