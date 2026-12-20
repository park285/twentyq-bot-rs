use crate::scope::digest;

pub(super) fn escaped_hash(serialized: &str) -> String {
    let canonical = serialized
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    digest(canonical.as_bytes())
}

pub(super) fn matches_hash(serialized: &str, expected: &str) -> bool {
    verified_hash(serialized, expected).is_some()
}

pub(super) fn verified_hash(serialized: &str, expected: &str) -> Option<String> {
    let canonical = digest(serialized.as_bytes());
    (canonical == expected
        || (serialized.contains(['&', '<', '>', '\u{2028}', '\u{2029}'])
            && escaped_hash(serialized) == expected))
        .then_some(canonical)
}
