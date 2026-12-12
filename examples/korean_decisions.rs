use serde_json::json;
use std::io::{self, BufRead, Read};
use twentyq::decisions::{
    MODEL, Thresholds,
    calibration::{Corpus, Scorecard},
};

const CASES: &str = include_str!("korean_cases.jsonl");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut corpus = Corpus::parse(CASES)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let thresholds = match args.as_slice() {
        [op] if op == "requests" => {
            for (id, request) in corpus.requests() {
                println!("{}", json!({"id":id,"request":request}));
            }
            return Ok(());
        }
        [op, scope, answer, accept, verdict] if op == "score" => Thresholds::new(
            scope.parse()?,
            answer.parse()?,
            accept.parse()?,
            verdict.parse()?,
        )?,
        _ => {
            return Err(
                "usage: korean_decisions requests | score SCOPE ANSWER ACCEPT VERDICT".into(),
            );
        }
    };
    score(&mut corpus, thresholds)
}

fn score(corpus: &mut Corpus, thresholds: Thresholds) -> Result<(), Box<dyn std::error::Error>> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    let mut errors = Vec::new();
    let mut scores = Scorecard::default();
    loop {
        line.clear();
        let bytes = input.by_ref().take(65_537).read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        if bytes > 65_536 {
            return Err("response exceeds 64 KiB".into());
        }
        let n = scores.samples() + 1;
        if !corpus
            .evaluate(&line, thresholds, &mut scores)
            .map_err(|e| format!("response {n}: {e}"))?
        {
            errors.push(n);
        }
    }
    corpus
        .complete()
        .map_err(|_| format!("missing {} responses", corpus.requests().len()))?;
    println!(
        "{}",
        json!({"model":MODEL,"local":corpus.local(),"scores":scores,"failed_lines":errors})
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err("Korean regression mismatch".into())
    }
}
