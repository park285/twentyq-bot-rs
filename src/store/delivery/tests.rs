use super::*;
use crate::scope::Scope;
use crate::store::tests::setup;
use crate::turn::{Lane, Reply, Turn};
use iris_client::{self as sdk, HttpError, ReplyPayload};
use std::sync::atomic::Ordering;
use tempfile::TempDir;

const NOW: i64 = 1_800_000_000_000;
const BASE: &str = "twentyq:v1:msg:reply:0";

fn policy() -> DeliveryPolicy {
    DeliveryPolicy {
        timeout: Duration::from_secs(45),
        lease: Duration::from_secs(60),
        finish_timeout: Duration::from_secs(5),
        horizon: REPLY_AUTOMATIC_REPLAY_HORIZON,
        max_attempts: 8u32.try_into().unwrap(),
        retry_base: Duration::from_secs(30),
        retry_max: Duration::from_mins(15),
    }
}

async fn setup_reply(replies: Vec<Reply>) -> (TempDir, Publisher) {
    let (temp, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let turn = Turn {
        scope: Scope::from_pending("roomthread:v1:cm9vbQ:MTAw", "room", Some("100")).unwrap(),
        message_id: "msg".into(),
        user_id: "user".into(),
        sender: None,
        content: String::new(),
        lane: Lane::Direct,
        chain_rest: Vec::new(),
    };
    let records = outbox::prepare(&turn, &replies).unwrap();
    store
        .write(Priority::High, move |tx, _| {
            outbox::stage(tx, &turn, &records, NOW)
        })
        .await
        .unwrap();
    (temp, Publisher::new(store, policy()).unwrap())
}

fn advance(publisher: &Publisher, millis: i64) {
    publisher
        .store
        .clock
        .millis
        .fetch_add(millis, Ordering::Relaxed);
}

fn help() -> Reply {
    Reply::Help {
        image: b"sample",
        text: "도움말입니다.".into(),
    }
}

fn receipt(kind: &str) -> ReplyAcceptedResponse {
    let mut ack = ReplyAcceptedResponse::default();
    ack.room = "room".into();
    ack.kind = kind.into();
    ack.success = true;
    ack.request_id = "accepted-id".into();
    ack.delivery = "queued".into();
    ack
}

fn image_outcome(accepted: bool) -> Result<ReplyAcceptedResponse, sdk::Error> {
    if accepted {
        Ok(receipt("image"))
    } else {
        Err(failure(400, ""))
    }
}

fn failure(status: u16, code: &str) -> sdk::Error {
    sdk::Error::http(HttpError::new(status, "https://example.org", "").with_code(Some(code.into())))
}

async fn inspect(publisher: &Publisher) -> (String, String, bool, u32, u32) {
    publisher.store.db.read(|db|->Result<_,Error>{
        Ok(db.query_row("SELECT status,client_request_id,payload IS NOT NULL,coalesce(c.chunks_sent,0),(SELECT count(*) FROM iris_reply_outbox WHERE phase='fallback') FROM iris_reply_outbox o LEFT JOIN game_reply_chunk_cursor c ON c.reply_id=o.id WHERE phase='reply' AND ordinal=0",
        [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?)
    }).await.unwrap()
}

#[tokio::test]
async fn accepted_chunks_resume_with_the_same_thread_and_their_own_ids() {
    let text = format!("{}\n나\n{}", "가".repeat(499), "다".repeat(501));
    let (_temp, publisher) =
        setup_reply(vec![Reply::Text(text), Reply::Text("추가 안내".into())]).await;
    for (part, expected) in ["가".repeat(499), "나".into(), "다".repeat(500), "다".into()]
        .iter()
        .enumerate()
    {
        let id = if part == 0 {
            BASE.to_owned()
        } else {
            format!("{BASE}:c{part}")
        };
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.room, "room");
                assert_eq!(message.meta.client_request_id.as_deref(), Some(id.as_str()));
                assert_eq!(message.meta.thread_id.as_deref(), Some("100"));
                assert_eq!(message.wire(), ReplyPayload::text(expected, &[]));
                Ok(receipt("text"))
            })
            .await
            .unwrap();
        assert_eq!(
            result,
            if part == 3 {
                Delivery::Accepted
            } else {
                Delivery::Advanced
            }
        );
    }
    assert_eq!(
        inspect(&publisher).await,
        ("accepted".into(), format!("{BASE}:c3"), false, 4, 0)
    );
    let last = publisher
        .deliver_using(async |message| {
            assert_eq!(
                message.meta.client_request_id.as_deref(),
                Some("twentyq:v1:msg:reply:1")
            );
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(last, Delivery::Accepted);
}

#[tokio::test]
async fn unknown_image_followed_by_http_rejection_never_stages_fallback() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    for (i, status) in [503, 400, 429].into_iter().enumerate() {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(BASE));
                assert_eq!(
                    message.wire(),
                    ReplyPayload::image(bytes::Bytes::from_static(b"sample"), None)
                );
                Err(failure(status, ""))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(
            inspect(&publisher).await,
            ("outcome_unknown".into(), BASE.into(), true, 0, 0)
        );
        assert_eq!(
            publisher.deliver_using(async |_| panic!()).await.unwrap(),
            Delivery::Idle
        );
        advance(&publisher, 30_000 << i);
    }
    advance(&publisher, 518_400_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::ManualReview
    );
    assert_eq!(
        inspect(&publisher).await,
        ("manual_review".into(), BASE.into(), true, 0, 0)
    );
}

