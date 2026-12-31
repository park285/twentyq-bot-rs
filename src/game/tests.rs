use super::*;

#[test]
fn normalization_uses_compatibility_forms_and_one_ending() {
    for text in [" 사과인가요? ", "사 과", "사과거죠?", "사과예요？"] {
        assert_eq!(equality_key(text), "사과");
    }
    assert_eq!(equality_key("ＳＡＧＷＡ"), "sagwa");
    for (left, right) in [("선택지", "선택"), ("C++", "C#"), ("1.5", "15")] {
        assert_ne!(equality_key(left), equality_key(right));
    }
    assert_eq!(equality_key("고양이야인가요"), "고양이야");
    assert_ne!(
        equality_key("먹을 수 있나요?"),
        equality_key("먹을 수 없나요?")
    );
}

#[test]
fn repeated_question_marks_collapse_to_the_same_key() {
    assert_eq!(equality_key("동물인가요??"), equality_key("동물인가요?"));
}

#[test]
fn literal_targets_are_never_shortened_for_a_free_win() {
    assert!(!exact_guess("선택", "선택지"));
    assert!(!exact_guess("선택지", "선택"));
    assert!(exact_guess("선택지인가요?", "선택지"));
    assert!(exact_guess("Ａ Ｂ", "ab"));
    assert!(!exact_guess("C", "C++"));
}

pub(super) fn exact_guess(guess: &str, target: &str) -> bool {
    LiteralGuess::new(guess).matching_body(target).is_some()
}
