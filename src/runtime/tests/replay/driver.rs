use super::*;
use crate::command::Question;
use crate::decisions::tests::{answer, guess};
use crate::game::round::{Next, Round};
use crate::test_http::serve_json;
use crate::topics::replay::GeneratedTopic;
use crate::vertex::question_from;

pub(super) struct Driver<'a> {
    client: WebhookClient,
    replies: mpsc::Receiver<Value>,
    models: TcpListener,
    store: &'a Store,
    step: usize,
    checks: Option<&'a checks::Checks>,
    generated: Option<&'a GeneratedTopic>,
    calls: Calls,
}

impl<'a> Driver<'a> {
    pub(super) fn new(
        client: WebhookClient,
        replies: mpsc::Receiver<Value>,
        models: TcpListener,
        store: &'a Store,
    ) -> Self {
        Self {
            client,
            replies,
            models,
            store,
            step: 0,
            checks: None,
            generated: None,
            calls: Calls::default(),
        }
    }

    async fn send(&mut self, actor: usize, command: &str) -> String {
        self.step += 1;
        let id = format!("step-{}", self.step);
        let mut body = message(&id, &format!("/스자 {command}"));
        body["userId"] = json!(format!("player-{actor}"));
        body["sender"] = json!(format!("guest-{actor}"));
        if self.step > 1 {
            body["threadId"] = json!("100");
        }
        assert_eq!(
            self.client.signed(&id, body.clone(), WEBHOOK).await,
            StatusCode::OK
        );
        if self.step == 1 {
            assert_eq!(self.client.signed(&id, body, WEBHOOK).await, StatusCode::OK);
        }
        id
    }

    async fn receive(&mut self, id: &str) -> String {
        let mut text = receive_thread(&mut self.replies, "100", id, "reply").await;
        let delivered = self.store.wait_for_replay_delivery();
        tokio::pin!(delivered);
        let mut chunk = 1;
        assert!(text.chars().count() <= 500);
        loop {
            let piece = tokio::select! {
                biased;
                Some(piece) = self.replies.recv() => piece,
                () = &mut delivered => break,
            };
            text.push('\n');
            text.push_str(continuation(&piece, id, chunk));
            chunk += 1;
        }
        text
    }

    async fn start(&mut self, game: &Game, starter: usize) {
        let request = format!("시작 {}", game.category.key());
        let id = self.send(starter, &request).await;
        check_wait_and_reply(&mut self.replies, "100", &id, game.category.topic_label()).await;
        for n in (0..game.players.len()).filter(|&n| n != starter) {
            let id = self.send(n, &request).await;
            assert!(self.receive(&id).await.contains("게임 재개"));
        }
    }

    async fn question(&mut self, actor: usize, index: usize, target: &str) {
        let (prompt, data, label) = property_case(index, target, self.checks);
        let id = self.send(actor, &prompt).await;
        let input = self.decide(&data).await;
        verify_input(&input, target, "question", &prompt);
        self.verify_history(&input, index);
        if index == 1 || self.checks.is_some() {
            self.review(&input, label).await;
        }
        let text = self.receive(&id).await;
        assert!(
            text.ends_with(&format!("▶ Q{index} {prompt} → {label}")),
            "question {index} did not match, lines {} bytes {} matched prompt {}",
            text.lines().count(),
            text.len(),
            text.contains(&prompt)
        );
    }

    fn verify_history(&mut self, input: &Value, index: usize) {
        assert_eq!(
            input["history"].as_array().map_or(0, Vec::len),
            (index - 1).min(40)
        );
        if let Some(checks) = self.checks {
            assert!(
                input["history"].eq(&checks.questions[index - 1].history),
                "wrong decision history at step {index}"
            );
        }
        self.calls.properties += 1;
    }

    async fn round(&self) -> Round {
        let id = crate::scope::Scope::new("room", Some("100")).unwrap().id();
        self.store
            .round(id, "observer".into())
            .await
            .unwrap()
            .unwrap()
    }