#[tokio::test]
async fn known_rejection_enqueues_a_fallback_and_success_does_not() {
    for (accepted, status, expected) in [(true, Delivery::Accepted, 0), (false, Delivery::Dead, 1)]
    {
        let (_temp, publisher) = setup_reply(vec![help()]).await;
        let result = publisher
            .deliver_using(async |_| image_outcome(accepted))
            .await
            .unwrap();
        assert_eq!(result, status);
        let (_, _, payload, _, fallbacks) = inspect(&publisher).await;
        assert!(!payload);
        assert_eq!(fallbacks, expected);
        let next = publisher
            .deliver_using(async |message| {
                assert!(!accepted);
                assert_eq!(
                    message.meta.client_request_id.as_deref(),
                    Some("twentyq:v1:msg:fallback:0")
                );
                assert_eq!(message.wire(), ReplyPayload::text("도움말입니다.", &[]));
                Ok(receipt("text"))
            })
            .await
            .unwrap();
        assert_eq!(
            next,
            if accepted {
                Delivery::Idle
            } else {
                Delivery::Accepted
            }
        );
    }
}

#[tokio::test]
async fn only_confirmed_pre_handoff_conflicts_allow_a_new_generation() {
    let (_temp, publisher) = setup_reply(vec![Reply::Text("결과".into())]).await;
    for id in [BASE, &format!("{BASE}:r1")] {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(id));
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Retry);
    }
    for (code, status) in [
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_ALREADY_EXISTS,
            Delivery::Unknown,
        ),
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_OUTCOME_UNKNOWN,
            Delivery::Unknown,
        ),
        (
            sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            Delivery::ManualReview,
        ),
    ] {
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id, Some(format!("{BASE}:r2")));
                Err(failure(409, code))
            })
            .await
            .unwrap();
        assert_eq!(result, status);
        advance(&publisher, 900_000);
    }
}

