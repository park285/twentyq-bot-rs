use super::*;
use std::assert_matches;

fn parse(message: &str) -> Command<'_> {
    Command::parse("/스자", message).expect("matching prefix")
}

#[test]
fn prefix_is_literal_and_foreign_messages_are_ignored() {
    for message in ["", "  ", "/wrong 시작", "일반 채팅 /스자"] {
        assert_eq!(Command::parse("/스자", message), None);
    }
    assert_eq!(Command::parse("", "아무거나"), None);
    assert_eq!(
        Command::parse(" !.* ", " !.* 시작 "),
        Some(Command::Start(vec![]))
    );
    assert_eq!(parse(" /스자 "), Command::Help);
    assert_eq!(parse("/스자아무거나"), Command::Unknown);
    assert_eq!(
        parse("/스자 현재 상태"),
        Command::Ask(Question::Property("현재 상태"))
    );
}

#[test]
fn parses_compact_aliases_without_making_ordinary_english_case_insensitive() {
    for alias in ["현황", "상황", "현재", "상태", "status"] {
        assert_eq!(parse(&format!("/스자{alias}")), Command::Status);
    }
    for alias in ["하남자", "포기", "surrender"] {
        assert_eq!(parse(&format!("/스자 {alias}")), Command::Surrender);
    }
}

#[test]
fn single_word_actions_are_case_sensitive() {
    assert_eq!(parse("/스자 동의"), Command::Agree);
    assert_eq!(parse("/스자 거부"), Command::Reject);
    assert_eq!(parse("/스자 모델"), Command::Model);
    assert_eq!(
        parse("/스자 STATUS"),
        Command::Ask(Question::Property("STATUS"))
    );
}

#[test]
fn recognizes_only_supported_admin_actions() {
    for (command, action) in [
        ("/스자 관리자 강제종료", Admin::ForceEnd),
        ("/스자 ADMIN FORCE-END", Admin::ForceEnd),
        ("/스자 admin clear-ALL", Admin::ClearAll),
        ("/스자 관리자 전체삭제", Admin::ClearAll),
    ] {
        assert_eq!(parse(command), Command::Admin(action));
    }
    for body in ["ADMIN 전체삭제", "관리자 force-end", "admin clear-all now"] {
        assert_eq!(
            parse(&format!("/스자 {body}")),
            Command::Ask(Question::Property(body))
        );
    }
}

#[test]
fn hints_preserve_command_grammar() {
    for msg in [
        "/스자 힌트",
        "/스자 ㅎㅌ",
        "/스자 hint 0",
        "/스자 힌트 99999999999999999999",
    ] {
        assert_eq!(parse(msg), Command::Hint(NonZeroU64::MIN));
    }
    assert_eq!(
        parse("/스자힌트 3"),
        Command::Hint(NonZeroU64::new(3).unwrap())
    );
    assert_eq!(
        parse("/스자 힌트 ３"),
        Command::Ask(Question::Property("힌트 ３"))
    );
}

#[test]
fn categories_prefer_recognized_labels() {
    let Command::Start(words) = parse("/스자 시작 동물 속담") else {
        panic!()
    };
    assert_eq!(words, ["동물", "속담"]);
    assert_eq!(
        TopicRequest::select(&words),
        TopicRequest::Specific(Category::IdiomProverb)
    );
    assert_eq!(
        TopicRequest::select(&["MOVIE"]),
        TopicRequest::Specific(Category::Movie)
    );
    assert!(!TopicRequest::select(&[]).allows(Category::Movie));
    assert_eq!(TopicRequest::select(&["없는분류"]), TopicRequest::Unknown);
}

#[test]
fn chain_limits_and_explicit_questions_preserve_the_input_boundary() {
    assert_matches!(parse("/스자 if 하나,둘,셋,넷,다섯"), Command::Chain { rest, .. } if rest.len() == 4);
    assert_eq!(
        parse("/스자 if 하나,둘,셋,넷,다섯,여섯"),
        Command::TooManyQuestions
    );
    assert_eq!(
        parse("/스자 질문 하나, 둘"),
        Command::Ask(Question::Property("하나, 둘"))
    );
    assert_matches!(
        parse("/스자 정답 글자 수가 셋인가요?"),
        Command::Ask(Question::Property(_))
    );
}

