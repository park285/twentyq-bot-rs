pub const LIMIT: usize = 500;

pub fn split(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut chunk = String::new();
    let mut len = 0;
    for mut line in text.split('\n') {
        loop {
            let end = line
                .char_indices()
                .nth(LIMIT)
                .map_or(line.len(), |(n, _)| n);
            let (part, rest) = line.split_at(end);
            let size = part.chars().count();
            if len + usize::from(len > 0) + size > LIMIT {
                parts.push(std::mem::take(&mut chunk));
                len = 0;
            }
            if len > 0 {
                chunk.push('\n');
                len += 1;
            }
            chunk.push_str(part);
            len += size;
            if rest.is_empty() {
                break;
            }
            line = rest;
        }
    }
    if !chunk.is_empty() || parts.is_empty() {
        parts.push(chunk);
    }
    parts
}
