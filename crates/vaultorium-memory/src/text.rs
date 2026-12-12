use unicode_normalization::UnicodeNormalization;

/// Case-folded, NFKC-normalized, whitespace-collapsed key.
pub fn normalize(value: &str) -> String {
    value
        .nfkc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Display form: NFKC, whitespace collapsed, original case kept.
pub fn display(value: &str) -> String {
    value
        .nfkc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn hash_str(value: &str) -> String {
    hash_bytes(value.as_bytes())
}

pub fn hash_parts(parts: &[&str]) -> String {
    hash_str(&parts.join("\u{1f}"))
}

pub fn stable_id(prefix: &str, parts: &[&str]) -> String {
    format!("{prefix}{}", hash_parts(parts))
}

/// Documented context estimator: one token per four Unicode scalar values.
pub fn token_estimate(value: &str) -> usize {
    value.chars().count().div_ceil(4).max(1)
}

pub fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}
