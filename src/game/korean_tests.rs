use super::tests::exact_guess;
use super::*;
use crate::command::Question;

#[test]
fn informal_endings_keep_the_final_vowel_of_names_and_aliases() {
    for (input, name) in [
        ("정답 고양이야?", "고양이"),
        ("정답 사과야", "사과"),
        ("정답 수박이야?", "수박"),
    ] {
        let Question::Guess(guess) = Question::parse(input) else {
            panic!()
        };
        assert!(exact_guess(guess, name), "{guess} / {name}");
    }
}

#[test]
fn formal_endings_are_removed_at_most_once() {
    let Some(crate::command::Command::Ask(Question::Guess(raw))) =
        crate::command::Command::raw("/스자", "/스자 정답 마야인가요?")
    else {
        panic!()
    };
    assert!(!exact_guess(raw, "마"));
    assert!(exact_guess(raw, "마야"));
    assert!(!exact_guess("수박야", "수박"));
    assert!(!exact_guess("고양", "고양이"));
    assert!(!exact_guess("종 이야?", "종이"));
    assert!(exact_guess("종 이야?", "종"));
    assert!(exact_guess("종이 야?", "종이"));
}

#[test]
fn registered_punctuation_belongs_to_the_name() {
    assert!(exact_guess("Meow！", "Meow!"));
    assert!(exact_guess("Meow!인가요?", "Meow!"));
    assert!(!exact_guess("Meow", "Meow!"));
}

#[test]
fn bare_nouns_ending_in_geo_ji_are_not_shortened() {
    assert_eq!(equality_key("먹는 거지?"), equality_key("먹는거지?"));
    assert_ne!(equality_key("설거지"), equality_key("설"));
    assert_ne!(equality_key("설거지?"), equality_key("설?"));
}
