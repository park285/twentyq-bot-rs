use super::hint::{HintComposition, HintMetrics, select, single};
use super::{Bot, Budget, Error, Progress};
use crate::game::Scale;
use crate::game::round::{HintMeta, HintStage};

fn pairs(items: &[(&str, Scale)]) -> Vec<(String, Scale)> {
    items
        .iter()
        .map(|(question, scale)| ((*question).to_owned(), *scale))
        .collect()
}

fn check_unnarrowed(
    input: &[(&str, Scale)],
    expected_text: &str,
    expected_scales: &[Scale],
    expected_comp: HintComposition,
) {
    let rendered = select(&pairs(input), HintStage::Unnarrowed);
    assert_eq!(rendered.text, expected_text);
    assert_eq!(
        rendered.meta,
        HintMeta {
            stage: HintStage::Unnarrowed,
            scales: expected_scales.to_vec(),
        }
    );
    assert_eq!(rendered.composition, expected_comp);
    assert!(rendered.meta.valid());
}

#[test]
fn unnarrowed_selection_ranks_positive_combinations_without_pinning_first_candidate() {
    for (input, text, scales, comp) in [
        (
            &[
                ("q1", Scale::UsuallyYes),
                ("q2", Scale::No),
                ("q3", Scale::Yes),
            ][..],
            "q3 → 예 · q2 → 아니오",
            &[Scale::Yes, Scale::No][..],
            HintComposition::PositiveNegative,
        ),
        (
            &[
                ("q1", Scale::UsuallyNo),
                ("q2", Scale::No),
                ("q3", Scale::Yes),
            ],
            "q3 → 예 · q2 → 아니오",
            &[Scale::Yes, Scale::No],
            HintComposition::PositiveNegative,
        ),
        (
            &[
                ("q1", Scale::UsuallyNo),
                ("q2", Scale::Yes),
                ("q3", Scale::Yes),
            ],
            "q2 → 예 · q3 → 예",
            &[Scale::Yes, Scale::Yes],
            HintComposition::PositiveOnly,
        ),
        (
            &[
                ("q1", Scale::UsuallyYes),
                ("q2", Scale::UsuallyNo),
                ("q3", Scale::Yes),
            ],
            "q3 → 예 · q2 → 아마도 아니오",
            &[Scale::Yes, Scale::UsuallyNo],
            HintComposition::PositiveNegative,
        ),
        (
            &[
                ("q1", Scale::UsuallyYes),
                ("q2", Scale::UsuallyYes),
                ("q3", Scale::No),
            ],
            "q1 → 아마도 예 · q3 → 아니오",
            &[Scale::UsuallyYes, Scale::No],
            HintComposition::PositiveNegative,
        ),
        (
            &[
                ("q1", Scale::UsuallyYes),
                ("q2", Scale::Yes),
                ("q3", Scale::UsuallyYes),
            ],
            "q2 → 예 · q1 → 아마도 예",
            &[Scale::Yes, Scale::UsuallyYes],
            HintComposition::PositiveOnly,
        ),
        (
            &[
                ("q1", Scale::UsuallyNo),
                ("q2", Scale::UsuallyYes),
                ("q3", Scale::UsuallyYes),
            ],
            "q2 → 아마도 예 · q1 → 아마도 아니오",
            &[Scale::UsuallyYes, Scale::UsuallyNo],
            HintComposition::PositiveNegative,
        ),
        (
            &[("q1", Scale::UsuallyYes), ("q2", Scale::UsuallyYes)],
            "q1 → 아마도 예 · q2 → 아마도 예",
            &[Scale::UsuallyYes, Scale::UsuallyYes],
            HintComposition::PositiveOnly,
        ),
    ] {
        check_unnarrowed(input, text, scales, comp);
    }
}

#[test]
fn unnarrowed_selection_prefers_definite_negatives_when_no_positive_exists() {
    for (input, text, scales) in [
        (
            &[
                ("q1", Scale::UsuallyNo),
                ("q2", Scale::No),
                ("q3", Scale::No),
            ][..],
            "q2 → 아니오 · q3 → 아니오",
            &[Scale::No, Scale::No][..],
        ),
        (
            &[
                ("q1", Scale::UsuallyNo),
                ("q2", Scale::No),
                ("q3", Scale::UsuallyNo),
            ],
            "q2 → 아니오 · q1 → 아마도 아니오",
            &[Scale::No, Scale::UsuallyNo],
        ),
        (
            &[("q1", Scale::UsuallyNo), ("q2", Scale::UsuallyNo)],
            "q1 → 아마도 아니오 · q2 → 아마도 아니오",
            &[Scale::UsuallyNo, Scale::UsuallyNo],
        ),
    ] {
        check_unnarrowed(input, text, scales, HintComposition::NegativeOnly);
    }
}