#[test]
fn bare_keywords_and_question_markless_meta_questions_stay_safe() {
    assert_matches!(
        parse("/스자 정답 글자 수가 3개인가요"),
        Command::Ask(Question::Property(_))
    );
    assert_eq!(
        parse("/스자 정답 고양이인가요?"),
        Command::Ask(Question::Guess("고양이"))
    );
    assert_eq!(
        parse("/스자 정답 고양이인가요？"),
        Command::Ask(Question::Guess("고양이"))
    );
    assert_eq!(
        parse("/스자 정답 사과예요"),
        Command::Ask(Question::Guess("사과"))
    );
    assert_eq!(parse("/스자 정답"), Command::Unknown);
    assert_eq!(parse("/스자 질문"), Command::Unknown);
    assert!(Command::TooManyQuestions.requires_session());
}

#[test]
fn conditional_only_applies_to_a_real_chain() {
    assert_eq!(
        parse("/스자 IF 동물인가요, , 척추동물인가요, 정답 고양이"),
        Command::Chain {
            condition: Condition::IfYes,
            first: Question::Property("동물인가요"),
            rest: vec!["척추동물인가요", "정답 고양이"],
        }
    );
    assert_eq!(
        parse("/스자 if 동물인가요"),
        Command::Ask(Question::Property("if 동물인가요"))
    );
    assert_eq!(
        parse("/스자 정답 고양이, 식물인가요"),
        Command::Ask(Question::Guess("고양이, 식물"))
    );
    assert_eq!(
        parse("/스자 질문 사람 인가요"),
        Command::Ask(Question::Property("사람 인가요"))
    );
    assert_eq!(
        parse("/스자? 정답 고양이인가요"),
        Command::Ask(Question::Guess("고양이"))
    );
}

#[test]
fn only_room_periods_override_nickname_lookup() {
    for (suffix, period) in [
        ("", Period::All),
        (" 일간", Period::Daily),
        (" 주간", Period::Weekly),
        (" 월간", Period::Monthly),
    ] {
        assert_eq!(
            parse(&format!("/스자 전적 룸{suffix}")),
            Command::RoomStats(period)
        );
    }
    assert_eq!(
        parse("/스자 전적 룸 친구"),
        Command::UserStats(Some("룸 친구"))
    );
    assert_eq!(parse("/스자 전적"), Command::UserStats(None));
}

#[test]
fn participation_and_active_session_requirements_are_independent() {
    assert_eq!(
        parse("/스자 전적 홍길동").participation(),
        Participation::UpdateNickname
    );
    assert_eq!(
        parse("/스자 관리자 전체삭제").participation(),
        Participation::None
    );
    assert_eq!(
        parse("/스자 동의").participation(),
        Participation::UpdateNickname
    );
    assert!(parse("/스자 현황").requires_session());
    assert!(!parse("/스자 시작").requires_session());
}

#[test]
fn direct_and_chained_guess_lengths_count_only_the_question_body() {
    for length in [247, 248, 249, 250, 251] {
        let body = "글".repeat(length);
        let direct = format!("/스자 정답 {body}");
        let chain = format!("/스자 if 질문인가요, 정답 {body}");
        let Command::Ask(single) = parse(&direct) else {
            panic!()
        };
        let Command::Chain { rest, .. } = parse(&chain) else {
            panic!()
        };
        let next = Question::parse(rest[0]);
        assert_eq!(single, next);
        assert_eq!(single.checked_body(|_| false, None).is_none(), length > 250);
        assert_eq!(next.checked_body(|_| false, None).is_none(), length > 250);
    }
}

#[test]
fn body_length_excludes_one_ending_for_formal_and_informal_guesses() {
    for (noun, ending) in [("나", "야"), ("글", "이야"), ("글", "인가요")] {
        for length in [250, 251] {
            let guess = format!("정답 {}{ending}?", noun.repeat(length));
            assert_eq!(
                Question::raw(&guess)
                    .checked_body(|_| false, None)
                    .is_none(),
                length > 250
            );
        }
    }
    let nested = format!("정답 {}이야인가요?", "글".repeat(250));
    assert!(
        Question::raw(&nested)
            .checked_body(|_| false, None)
            .is_none()
    );
}

#[test]
fn only_an_explicit_if_splits_questions() {
    for text in [
        "하나, 둘",
        "가,나,다,라,마,바",
        "동물인가요, 정답 고양이",
        "iffy a,b",
    ] {
        assert_eq!(
            parse(&format!("/스자 {text}")),
            Command::Ask(Question::Property(text))
        );
    }
    assert_eq!(
        parse("/스자 정답 하나, 둘"),
        Command::Ask(Question::Guess("하나, 둘"))
    );
    assert_matches!(
        parse("/스자 If 하나, 둘"),
        Command::Chain {
            condition: Condition::IfYes,
            ..
        }
    );
}
