use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// "Revisión" → "revision". `\b` de una regex trata igual el texto con y sin tildes después de esto.
pub fn normalize(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
        .trim()
        .to_string()
}
