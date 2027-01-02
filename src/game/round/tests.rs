use super::*;

fn exchanges(answers: &[Scale]) -> Vec<Exchange<'static>> {
    answers
        .iter()
        .copied()
        .map(|answer| Exchange {
            question: "질문인가요?",
            answer,
        })
        .collect::<Vec<_>>()
}

#[test]
fn hint_stage_respects_question_count_boundaries() {
    let five_low = [Scale::No, Scale::No, Scale::Yes, Scale::No, Scale::No];
    let six_low = [
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let six_mid = [
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::UsuallyYes,
        Scale::No,
    ];
    let six_score_five = [
        Scale::Yes,
        Scale::Yes,
        Scale::UsuallyYes,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let seven_score_five = [
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::UsuallyYes,
    ];
    let mut twenty_one_active = vec![Scale::No; 21];
    twenty_one_active[16] = Scale::Yes;
    twenty_one_active[20] = Scale::Yes;
    let mut twenty_two_active = twenty_one_active.clone();
    twenty_two_active.push(Scale::No);

    for (answers, expected) in [
        (&[][..], HintStage::Unnarrowed),
        (&[Scale::No; 3][..], HintStage::Unnarrowed),
        (&[Scale::No; 4][..], HintStage::Stalled),
        (&five_low[..], HintStage::Unnarrowed),
        (&six_low[..], HintStage::Stalled),
        (&six_mid[..], HintStage::Unnarrowed),
        (&six_score_five[..], HintStage::Unnarrowed),
        (&seven_score_five[..], HintStage::Narrowed),
        (&[Scale::No; 21][..], HintStage::Stalled),
        (&[Scale::No; 22][..], HintStage::Narrowed),
        (twenty_one_active.as_slice(), HintStage::Unnarrowed),
        (twenty_two_active.as_slice(), HintStage::Narrowed),
        (&[Scale::No; MAX_QUESTIONS - 1][..], HintStage::Narrowed),
        (&[Scale::No; MAX_QUESTIONS][..], HintStage::Exhausted),
    ] {
        assert_eq!(
            hint_stage(&exchanges(answers), &[]),
            expected,
            "len={} answers={answers:?}",
            answers.len()
        );
    }
}

#[test]
fn hint_stage_respects_positive_score_boundaries() {
    let four_score_seven = [Scale::Yes, Scale::Yes, Scale::Yes, Scale::UsuallyYes];
    let four_score_eight = [Scale::Yes, Scale::Yes, Scale::Yes, Scale::Yes];
    let six_score_seven = [
        Scale::Yes,
        Scale::Yes,
        Scale::Yes,
        Scale::UsuallyYes,
        Scale::No,
        Scale::No,
    ];
    let six_score_eight = [
        Scale::Yes,
        Scale::Yes,
        Scale::Yes,
        Scale::Yes,
        Scale::No,
        Scale::No,
    ];
    let seven_score_four_active = [
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::Yes,
    ];
    let seven_score_four_trailing_neg = [
        Scale::Yes,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let seven_score_five = [
        Scale::Yes,
        Scale::Yes,
        Scale::UsuallyYes,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
    ];
    let eight_score_four_active = [
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::No,
        Scale::Yes,
        Scale::No,
        Scale::No,
        Scale::Yes,
    ];

    for (answers, expected) in [
        (&four_score_seven[..], HintStage::Unnarrowed),
        (&four_score_eight[..], HintStage::Narrowed),
        (&six_score_seven[..], HintStage::Unnarrowed),
        (&six_score_eight[..], HintStage::Narrowed),
        (&seven_score_four_active[..], HintStage::Unnarrowed),
        (&seven_score_four_trailing_neg[..], HintStage::Stalled),
        (&seven_score_five[..], HintStage::Narrowed),
        (&eight_score_four_active[..], HintStage::Unnarrowed),
    ] {
        assert_eq!(
            hint_stage(&exchanges(answers), &[]),
            expected,
            "answers={answers:?}"
        );
    }
}

#[test]
fn hint_stage_resolves_overlapping_exhausted_narrowed_and_stalled_conditions() {
    let trailing_four = [
        Scale::Yes,
        Scale::No,
        Scale::UsuallyNo,
        Scale::No,
        Scale::No,
    ];
    let score_eight_then_four_negatives = [
        Scale::Yes,
        Scale::Yes,
        Scale::Yes,
        Scale::Yes,
        Scale::No,
        Scale::UsuallyNo,
        Scale::No,
        Scale::No,
    ];
    let seven_score_five_trailing_negatives = [
        Scale::Yes,
        Scale::Yes,
        Scale::UsuallyYes,
        Scale::No,
        Scale::No,
        Scale::UsuallyNo,
        Scale::No,
    ];
    let wrong = ["강아지".to_owned()];

    assert_eq!(
        hint_stage(&exchanges(&trailing_four), &[]),
        HintStage::Stalled
    );
    assert_eq!(
        hint_stage(&exchanges(&trailing_four), &wrong),
        HintStage::Narrowed
    );
    assert_eq!(
        hint_stage(&exchanges(&[Scale::No; 6]), &wrong),
        HintStage::Narrowed
    );
    assert_eq!(
        hint_stage(&exchanges(&score_eight_then_four_negatives), &[]),
        HintStage::Narrowed
    );
    assert_eq!(
        hint_stage(&exchanges(&seven_score_five_trailing_negatives), &[]),
        HintStage::Narrowed
    );
    assert_eq!(
        hint_stage(&exchanges(&[Scale::No; 22]), &[]),
        HintStage::Narrowed
    );
    assert_eq!(
        hint_stage(&exchanges(&[Scale::No; MAX_QUESTIONS]), &wrong),
        HintStage::Exhausted
    );
    assert_eq!(
        hint_stage(&exchanges(&[Scale::Yes; MAX_QUESTIONS]), &wrong),
        HintStage::Exhausted
    );
}