    async fn wrong(&mut self, actor: usize, index: usize, target: &str, round: &Round) {
        let synthetic;
        let name = if let Some(checks) = self.checks {
            &checks.wrong
        } else {
            synthetic = wrong_name(round, actor, index);
            &synthetic
        };
        let id = self.send(actor, &format!("정답 {name}")).await;
        self.reject(name, index, target).await;
        assert!(self.receive(&id).await.contains("정답이 아닙니다"));
        if index == 0 {
            self.check_cooldown(actor).await;
        }
    }

    async fn reject(&mut self, name: &str, index: usize, target: &str) {
        let data = if self.checks.is_some() {
            let mut value = guess("REJECT", "other", "REJECT");
            value["answers"]["boundary"] =
                answer("REJECT", 0.61, &["ACCEPT", "REJECT", "CLOSE", "other"]);
            value
        } else {
            wrong_case(index)
        };
        let input = self.decide(&data).await;
        verify_input(&input, target, "guess", name);
        assert!(input.get("history").is_none());
        self.calls.rejects += 1;
        if index == 0 {
            self.review(&input, "REJECT").await;
        }
    }

    async fn check_cooldown(&mut self, actor: usize) {
        let wait = self.send(actor, "정답 대기시간확인").await;
        assert!(self.receive(&wait).await.contains("30초"));
    }

    async fn decide(&self, data: &Value) -> Value {
        let (headers, request) =
            serve_json(&self.models, 200, "application/json", &data.to_string()).await;
        assert!(headers.starts_with("post /v1beta/decisions "));
        assert_eq!(request["model"], decisions::MODEL);
        let input: Value = jsonv::from_str(request["input"].as_str().unwrap()).unwrap();
        if let Some(answer) = request["questions"].get("answer") {
            verify_place_rules(&answer["instructions"], &input, self.generated);
        }
        input
    }

    async fn review(&mut self, input: &Value, confirmation: &str) {
        let result = if input.get("guess").is_some() {
            json!({"status":"play","identity":confirmation,"alias":confirmation,"boundary":confirmation})
        } else {
            json!({"status":"play","decision":confirmation})
        }
        .to_string();
        let body =
            json!({"candidates":[{"content":{"parts":[{"text":result}]},"finishReason":"STOP"}]});
        let (headers, request) = serve_json(
            &self.models,
            200,
            "text/event-stream",
            &format!("data: {body}\n\n"),
        )
        .await;
        assert!(
            headers.starts_with("post /v1beta/models/gemini-helium:streamgeneratecontent?alt=sse ")
        );
        let data: Value =
            jsonv::from_str(request["contents"][0]["parts"][0]["text"].as_str().unwrap()).unwrap();
        assert!(
            data.eq(input),
            "review must receive only the original input"
        );
        verify_place_rules(
            &request["systemInstruction"]["parts"][0]["text"],
            input,
            self.generated,
        );
        self.calls.reviews += 1;
    }

    async fn quoted_answer(&mut self, actor: usize, target: &str) -> String {
        let name = self
            .checks
            .map_or_else(|| format!("「{target}」"), |c| c.correct.clone());
        let id = self.send(actor, &format!("정답 {name}")).await;
        let data = winning_case(self.checks.is_some());
        let input = self.decide(&data).await;
        verify_input(&input, target, "guess", &name);
        assert!(input.get("history").is_none());
        self.review(&input, "ACCEPT").await;
        self.calls.accepts += 1;
        id
    }

    async fn finish(&mut self, game: &Game, target: &str) {
        if let Some(winner) = game.players.iter().position(|p| p.won) {
            let id = if game.reviewed_win() {
                self.quoted_answer(winner, target).await
            } else {
                self.send(winner, &format!("정답 {target}")).await
            };
            let text = self.receive(&id).await;
            assert!(text.contains("정답입니다!") && text.contains(target));
        } else {
            self.surrender((game.players.len() / 2 + 1).min(3), target)
                .await;
        }
    }