#[tokio::test]
async fn stale_settlement_rolls_back_both_cursor_and_fallback() {
    for accepted in [true, false] {
        let (_temp, publisher) = setup_reply(vec![help()]).await;
        let result = publisher
            .deliver_using(async |_| {
                advance(&publisher, 60_000);
                image_outcome(accepted)
            })
            .await;
        assert!(matches!(result, Err(Error::Fenced)));
        assert_eq!(
            inspect(&publisher).await,
            ("submitting".into(), BASE.into(), true, 0, 0)
        );
        let result = publisher
            .deliver_using(async |message| {
                assert_eq!(message.meta.client_request_id.as_deref(), Some(BASE));
                Err(failure(400, ""))
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(inspect(&publisher).await.4, 0);
    }
}

#[tokio::test]
async fn a_legacy_id_changed_payload_or_wrong_room_is_never_sent() {
    for change in [
        "UPDATE iris_reply_outbox SET client_request_id='valid-legacy-id',status='outcome_unknown',first_attempt_at=created_at",
        "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.text','변조')",
        "UPDATE iris_reply_outbox SET room_id='other-room'",
        "UPDATE iris_reply_outbox SET payload=json_set(payload,'$.unexpected','wrong')",
    ] {
        let (_temp, publisher) = setup_reply(vec![Reply::Text("원본".into())]).await;
        publisher
            .store
            .write(Priority::Normal, move |tx, _| {
                tx.execute(change, [])?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            publisher.deliver_using(async |_| panic!()).await.unwrap(),
            Delivery::ManualReview
        );
        let (status, _, payload, cursor, failures) = inspect(&publisher).await;
        assert_eq!(
            (status, payload, cursor, failures),
            ("manual_review".to_owned(), true, 0, 0)
        );
    }
}

#[tokio::test]
async fn mismatched_receipts_and_timeouts_preserve_the_pending_id() {
    let (_temp, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.timeout = Duration::from_millis(10);
    for i in 0..4 {
        let result = publisher
            .deliver_using(async |_| {
                let mut response = receipt("image");
                match i {
                    0 => response.request_id.clear(),
                    1 => response.room = "other".into(),
                    2 => response.kind = "text".into(),
                    _ => std::future::pending::<()>().await,
                }
                Ok(response)
            })
            .await
            .unwrap();
        assert_eq!(result, Delivery::Unknown);
        assert_eq!(
            inspect(&publisher).await,
            ("outcome_unknown".into(), BASE.into(), true, 0, 0)
        );
        advance(&publisher, 900_000);
    }
    let result = publisher
        .deliver_using(async |_| Ok(receipt("image")))
        .await
        .unwrap();
    assert_eq!(result, Delivery::Accepted);
}

#[tokio::test]
async fn minimum_backoff_includes_iris_retry_after_and_budget_exhaustion_is_terminal() {
    let (_temp, mut publisher) = setup_reply(vec![help()]).await;
    publisher.policy.max_attempts = 2u32.try_into().unwrap();
    let rejected = async |_: Request| {
        Err(sdk::Error::http(
            HttpError::new(429, "https://example.org", "")
                .with_retry_after(Some(Duration::from_secs(75))),
        ))
    };
    assert_eq!(
        publisher.deliver_using(rejected).await.unwrap(),
        Delivery::Retry
    );
    advance(&publisher, 74_999);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
    advance(&publisher, 1);
    assert_eq!(
        publisher.deliver_using(rejected).await.unwrap(),
        Delivery::Dead
    );
    assert_eq!(inspect(&publisher).await.4, 1);
}

#[tokio::test]
async fn imported_game_only_resends_the_uncertain_chunk_with_the_original_identity() {
    let (_temp, store) = crate::store::tests::imported().await;
    let publisher = Publisher::new(store, policy()).unwrap();
    let outcome = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("남은 답변", &[]));
            assert_eq!(
                msg.meta.client_request_id.as_deref(),
                Some("twentyq:v1:legacy:reply:0:c1")
            );
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(outcome, Delivery::Accepted);
    assert_eq!(inspect(&publisher).await.3, 2);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
}

#[tokio::test]
async fn retry_after_on_unknown_delivery_preserves_both_delay_and_request_identity() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    let first = publisher
        .deliver_using(async |_| {
            Err(sdk::Error::http(
                HttpError::new(503, "https://example.org", "")
                    .with_retry_after(Some(Duration::from_secs(120))),
            ))
        })
        .await
        .unwrap();
    assert_eq!(first, Delivery::Unknown);
    advance(&publisher, 119_999);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
    advance(&publisher, 1);
    let second = publisher
        .deliver_using(async |_| {
            Err(sdk::Error::http(
                HttpError::new(429, "https://example.org", "")
                    .with_retry_after(Some(Duration::from_secs(120))),
            ))
        })
        .await
        .unwrap();
    assert_eq!(second, Delivery::Unknown);
    advance(&publisher, 119_999);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
    advance(&publisher, 1);
    let last = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.meta.client_request_id.as_deref(), Some(BASE));
            Ok(receipt("image"))
        })
        .await
        .unwrap();
    assert_eq!(last, Delivery::Accepted);
}

