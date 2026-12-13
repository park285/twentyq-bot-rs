use serde_json::json;
use std::io::{self, BufRead, Read};
use twentyq::decisions::{
    MODEL, Thresholds,
    calibration::{Corpus, Scorecard},
};

const CASES: &str = include_str!("korean_cases.jsonl");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let (mut corpus, command) = match args.as_slice() {
        [flag, path, rest @ ..] if flag == "--cases" => {
            (Corpus::parse(&std::fs::read_to_string(path)?)?, rest)
        }
        rest => (Corpus::parse(CASES)?, rest),
    };
    let thresholds = match command {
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
        )?
        .with_consensus_from_env(&envutil::Env::from_process())?,
        _ => {
            return Err(
                "usage: korean_decisions [--cases PATH] requests | score SCOPE ANSWER ACCEPT VERDICT".into(),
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
        json!({"model":MODEL,"policy":thresholds,"local":corpus.local(),"scores":scores,"failed_lines":errors})
    );
    if errors.is_empty() {
        Ok(())
    } else {
        Err("Korean regression mismatch".into())
    }
}