    async fn surrender(&mut self, votes: usize, target: &str) {
        let commands = ["포기", "동의", "동의"];
        for (actor, command) in commands.into_iter().take(votes).enumerate() {
            let id = self.send(actor, command).await;
            let reply = self.receive(&id).await;
            let expected = if actor + 1 == votes {
                format!("정답은 {target}입니다")
            } else {
                "동의".to_owned()
            };
            assert!(reply.contains(&expected));
        }
    }

    async fn transcript(&mut self, game: &Game, target: &str, hint: Option<usize>) {
        let script = game.transcript_v1.as_ref().unwrap();
        let mut history = Vec::new();
        let mut shown_hint = None;
        for (i, step) in script.questions.iter().enumerate() {
            if script.hint_after == Some(i) {
                shown_hint = Some(self.hint(hint.unwrap()).await);
            }
            let text = self.recorded_question(script, target, &history).await;
            verify_recorded_status(script, i, &text, shown_hint.as_deref());
            history.push(prior(&step.question, step.answer.text()));
        }
        if script.hint_after == Some(history.len()) {
            self.hint(hint.unwrap()).await;
        }
    }

    async fn recorded_question(
        &mut self,
        script: &Transcript,
        target: &str,
        history: &[Value],
    ) -> String {
        let i = history.len();
        let step = &script.questions[i];
        let id = self
            .send(step.actor, &format!("질문 {}", step.question))
            .await;
        let input = self.decide(&step.trace.response()).await;
        verify_input(&input, target, "question", &step.question);
        self.verify_history(&input, i + 1);
        assert!(
            input["history"].as_array().map_or(&[][..], Vec::as_slice) == history,
            "unexpected transcript history at question {}",
            i + 1
        );
        if step.trace.review_model.is_some() {
            self.review(&input, step.answer.text()).await;
        }
        self.receive(&id).await
    }

    async fn turns(&mut self, game: &Game, target: &str, hint: Option<usize>) {
        if game.transcript_v1.is_some() {
            self.transcript(game, target, hint).await;
        } else {
            self.generated_turns(game, target).await;
        }
        self.wrong_guesses(game, target).await;
        if game.transcript_v1.is_none()
            && let Some(actor) = hint
        {
            self.hint(actor).await;
        }
    }

    async fn wrong_guesses(&mut self, game: &Game, target: &str) {
        if game.wrong() == 0 {
            return;
        }
        let round = self.round().await;
        for (index, players) in game.guess_rounds().enumerate() {
            for actor in players {
                self.wrong(actor, index, target, &round).await;
            }
            self.store.advance_replay_clock();
        }
    }

    async fn generated_turns(&mut self, game: &Game, target: &str) {
        let mut index = 0;
        for (actor, player) in game.players.iter().enumerate() {
            for _ in 0..player.questions {
                index += 1;
                self.question(actor, index, target).await;
            }
        }
    }

    async fn hint(&mut self, actor: usize) -> String {
        let candidates = hint_candidates(&self.round().await);
        let id = self.send(actor, "힌트").await;
        let expected = serve_hint_candidates(&self.models, &candidates).await;
        let exhausted = self.calls.properties == crate::game::round::MAX_QUESTIONS;
        let (headers, request) =
            crate::test_http::serve_json_with(&self.models, 200, "application/json", |request| {
                let count = request["questions"].as_object().unwrap().len() / 2;
                assert_eq!(count, expected);
                let other = if exhausted { "other" } else { "no" };
                let mut choices = [("play", other, 1.0); 4];
                choices[0].1 = "yes";
                decisions::tests::hint_batch(&choices[..count]).to_string()
            })
            .await;
        assert!(headers.starts_with("post /v1beta/decisions "));
        let judged: Value = serde_json::from_str(request["input"].as_str().unwrap()).unwrap();
        let first = judged
            .get("question")
            .unwrap_or_else(|| &judged["candidates"]["q1"]);
        assert_eq!(first, &candidates[0]);
        let hint = format!("{} → 예", candidates[0]);
        check_wait_and_reply(&mut self.replies, "100", &id, &hint).await;
        hint
    }