#[test]
fn tie_breaking_preserves_generation_order_and_narrowed_keeps_single_top_clue() {
    let tied = pairs(&[
        ("q1", Scale::Yes),
        ("q2", Scale::No),
        ("q3", Scale::Yes),
        ("q4", Scale::No),
    ]);
    assert_eq!(
        select(&tied, HintStage::Stalled).text,
        "q1 → 예 · q2 → 아니오"
    );

    let narrowed_neg_first = pairs(&[("q1", Scale::No), ("q2", Scale::Yes), ("q3", Scale::Yes)]);
    for stage in [HintStage::Narrowed, HintStage::Exhausted] {
        let rendered = select(&narrowed_neg_first, stage);
        assert_eq!(rendered.text, "q1 → 아니오");
        assert_eq!(rendered.meta.scales, vec![Scale::No]);
        assert_eq!(rendered.composition, HintComposition::NegativeOnly);
        assert!(rendered.meta.valid());
    }

    let only = pairs(&[("q1", Scale::UsuallyYes)]);
    let rendered = select(&only, HintStage::Stalled);
    assert_eq!(rendered.text, "q1 → 아마도 예");
    assert_eq!(rendered.meta.scales, vec![Scale::UsuallyYes]);
    assert_eq!(rendered.composition, HintComposition::PositiveOnly);

    let reviewed = single("q1", Scale::No, HintStage::Unnarrowed);
    assert_eq!(reviewed.text, "q1 → 아니오");
    assert_eq!(reviewed.composition, HintComposition::NegativeOnly);
}

#[test]
fn hint_metrics_record_outcomes_reviews_and_unsettled_errors() {
    let metrics = HintMetrics::default();
    {
        let mut attempt = metrics.begin(HintStage::Stalled);
        attempt.set_outcome(HintComposition::PositiveNegative);
    }
    {
        let mut attempt = metrics.begin(HintStage::Narrowed);
        metrics.record_review();
        attempt.set_outcome(HintComposition::PositiveOnly);
    }
    {
        let _dropped = metrics.begin(HintStage::Unnarrowed);
    }
    let mut text = String::new();
    metrics.render(&mut text).unwrap();
    for expected in [
        "twentyq_hint_requests_total 3\n",
        "twentyq_hint_review_requests_total 1\n",
        "twentyq_hint_duration_ms_total ",
        "twentyq_hint_outcomes_total{stage=\"stalled\",composition=\"positive_negative\"} 1\n",
        "twentyq_hint_outcomes_total{stage=\"narrowed\",composition=\"positive_only\"} 1\n",
        "twentyq_hint_outcomes_total{stage=\"unnarrowed\",composition=\"error\"} 1\n",
        "twentyq_hint_outcomes_total{stage=\"exhausted\",composition=\"declined\"} 0\n",
    ] {
        assert!(text.contains(expected), "{expected}\n{text}");
    }
}

impl Bot {
    pub(crate) fn pin_replay_topic(
        &mut self,
        category: crate::category::Category,
        reference: Option<&str>,
        generated: Option<&crate::topics::replay::GeneratedTopic>,
        limits: Vec<(f64, f64)>,
    ) -> String {
        self.decisions.replay_limits = limits;
        self.catalog
            .pin_replay_topic(category, reference, generated)
    }

    pub(crate) async fn inbox_once(&self, budget: Budget) -> Result<Progress, Error> {
        budget.validate()?;
        match self.store.claim_inbox(budget.lease).await? {
            Some(claim) => self.run(claim, budget).await,
            None => Ok(Progress::Idle),
        }
    }

    pub(crate) fn render_hint_choices(judged: &[(String, Scale)], narrowed: bool) -> String {
        let stage = if narrowed {
            HintStage::Narrowed
        } else {
            HintStage::Unnarrowed
        };
        select(judged, stage).text
    }
}
