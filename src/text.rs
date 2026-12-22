pub const BOS: &str = "<s>";

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Lang {
    Uk,
    En,
}

impl Lang {
    pub fn idx(self) -> usize {
        match self {
            Lang::Uk => 0,
            Lang::En => 1,
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Lang::Uk => "UA",
            Lang::En => "EN",
        }
    }
}

pub fn norm_apos(c: char) -> char {
    match c {
        '’' | 'ʼ' | '`' => '\'',
        _ => c,
    }
}

pub fn is_uk_lower(c: char) -> bool {
    matches!(c, 'а'..='я' | 'і' | 'ї' | 'є' | 'ґ')
}

pub fn is_uk_any(c: char) -> bool {
    matches!(c, 'а'..='я' | 'А'..='Я' | 'і' | 'І' | 'ї' | 'Ї' | 'є' | 'Є' | 'ґ' | 'Ґ')
}

pub fn is_en_lower(c: char) -> bool {
    c.is_ascii_lowercase()
}

pub fn is_word_char(c: char) -> bool {
    is_uk_any(c) || c.is_ascii_alphabetic() || matches!(c, '\'' | '’' | 'ʼ' | '-')
}

pub fn has_bad_chars(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c, 'ы' | 'э' | 'ъ' | 'ё' | 'Ы' | 'Э' | 'Ъ' | 'Ё') || c.is_ascii_digit()
    })
}

pub fn is_short_word(w: &str) -> bool {
    matches!(w, "я" | "в" | "у" | "з" | "і" | "й" | "а" | "о" | "a" | "i")
}

pub fn valid_len(w: &str) -> bool {
    let n = w.chars().count();
    (2..=35).contains(&n) || is_short_word(w)
}

pub fn clean_token(word: &str) -> String {
    if word == BOS {
        return BOS.to_string();
    }
    let mut out = String::with_capacity(word.len());
    for raw in word.chars() {
        let c = norm_apos(raw);
        for lc in c.to_lowercase() {
            if is_uk_lower(lc) || is_en_lower(lc) || lc == '\'' || lc == '-' {
                out.push(lc);
            }
        }
    }
    out.trim_matches(|c| c == '\'' || c == '-').to_string()
}

pub fn clean_ai_token(word: &str) -> String {
    let mut out = String::with_capacity(word.len());
    for raw in word.trim().chars() {
        let c = norm_apos(raw);
        if c.is_alphabetic() || c == '\'' || c == '-' {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

pub fn detect_lang(word: &str) -> Lang {
    if word.chars().any(is_uk_any) {
        Lang::Uk
    } else {
        Lang::En
    }
}

pub fn is_uk_word(w: &str) -> bool {
    let mut chars = w.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !is_uk_lower(first) {
        return false;
    }
    let mut n = 1usize;
    for c in chars {
        if !(is_uk_lower(c) || c == '\'' || c == '-') {
            return false;
        }
        n += 1;
        if n > 35 {
            return false;
        }
    }
    true
}

pub fn is_en_word(w: &str) -> bool {
    let mut chars = w.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !is_en_lower(first) {
        return false;
    }
    let mut n = 1usize;
    for c in chars {
        if !(is_en_lower(c) || c == '\'' || c == '-') {
            return false;
        }
        n += 1;
        if n > 35 {
            return false;
        }
    }
    true
}

pub fn is_dic_word(w: &str) -> bool {
    let mut chars = w.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(is_uk_lower(first) || is_en_lower(first)) {
        return false;
    }
    chars.all(|c| is_uk_lower(c) || is_en_lower(c) || c == '\'' || c == '-')
}

pub fn cap_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => {
            let mut out: String = c.to_uppercase().collect();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

pub fn is_sent_end(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

pub fn is_mid_punct(c: char) -> bool {
    matches!(c, ',' | ';' | ':')
}

pub fn flip_layout(s: &str) -> String {
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,./`";
    const UK: &str = "йцукенгшщзхїфівапролджєячсмитьбю.'";
    let en_chars: Vec<char> = EN.chars().collect();
    let uk_chars: Vec<char> = UK.chars().collect();
    let mut out = String::with_capacity(s.len());
    for raw in s.chars() {
        let c = raw.to_lowercase().next().unwrap_or(raw);
        if let Some(i) = en_chars.iter().position(|&x| x == c) {
            out.push(uk_chars[i]);
        } else if let Some(i) = uk_chars.iter().position(|&x| x == c) {
            out.push(en_chars[i]);
        } else {
            out.push(raw);
        }
    }
    out
}