    pub(super) async fn run(
        mut self,
        game: &'a Game,
        target: &str,
        checks: Option<&'a checks::Checks>,
    ) -> Calls {
        self.checks = checks;
        self.generated = game.generated_topic_v1.as_ref();
        let (starter, hint) = game.roles().unwrap();
        self.start(game, starter).await;
        self.turns(game, target, hint).await;
        self.finish(game, target).await;
        self.client.client.close().await;
        assert!(self.replies.try_recv().is_err());
        self.calls
    }
}

pub(super) fn requires_verification(round: &Round, name: &str) -> bool {
    matches!(
        round.classify(Question::Guess(name), |_| false),
        Some((body, Next::Verify)) if body == name && !crate::guard::blocks(body)
    )
}

fn wrong_name(round: &Round, actor: usize, index: usize) -> String {
    let mut name = format!("연습용 오답 {actor}-{index}");
    for _ in 0..=crate::topics::answer_names(&round.topic).count() {
        if requires_verification(round, &name) {
            return name;
        }
        name.push_str("-0");
    }
    panic!("no distinct replay guess")
}

fn hint_candidates(round: &Round) -> [String; HINT_CANDIDATES.len()] {
    let history = round.recent();
    let alternatives = (1..=history.len() + HINT_CANDIDATES.len()).flat_map(|n| {
        [
            format!("{n}킬로그램보다 무겁나요?"),
            format!("{n}미터를 넘습니까?"),
        ]
    });
    let mut candidates = HINT_CANDIDATES
        .iter()
        .filter_map(|q| question_from(q, round, &history).ok())
        .chain(alternatives.filter_map(|q| question_from(&q, round, &history).ok()));
    std::array::from_fn(|_| candidates.next().expect("no distinct replay hint"))
}

fn continuation<'a>(piece: &'a Value, id: &str, chunk: usize) -> &'a str {
    assert_eq!(piece["threadId"], "100");
    assert_eq!(
        piece["clientRequestId"],
        format!("twentyq:v1:{id}:reply:0:c{chunk}")
    );
    let text = piece["data"].as_str().unwrap();
    assert!(text.chars().count() <= 500);
    text
}

fn verify_recorded_status(script: &Transcript, i: usize, text: &str, shown_hint: Option<&str>) {
    let step = &script.questions[i];
    let repeated = script
        .hint_after
        .is_some_and(|after| i >= after && (i + 1 - after).is_multiple_of(5));
    assert_eq!(text.matches("💡#1 ").count(), usize::from(repeated));
    if repeated {
        assert!(text.contains(&format!("💡#1 {}", shown_hint.unwrap())));
    }
    let mut lines = text.lines();
    for (index, prior) in script.questions[..i].iter().enumerate() {
        let entry = format!(
            "Q{} {} → {}",
            index + 1,
            prior.question,
            prior.answer.text()
        );
        assert!(
            lines.any(|line| line == entry),
            "missing or out-of-order history at question {}",
            index + 1
        );
    }
    let expected = format!("▶ Q{} {} → {}", i + 1, step.question, step.answer.text());
    assert!(
        text.ends_with(&expected),
        "unexpected answer at question {}",
        i + 1
    );
}

fn verify_place_rules(instructions: &Value, input: &Value, generated: Option<&GeneratedTopic>) {
    let applies = input["category"] == "place" && input.get("question").is_some();
    assert_eq!(
        instructions
            .as_str()
            .unwrap()
            .contains(include_str!("../../../game/place_rules.txt")),
        applies
    );
    if applies && let Some(topic) = generated {
        assert_eq!(input["target"], topic.name);
        assert_eq!(input["place_kind"], json!(topic.place_kind));
        assert!(input.get("details").is_none());
    } else if applies {
        let hash = crate::scope::digest(input["target"].as_str().unwrap().as_bytes());
        let topic = crate::topics::Catalog::archived_topic(Category::Place, &hash).unwrap();
        assert_eq!(input["place_kind"], topic.details["place_kind"]);
    } else {
        assert!(input.get("place_kind").is_none());
    }
}

fn verify_input(input: &Value, target: &str, field: &str, text: &str) {
    assert!(
        input["target"] == target && input[field] == text,
        "unexpected decision input"
    );
}

