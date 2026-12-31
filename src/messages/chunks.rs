pub const LIMIT: usize = 500;

pub fn split(text: &str) -> impl Iterator<Item = &str> {
    let mut remaining = Some(text.trim_start_matches('\n'));
    std::iter::from_fn(move || {
        let text = remaining.take()?;
        let Some((boundary, _)) = text.char_indices().nth(LIMIT) else {
            return Some(text);
        };
        let end = if text.as_bytes()[boundary] == b'\n' {
            boundary
        } else {
            text[..boundary].rfind('\n').unwrap_or(boundary)
        };
        let (part, rest) = text.split_at(end);
        let rest = rest.trim_start_matches('\n');
        remaining = (!rest.is_empty()).then_some(rest);
        Some(part)
    })
}

#[cfg(test)]
mod tests;
