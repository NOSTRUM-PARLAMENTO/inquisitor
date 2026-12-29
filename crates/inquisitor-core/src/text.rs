use unicode_normalization::char::{decompose_canonical, is_combining_mark};

const LATIN1_NFD_LOWER: [char; 64] = [
    'a', 'a', 'a', 'a', 'a', 'a', 'æ', 'c', 'e', 'e', 'e', 'e', 'i', 'i', 'i', 'i',
    'ð', 'n', 'o', 'o', 'o', 'o', 'o', '×', 'ø', 'u', 'u', 'u', 'u', 'y', 'þ', 'ß',
    'a', 'a', 'a', 'a', 'a', 'a', 'æ', 'c', 'e', 'e', 'e', 'e', 'i', 'i', 'i', 'i',
    'ð', 'n', 'o', 'o', 'o', 'o', 'o', '÷', 'ø', 'u', 'u', 'u', 'u', 'y', 'þ', 'y',
];

/// "Revisión" → "revision". `\b` de una regex trata igual el texto con y sin tildes después de esto.
pub fn normalize(text: &str) -> String {
    if text.is_ascii() {
        return text.trim().to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c.to_ascii_lowercase());
        } else if ('\u{00C0}'..='\u{00FF}').contains(&c) {
            out.push(LATIN1_NFD_LOWER[(c as usize) - 0xC0]);
        } else if !is_combining_mark(c) {
            decompose_canonical(c, |dc| {
                if !is_combining_mark(dc) {
                    if dc.is_ascii() {
                        out.push(dc.to_ascii_lowercase());
                    } else {
                        for lc in dc.to_lowercase() {
                            out.push(lc);
                        }
                    }
                }
            });
        }
    }
    let trimmed_end = out.trim_end().len();
    out.truncate(trimmed_end);
    let leading = out.len() - out.trim_start().len();
    if leading > 0 {
        out.drain(..leading);
    }
    out
}
