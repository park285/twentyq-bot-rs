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
mod tests {
    use super::{LIMIT, split};

    #[test]
    fn empty_lines_at_a_boundary_belong_only_to_the_chunk_that_can_fit_them() {
        assert!(split("\n\n").eq([""]));
        let full = "가".repeat(LIMIT);
        assert!(split(&format!("{full}\n\n")).eq([full]));
        let short = "가".repeat(LIMIT - 1);
        let text = format!("\n{short}\n\n\n끝");
        assert!(split(&text).eq([format!("{short}\n"), "끝".to_owned()]));
        assert_eq!(split(&text).nth(1), Some("끝"));
        assert_eq!(split(&text).nth(2), None);
    }

    #[test]
    fn long_lines_resume_on_scalar_boundaries_and_keep_fitting_newlines() {
        let full = "😺".repeat(LIMIT);
        let text = format!("처음\n{full}{full}끝\n다음");
        assert_eq!(
            split(&text).collect::<Vec<_>>(),
            ["처음", &full, &full, "끝\n다음"]
        );
        assert_eq!(split(&format!("{full}\n끝")).count(), 2);
    }
}
