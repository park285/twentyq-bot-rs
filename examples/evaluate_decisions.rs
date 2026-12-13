use std::io::{self, BufRead, Read};

use twentyq::decisions::Thresholds;
use twentyq::decisions::calibration::{Corpus, LabeledResponse, Scorecard, Weights};

type Error = Box<dyn std::error::Error>;

fn costs(args: &mut impl Iterator<Item = String>) -> Result<Weights, Error> {
    let mut next = || -> Result<u64, Error> {
        Ok(args
            .next()
            .ok_or("provide five nonnegative integer costs")?
            .parse()?)
    };
    Ok(Weights {
        wrong: next()?,
        false_accept: next()?,
        missed_accept: next()?,
        missed_policy_violation: next()?,
        abstention: next()?,
    })
}

struct Profile {
    values: [f64; 4],
    thresholds: Thresholds,
    scores: Scorecard,
}

fn profiles(mut args: impl Iterator<Item = String>) -> Result<Vec<Profile>, Error> {
    let env = envutil::Env::from_process();
    let mut profiles = Vec::new();
    while let Some(scope) = args.next() {
        let mut next = || -> Result<f64, Error> {
            Ok(args
                .next()
                .ok_or("each profile takes scope answer accept verdict")?
                .parse()?)
        };
        let values = [scope.parse()?, next()?, next()?, next()?];
        let [scope, answer, accept, verdict] = values;
        profiles.push(Profile {
            values,
            thresholds: Thresholds::new(scope, answer, accept, verdict)?
                .with_consensus_from_env(&env)?,
            scores: Scorecard::default(),
        });
    }
    if profiles.is_empty() {
        return Err("provide one or more profiles: scope answer accept verdict".into());
    }

    Ok(profiles)
}

fn main() -> Result<(), Error> {
    let mut args = std::env::args().skip(1).peekable();
    let corpus = if args.next_if(|arg| arg == "--cases").is_some() {
        let path = args.next().ok_or("provide a labeled case file")?;
        Some(Corpus::parse(&std::fs::read_to_string(path)?)?)
    } else {
        None
    };
    let weights = if args.next_if(|arg| arg == "--costs").is_some() {
        Some(costs(&mut args)?)
    } else {
        None
    };
    let mut profiles = profiles(args)?;
    evaluate(&mut profiles, corpus)?;
    for Profile {
        values,
        scores,
        thresholds,
    } in profiles
    {
        let cost = weights
            .map(|w| scores.cost(w).ok_or("cost overflow"))
            .transpose()?;
        println!(
            "{}",
            serde_json::json!({"thresholds": values, "policy":thresholds, "scores": scores, "weights":weights, "cost":cost})
        );
    }
    Ok(())
}

fn evaluate(profiles: &mut [Profile], mut corpus: Option<Corpus>) -> Result<(), Error> {
    let mut input = io::stdin().lock();
    let mut line = String::new();
    let mut index = 0;
    loop {
        line.clear();
        let size = input.by_ref().take(65_537).read_line(&mut line)?;
        if size == 0 {
            break;
        }
        index += 1;
        if size > 65_536 {
            return Err(format!("sample {index} exceeds 64 KiB").into());
        }
        let sample = match &mut corpus {
            Some(cases) => cases.take_response(&line),
            None => LabeledResponse::parse(&line),
        }
        .map_err(|err| format!("sample {index}: {err}"))?;
        for Profile {
            thresholds, scores, ..
        } in &mut *profiles
        {
            scores
                .record_response(&sample, *thresholds)
                .map_err(|err| format!("sample {index}: {err}"))?;
        }
    }
    if index == 0 {
        return Err("no labeled samples".into());
    }
    if let Some(cases) = corpus {
        cases
            .complete()
            .map_err(|_| format!("missing {} responses", cases.requests().len()))?;
    }
    Ok(())
}
