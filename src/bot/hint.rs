use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use crate::game::Scale;
use crate::game::round::{HintMeta, HintStage};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HintComposition {
    PositiveNegative,
    PositiveOnly,
    NegativeOnly,
    Declined,
    Error,
}

impl HintComposition {
    const ALL: [Self; 5] = [
        Self::PositiveNegative,
        Self::PositiveOnly,
        Self::NegativeOnly,
        Self::Declined,
        Self::Error,
    ];

    const fn index(self) -> usize {
        match self {
            Self::PositiveNegative => 0,
            Self::PositiveOnly => 1,
            Self::NegativeOnly => 2,
            Self::Declined => 3,
            Self::Error => 4,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::PositiveNegative => "positive_negative",
            Self::PositiveOnly => "positive_only",
            Self::NegativeOnly => "negative_only",
            Self::Declined => "declined",
            Self::Error => "error",
        }
    }

    fn from_scales(scales: &[Scale]) -> Self {
        let positive = scales.iter().any(|&scale| is_positive(scale));
        let negative = scales.iter().any(|&scale| !is_positive(scale));
        match (positive, negative) {
            (true, true) => Self::PositiveNegative,
            (true, false) => Self::PositiveOnly,
            (false, true) => Self::NegativeOnly,
            (false, false) => Self::Declined,
        }
    }
}

#[derive(Default)]
pub(super) struct HintMetrics {
    requests: AtomicU64,
    reviews: AtomicU64,
    duration_ms: AtomicU64,
    outcomes: [[AtomicU64; 5]; 4],
}

impl HintMetrics {
    pub(super) fn begin(
        &self,
        stage: HintStage,
    ) -> std::mem::DropGuard<HintAttempt, impl FnOnce(HintAttempt) + '_> {
        self.requests.fetch_add(1, Relaxed);
        std::mem::DropGuard::new(
            HintAttempt {
                stage,
                started: Instant::now(),
                composition: HintComposition::Error,
            },
            move |attempt| {
                self.record_outcome(
                    attempt.stage,
                    attempt.composition,
                    attempt.started.elapsed(),
                );
            },
        )
    }

    pub(super) fn record_review(&self) {
        self.reviews.fetch_add(1, Relaxed);
    }

    fn record_outcome(&self, stage: HintStage, composition: HintComposition, elapsed: Duration) {
        let millis = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
        self.duration_ms.fetch_add(millis, Relaxed);
        self.outcomes[stage.index()][composition.index()].fetch_add(1, Relaxed);
    }

    pub(super) fn render(&self, text: &mut String) -> fmt::Result {
        writeln!(
            text,
            "twentyq_hint_requests_total {}",
            self.requests.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_hint_review_requests_total {}",
            self.reviews.load(Relaxed)
        )?;
        writeln!(
            text,
            "twentyq_hint_duration_ms_total {}",
            self.duration_ms.load(Relaxed)
        )?;
        for stage in HintStage::ALL {
            for composition in HintComposition::ALL {
                writeln!(
                    text,
                    "twentyq_hint_outcomes_total{{stage=\"{}\",composition=\"{}\"}} {}",
                    stage.as_str(),
                    composition.as_str(),
                    self.outcomes[stage.index()][composition.index()].load(Relaxed)
                )?;
            }
        }
        Ok(())
    }
}

pub(super) struct HintAttempt {
    stage: HintStage,
    started: Instant,
    composition: HintComposition,
}

impl HintAttempt {
    pub(super) const fn set_outcome(&mut self, composition: HintComposition) {
        self.composition = composition;
    }
}

pub(super) struct RenderedHint {
    pub text: String,
    pub meta: HintMeta,
    pub composition: HintComposition,
}

const fn is_positive(scale: Scale) -> bool {
    matches!(scale, Scale::Yes | Scale::UsuallyYes)
}

fn format_pair(question: &str, answer: Scale) -> String {
    format!("{question} → {}", answer.text())
}

const fn pair_rank(first: Scale, second: Scale) -> u8 {
    match (first, second) {
        (Scale::Yes, Scale::No) | (Scale::No, Scale::Yes) => 0,
        (Scale::Yes, Scale::Yes) => 1,
        (Scale::Yes, Scale::UsuallyNo) | (Scale::UsuallyNo, Scale::Yes) => 2,
        (Scale::UsuallyYes, Scale::No) | (Scale::No, Scale::UsuallyYes) => 3,
        (Scale::Yes, Scale::UsuallyYes) | (Scale::UsuallyYes, Scale::Yes) => 4,
        (Scale::UsuallyYes, Scale::UsuallyNo) | (Scale::UsuallyNo, Scale::UsuallyYes) => 5,
        (Scale::UsuallyYes, Scale::UsuallyYes) => 6,
        (Scale::No, Scale::No) => 7,
        (Scale::No, Scale::UsuallyNo) | (Scale::UsuallyNo, Scale::No) => 8,
        (Scale::UsuallyNo, Scale::UsuallyNo) => 9,
    }
}

const fn orient(a: usize, sa: Scale, b: usize, sb: Scale) -> (usize, usize) {
    if (!is_positive(sa) && is_positive(sb))
        || matches!(
            (sa, sb),
            (Scale::UsuallyYes, Scale::Yes) | (Scale::UsuallyNo, Scale::No)
        )
    {
        (b, a)
    } else {
        (a, b)
    }
}

pub(super) fn single(question: &str, answer: Scale, stage: HintStage) -> RenderedHint {
    let scales = vec![answer];
    let composition = HintComposition::from_scales(&scales);
    RenderedHint {
        text: format_pair(question, answer),
        meta: HintMeta { stage, scales },
        composition,
    }
}

pub(super) fn select(judged: &[(String, Scale)], stage: HintStage) -> RenderedHint {
    if stage.is_narrowed() || judged.len() == 1 {
        let (question, answer) = &judged[0];
        return single(question, *answer, stage);
    }
    let mut best = (0_usize, 1_usize);
    let mut best_key = (u8::MAX, usize::MAX, usize::MAX);
    for a in 0..judged.len() {
        for b in (a + 1)..judged.len() {
            let key = (pair_rank(judged[a].1, judged[b].1), a, b);
            if key < best_key {
                best_key = key;
                best = (a, b);
            }
        }
    }
    let (a, b) = best;
    let (first, second) = orient(a, judged[a].1, b, judged[b].1);
    let (first_q, first_a) = &judged[first];
    let (second_q, second_a) = &judged[second];
    let scales = vec![*first_a, *second_a];
    let composition = HintComposition::from_scales(&scales);
    RenderedHint {
        text: format!(
            "{} · {}",
            format_pair(first_q, *first_a),
            format_pair(second_q, *second_a)
        ),
        meta: HintMeta { stage, scales },
        composition,
    }
}