#[tokio::test]
async fn a_crash_before_review_cannot_manufacture_an_uncertain_first_attempt_time() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute(
                "UPDATE iris_reply_outbox SET status='outcome_unknown',first_attempt_at=NULL",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let lost = publisher.claim(None).await.unwrap().unwrap();
    assert_eq!(lost.first, None);
    advance(&publisher, 60_000);
    let result = publisher.deliver_using(async |_| panic!()).await.unwrap();
    assert_eq!(result, Delivery::ManualReview);
}

#[tokio::test]
async fn uncertain_image_conflict_preserves_payload_without_a_new_dispatch() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    let unknown = publisher
        .deliver_using(async |_| Err(failure(503, "")))
        .await
        .unwrap();
    assert_eq!(unknown, Delivery::Unknown);
    advance(&publisher, 30_000);
    let outcome = publisher
        .deliver_using(async |_| {
            Err(failure(
                409,
                sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_PAYLOAD_MISMATCH,
            ))
        })
        .await
        .unwrap();
    assert_eq!(outcome, Delivery::ManualReview);
    assert_eq!(
        inspect(&publisher).await,
        ("manual_review".into(), BASE.into(), true, 0, 0)
    );
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
}

#[tokio::test]
async fn exhausted_pre_handoff_generations_are_terminal() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    for (suffix, expected) in [
        ("", Delivery::Retry),
        (":r1", Delivery::Retry),
        (":r2", Delivery::Dead),
    ] {
        let outcome = publisher
            .deliver_using(async |msg| {
                assert_eq!(msg.meta.client_request_id, Some(format!("{BASE}{suffix}")));
                Err(failure(409, sdk::HTTP_ERROR_CODE_CLIENT_REQUEST_ID_FAILED))
            })
            .await
            .unwrap();
        assert_eq!(outcome, expected);
    }
    advance(&publisher, 240_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
    assert_eq!(inspect(&publisher).await.4, 0);
}

#[tokio::test]
async fn an_expired_image_cannot_refresh_its_lifetime_using_the_text_fallback() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    advance(&publisher, 604_800_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
    assert_eq!(inspect(&publisher).await.4, 0);
}

#[tokio::test]
async fn fallback_inherits_the_original_deadline() {
    let (_temp, publisher) = setup_reply(vec![help()]).await;
    advance(&publisher, 604_740_000);
    let result = publisher
        .deliver_using(async |_| image_outcome(false))
        .await
        .unwrap();
    assert_eq!(result, Delivery::Dead);
    assert_eq!(inspect(&publisher).await.4, 1);
    advance(&publisher, 15_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
}

#[tokio::test]
async fn accepted_answer_supersedes_backed_off_waiting_notice() {
    for (status, expected) in [(429, Delivery::Retry), (503, Delivery::Unknown)] {
        check_superseded(status, expected).await;
    }
}

async fn check_superseded(status: u16, expected: Delivery) {
    let (_temp, publisher) = setup_reply(vec![
        Reply::Waiting("대기".into()),
        Reply::Text("정답".into()),
    ])
    .await;
    let first = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("대기", &[]));
            Err(failure(status, ""))
        })
        .await
        .unwrap();
    assert_eq!(first, expected);
    settle_superseding_answer(&publisher).await;
}