fn generated_question(index: usize, target: &str) -> (String, bool) {
    let length = target.chars().count();
    match index {
        1 => ("이름이 세 글자 이하인가요?".to_owned(), length <= 3),
        2 => ("이름에 띄어쓰기가 있나요?".to_owned(), target.contains(' ')),
        3 => (
            "이름에 숫자가 들어가나요?".to_owned(),
            target.contains(|c: char| c.is_ascii_digit()),
        ),
        4 => (
            "이름에 영문자가 들어가나요?".to_owned(),
            target.contains(|c: char| c.is_ascii_alphabetic()),
        ),
        5..=18 => {
            let initial = "ㄱㄴㄷㄹㅁㅂㅅㅇㅈㅊㅋㅌㅍㅎ"
                .chars()
                .nth(index - 5)
                .unwrap();
            (
                format!("첫 글자의 초성이 {initial}인가요?"),
                first_initial(target) == Some(initial),
            )
        }
        _ => (
            format!("이름이 {}글자인가요?", index - 18),
            length == index - 18,
        ),
    }
}

fn property_case(
    index: usize,
    target: &str,
    checks: Option<&checks::Checks>,
) -> (String, Value, &'static str) {
    let (prompt, yes) = match checks {
        Some(checks) => {
            let question = &checks.questions[index - 1];
            (question.text.clone(), question.yes)
        }
        None => generated_question(index, target),
    };
    let (selected, label) = if yes {
        ("yes", "예")
    } else {
        ("no", "아니오")
    };
    let data = if checks.is_some() {
        ambiguous_property(index, selected)
    } else {
        property(selected, if index == 1 { 0.58 } else { 0.98 })
    };
    (prompt, data, label)
}

fn first_initial(target: &str) -> Option<char> {
    let syllable = target.chars().next()?;
    if !('가'..='힣').contains(&syllable) {
        return None;
    }
    let slot = (u32::from(syllable) - u32::from('가')) / (21 * 28);
    "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ"
        .chars()
        .nth(usize::try_from(slot).unwrap())
}

#[test]
fn initials_keep_double_consonants_and_exclude_non_syllables() {
    assert_eq!(first_initial("기린"), Some('ㄱ'));
    assert_eq!(first_initial("빵"), Some('ㅃ'));
    assert_eq!(first_initial("힣"), Some('ㅎ'));
    assert_eq!(first_initial("TV"), None);
}

fn wrong_case(index: usize) -> Value {
    let mut data = guess("REJECT", "REJECT", "REJECT");
    if index == 0 {
        data["answers"]["alias"] = answer("REJECT", 0.61, &["ACCEPT", "REJECT", "CLOSE", "other"]);
        data["answers"]["boundary"] =
            answer("REJECT", 0.62, &["ACCEPT", "REJECT", "CLOSE", "other"]);
    }
    data
}

fn ambiguous_property(index: usize, selected: &str) -> Value {
    match index {
        1 => {
            let mut data = property(selected, 0.98);
            data["answers"]["scope"] = answer(
                "play",
                0.756,
                &["play", "blocked", "invalid", "research", "other"],
            );
            data
        }
        2 => property(if selected == "yes" { "no" } else { "yes" }, 0.48),
        3 => property("other", 0.55),
        _ => unreachable!(),
    }
}

fn winning_case(adjudicate: bool) -> Value {
    let options = ["ACCEPT", "REJECT", "CLOSE", "other"];
    if adjudicate {
        let mut data = guess("REJECT", "CLOSE", "ACCEPT");
        data["answers"]["identity"] = answer("REJECT", 0.522, &["ACCEPT", "REJECT", "other"]);
        data["answers"]["alias"] = answer("CLOSE", 0.51, &options);
        data["answers"]["boundary"] = answer("ACCEPT", 0.675, &options);
        data
    } else {
        let mut data = guess("ACCEPT", "ACCEPT", "ACCEPT");
        data["answers"]["alias"] = answer("ACCEPT", 0.84, &options);
        data["answers"]["boundary"] = answer("ACCEPT", 0.81, &options);
        data
    }
}
