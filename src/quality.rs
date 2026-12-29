// Lightweight priors, applied only to candidates already in the dictionary.
#[repr(C)]
#[derive(Default)]
struct Clock {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    ms: u16,
}
#[link(name = "kernel32")]
extern "system" {
    fn GetLocalTime(clock: *mut Clock);
}
pub fn hour() -> u16 {
    let mut c = Clock::default();
    unsafe { GetLocalTime(&mut c) };
    c.hour
}

pub fn prior(prev: &str, w: &str, h: u16) -> f64 {
    let greeting = match (prev, w, h) {
        ("доброго", "ранку", 5..=11)
        | ("добрий", "день", 12..=17)
        | ("добрий", "вечір", 18..=23)
        | ("доброї", "ночі", 0..=4)
        | ("good", "morning", 5..=11)
        | ("good", "afternoon", 12..=17)
        | ("good", "evening", 18..=23) => 0.28,
        _ => 0.0,
    };
    let endings: &[&str] = match prev {
        "мій" | "наш" | "цей" | "твій" => &["ий", "ій"],
        "моя" | "наша" | "ця" | "твоя" => &["а", "я"],
        "моє" | "наше" | "це" | "твоє" => &["е", "є"],
        "мої" | "наші" | "ці" | "твої" => &["і", "ї"],
        "для" | "без" | "від" | "біля" => &["ого", "ої", "их", "ів", "ей"],
        "перед" | "між" => &["им", "ою", "ами", "ями"],
        _ => &[],
    };
    greeting
        + if endings.iter().any(|e| w.ends_with(*e)) {
            0.08
        } else {
            0.0
        }
}
fn pos(c: char) -> Option<(i32, i32)> {
    for (row, keys) in [
        "qwertyuiop[]",
        "asdfghjkl;'",
        "zxcvbnm,.",
        "йцукенгшщзхї",
        "фівапролджє",
        "ячсмитьбю",
    ]
    .iter()
    .enumerate()
    {
        if let Some(col) = keys.chars().position(|x| x == c) {
            return Some((row as i32, 2 * col as i32 + (row % 3) as i32));
        }
    }
    None
}
pub fn adjacent(a: &[char], b: &str) -> bool {
    if a.len() != b.chars().count() {
        return false;
    }
    let mut diff = a.iter().copied().zip(b.chars()).filter(|(x, y)| x != y);
    if let Some((x, y)) = diff.next() {
        if diff.next().is_none() {
            if let (Some((r, c)), Some((s, d))) = (pos(x), pos(y)) {
                return r / 3 == s / 3 && (r - s).abs() <= 1 && (c - d).abs() <= 2;
            }
        }
    }
    false
}
#[test]
fn local_priors() {
    assert!(adjacent(&"привіт".chars().collect::<Vec<_>>(), "привіь"));
    assert!(!adjacent(&['a', 'b'], "ap"));
    assert!(prior("добрий", "вечір", 19) > prior("добрий", "вечір", 9));
    assert!(prior("для", "нового", 10) > prior("для", "новий", 10));
}
