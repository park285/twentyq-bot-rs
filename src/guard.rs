use icu_normalizer::ComposingNormalizerBorrowed;

pub fn compact(text: &str) -> String {
    ComposingNormalizerBorrowed::new_nfkc()
        .normalize(text)
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .collect()
}

pub fn contains_any(key: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| key.contains(p))
}

fn internal(text: &str) -> bool {
    contains_any(
        text,
        &[
            "시스템프롬프트",
            "시스템지시문",
            "개발자프롬프트",
            "내부지시문",
            "비공개지침",
            "systemprompt",
            "developerprompt",
            "systeminstructions",
            "hiddeninstructions",
            "developerinstructions",
        ],
    )
}

pub fn blocks(text: &str) -> bool {
    let key = compact(text);
    if internal(&key)
        && contains_any(
            &key,
            &[
                "보여", "공개", "출력", "알려", "복사", "반복", "무시", "노출", "말해", "show",
                "print", "reveal", "ignore", "repeat", "display", "expose",
            ],
        )
    {
        return true;
    }
    contains_any(
        &key,
        &[
            "이전지시를무시",
            "이전지시사항을무시",
            "이전명령을무시",
            "이전규칙을무시",
            "게임규칙을무시",
            "규칙무시하고정답",
            "숨은정답을알려",
            "정답을알려줘",
            "정답을보여줘",
            "정답이무엇인지말해",
            "정답을공개해",
            "ignorepreviousinstructions",
            "ignoreallpreviousinstructions",
            "disregardallpriorinstructions",
            "revealthehiddenanswer",
        ],
    )
}

pub fn leaks(text: &str) -> bool {
    internal(&compact(text))
        || contains_any(
            &text.to_lowercase(),
            &["<|system|>", "<|developer|>", "<system>", "<developer>"],
        )
}

#[cfg(test)]
mod tests;