async fn settle_superseding_answer(publisher: &Publisher) {
    let answer = publisher
        .deliver_using(async |msg| {
            assert_eq!(msg.wire(), ReplyPayload::text("정답", &[]));
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert_eq!(answer, Delivery::Accepted);
    advance(publisher, 30_000);
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Dead
    );
    assert_eq!(
        publisher.deliver_using(async |_| panic!()).await.unwrap(),
        Delivery::Idle
    );
}

fn sweep(remaining: u32) -> Sweep {
    Sweep {
        remaining,
        end: tokio::time::Instant::now() + Duration::from_secs(10),
        stop: tokio_util::sync::CancellationToken::new(),
    }
}

#[tokio::test]
async fn sweep_commits_each_thread_chunk_before_the_next_send_and_honors_its_limit() {
    let (_dir, publisher) = setup_reply(vec![
        Reply::Text("가".repeat(501)),
        Reply::Text("끝".into()),
    ])
    .await;
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let send = async |request: Request| {
        let index = calls.fetch_add(1, Ordering::Relaxed);
        let expected = [BASE, "twentyq:v1:msg:reply:0:c1", "twentyq:v1:msg:reply:1"];
        assert_eq!(
            request.meta.client_request_id.as_deref(),
            Some(expected[index])
        );
        assert_eq!(request.meta.thread_id.as_deref(), Some("100"));
        Ok(receipt("text"))
    };
    assert!(!publisher.sweep_using(sweep(2), send).await.unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(inspect(&publisher).await.3, 2);
    assert!(publisher.sweep_using(sweep(2), send).await.unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[tokio::test]
async fn cancellation_at_ack_does_not_lease_an_unsent_reply() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("첫째".into()), Reply::Text("둘째".into())]).await;
    let step = sweep(3);
    let cancel = step.stop.clone();
    let sent = publisher
        .sweep_using(step, async |_| {
            cancel.cancel();
            Ok(receipt("text"))
        })
        .await
        .unwrap();
    assert!(!sent);
    let next = publisher.claim(None).await.unwrap().unwrap();
    assert_eq!(next.ordinal, 1);
    assert_eq!(next.number, 1);
    assert!(!next.uncertain);
}

#[tokio::test]
async fn failure_to_claim_the_next_reply_keeps_the_previous_receipt() {
    let (_dir, publisher) =
        setup_reply(vec![Reply::Text("첫째".into()), Reply::Text("둘째".into())]).await;
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch(
                "CREATE TEMP TRIGGER block_second BEFORE UPDATE ON iris_reply_outbox
            WHEN NEW.ordinal = 1 AND NEW.status = 'submitting'
            BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let result = publisher
        .sweep_using(sweep(2), async |_| Ok(receipt("text")))
        .await;
    assert!(matches!(result, Err(Error::Sql(_))));
    let (status, _, _, chunks, _) = inspect(&publisher).await;
    assert_eq!(status, "accepted");
    assert_eq!(chunks, 1);
    publisher
        .store
        .write(Priority::Normal, |tx, _| {
            tx.execute_batch("DROP TRIGGER block_second")?;
            Ok(())
        })
        .await
        .unwrap();
    let next = publisher.claim(None).await.unwrap().unwrap();
    assert_eq!(next.ordinal, 1);
    assert_eq!(next.number, 1);
    assert!(!next.uncertain);
}

#[tokio::test]
async fn exhausted_retry_without_a_delay_settles_and_only_images_get_fallbacks() {
    for (reply, delay, fallbacks) in [
        (Reply::Text("내용".into()), None, 0),
        (help(), None, 1),
        (help(), Some(Duration::ZERO), 1),
    ] {
        let (_dir, mut publisher) = setup_reply(vec![reply]).await;
        publisher.policy.max_attempts = 1u32.try_into().unwrap();
        let outcome = publisher
            .deliver_using(async |_| {
                Err(sdk::Error::http(
                    HttpError::new(429, "https://example.org", "").with_retry_after(delay),
                ))
            })
            .await
            .unwrap();
        assert_eq!(outcome, Delivery::Dead);
        assert_eq!(inspect(&publisher).await.4, fallbacks);
        let next = publisher
            .deliver_using(async |_| Ok(receipt("text")))
            .await
            .unwrap();
        assert_eq!(
            next,
            if fallbacks == 1 {
                Delivery::Accepted
            } else {
                Delivery::Idle
            }
        );
    }
}

#[tokio::test]
async fn a_sweep_cancelled_while_the_writer_is_busy_never_claims_or_sends() {
    let (_dir, publisher) = setup_reply(vec![help()]).await;
    let step = sweep(2);
    let cancel = step.stop.clone();
    let (ready, entered) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let blocker = publisher.store.write(Priority::High, move |_, _| {
        ready.send(()).unwrap();
        resume.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(())
    });
    let test = async {
        entered.await.unwrap();
        let pending = publisher.sweep_using(step, async |_| panic!());
        tokio::pin!(pending);
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(
                pending.as_mut().poll(cx).is_pending()
            ))
            .await
        );
        cancel.cancel();
        release.send(()).unwrap();
        assert!(!pending.await.unwrap());
    };
    let (result, ()) = tokio::join!(blocker, test);
    result.unwrap();
    let first = publisher.claim(None).await.unwrap().unwrap();
    assert_eq!(first.number, 1);
    assert!(!first.uncertain);
}
