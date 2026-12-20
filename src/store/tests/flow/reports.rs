use super::*;

#[tokio::test]
async fn legacy_total_includes_games_without_categories_after_a_new_completion() {
    let (_dir, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    store.test_execute("INSERT INTO user_stats(id,chat_id,user_id,total_games_started,total_games_completed,created_at,updated_at)
        VALUES('old', 'room', 'u1', 10, 10, 1, 1)").await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    local(&store, &game, ("end", "/스자 포기"), "u1").await;
    local(&store, &game, ("summary", "/스자 전적"), "u1").await;
    let text = reply(&store, "summary", "reply").await;
    assert!(text.contains("총 11판"), "{text}");
    assert!(text.contains("(1판)"), "{text}");
}

#[tokio::test]
async fn room_leaders_keep_latest_names_stable_ties_and_all_participants() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    store.test_execute(
        "WITH rounds(session,room,players,stamp) AS (VALUES
            ('first','room',12,1800000000000), ('second','room',1,1800000000000),
            ('older','room',1,1799999999999), ('future','room',1,1800000000001),
            ('other','other',1,1800000000000))
         INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,hint_count,completed_at,created_at)
         SELECT session,room,'food','사과','CORRECT',players,0,0,stamp,stamp FROM rounds;
         WITH RECURSIVE users(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM users WHERE i<12)
         INSERT INTO game_logs(chat_id,user_id,sender,category,question_count,hint_count,wrong_guess_count,result,completed_at,created_at,session_id)
         SELECT 'room','u'||i,format('참가자%02d',12-i),'food',0,0,0,'CORRECT',1800000000000,1800000000000,'first'
         FROM users;
         INSERT INTO game_logs(chat_id,user_id,sender,category,question_count,hint_count,wrong_guess_count,result,completed_at,created_at,session_id)
         SELECT chat_id,'u12',iif(session_id='second','최신','제외'),'food',0,0,0,'CORRECT',completed_at,created_at,session_id
         FROM game_sessions WHERE session_id<>'first' ORDER BY id",
    ).await;
    let report = store
        .room_stats("room", crate::command::Period::All)
        .await
        .unwrap();
    assert_eq!(
        (report.games, report.correct, report.participants),
        (3, 3, 12)
    );
    assert_eq!(report.players.len(), 10);
    assert_eq!(
        (report.players[0].sender.as_str(), report.players[0].games),
        ("최신", 3)
    );
    for (index, player) in report.players[1..].iter().enumerate() {
        assert_eq!(player.games, 1);
        assert_eq!(player.sender, format!("참가자{:02}", index + 1));
    }
}

#[tokio::test]
async fn a_completed_game_is_visible_in_the_same_millisecond() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    local(&store, &game, ("end", "/스자 포기"), "u1").await;
    for (id, period) in [("day", "일간"), ("week", "주간"), ("month", "월간")] {
        local(
            &store,
            &game,
            (id, &format!("/스자 전적 룸 {period}")),
            "u1",
        )
        .await;
        let text = reply(&store, id, "reply").await;
        assert!(text.contains("총 1판 | 참여자 1명"), "{text}");
    }
}

#[tokio::test]
async fn completion_does_not_overwrite_a_more_recent_nickname_from_another_thread() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[("ADMIN_USER_IDS", "admin")]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    store
        .test_execute(
            "INSERT INTO user_nickname_map(chat_id,user_id,last_sender,last_seen_at,created_at)
        VALUES('room', 'u1', '새이름', 1800000000001, 1800000000001)",
        )
        .await;
    store.advance_replay_clock();
    local(&store, &game, ("force", "/스자 관리자 강제종료"), "admin").await;
    local(&store, &game, ("who", "/스자 전적 새이름"), "admin").await;
    let text = reply(&store, "who", "reply").await;
    assert!(text.contains("새이름님의 전적 - 총 1판"), "{text}");
    local(&store, &game, ("ranking", "/스자 전적 룸"), "reader").await;
    let text = reply(&store, "ranking", "reply").await;
    assert!(text.contains("새이름: 1판"), "{text}");
}

#[tokio::test]
async fn nickname_lookup_skips_players_left_behind_by_an_expired_session() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    store.test_execute("UPDATE game_runtime_sessions SET expires_at=1800000000001;
        INSERT INTO user_nickname_map(chat_id,user_id,last_sender,last_seen_at,created_at)
            VALUES('room','u2','닉네임-u1',1800000000002,1800000000002);
        INSERT INTO user_stats(id,chat_id,user_id,total_games_started,total_games_completed,created_at,updated_at)
            VALUES('new','room','u2',7,7,1,1)").await;
    store.advance_replay_clock();
    local(&store, &game, ("who", "/스자 전적 닉네임-u1"), "admin").await;
    let text = reply(&store, "who", "reply").await;
    assert!(text.contains("총 7판"), "{text}");
}

#[tokio::test]
async fn visible_wrong_guesses_are_bounded_but_statistics_keep_the_full_count() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    store.test_execute("WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 12)
        INSERT INTO game_runtime_wrong_guesses
        SELECT 'twentyq','roomthread:v1:cm9vbQ:MTAw','u1',format('후보%02d',i),1800000020000,1800000000000 FROM ids").await;
    let round = store
        .round(SCOPE.into(), "u1".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        round.wrong.recent,
        (3..=12).map(|i| format!("후보{i:02}")).collect::<Vec<_>>()
    );
    local(&store, &game, ("status", "/스자 현황"), "u1").await;
    let text = reply(&store, "status", "reply").await;
    for output in [
        text,
        crate::message_templates::sample()
            .round(&round)
            .resume()
            .unwrap(),
        crate::message_templates::sample()
            .round(&round)
            .success()
            .unwrap(),
    ] {
        assert!(output.contains("후보12 외 2개"), "{output}");
        assert!(!output.contains("후보01") && !output.contains("후보02"));
    }
    local(&store, &game, ("end", "/스자 포기"), "u1").await;
    store
        .db
        .read(|db| -> Result<(), Error> {
            let wrong: i64 = db.query_one(
                "SELECT total_wrong_guesses FROM user_stats WHERE user_id='u1'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(wrong, 12);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_chain_without_a_sender_keeps_the_original_nickname() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, listener) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    let mut event = message("chain", "/스자 if 살아있나요, 동물인가요");
    event["userId"] = "u1".into();
    event["threadId"] = "100".into();
    event.as_object_mut().unwrap().remove("sender");
    assert_eq!(
        handler(&store).handle(signed(&event, "chain")).await,
        StatusCode::OK
    );
    mark_legacy(&store, "chain").await;
    evaluate(&game, listener, &property("yes", 0.95), false).await;
    store.advance_replay_clock();
    let (second, listener) = bot(&store, &[]).await;
    evaluate(&second, listener, &property("yes", 0.95), true).await;
    let round = store
        .round(SCOPE.into(), "u1".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(round.players["u1"], "닉네임-u1");
}

#[tokio::test]
async fn nickname_order_tracks_arrival_even_if_a_question_settles_late() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    admit(&store, "win", "/스자 정답 테스트정답", "u1").await;
    store
        .test_execute(
            "UPDATE game_runtime_sessions SET secret=json_set(secret,'$.target','테스트정답');
        INSERT INTO user_nickname_map(chat_id,user_id,last_sender,last_seen_at,created_at)
        VALUES('room','u1','다른스레드',1800000000001,1800000000001)",
        )
        .await;
    store.advance_replay_clock();
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Completed
    );
    local(&store, &game, ("find", "/스자 전적 다른스레드"), "u2").await;
    assert!(reply(&store, "find", "reply").await.contains("총 1판"));
}

#[tokio::test]
async fn a_chain_keeps_the_nickname_timestamp_of_the_original_message() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, listener) = bot(&store, &[]).await;
    local(&store, &game, ("start", "/스자 시작 생물"), "u1").await;
    admit_legacy(
        &store,
        "chain",
        "/스자 if 동물인가요, 정답 테스트정답",
        "u1",
    )
    .await;
    store
        .test_execute(
            "UPDATE game_runtime_sessions SET secret=json_set(secret,'$.target','테스트정답');
         INSERT INTO user_nickname_map(chat_id,user_id,last_sender,last_seen_at,created_at)
         VALUES('room','u1','새이름',1800000000001,1800000000001)",
        )
        .await;
    store.advance_replay_clock();
    evaluate(&game, listener, &property("yes", 0.95), false).await;
    assert_eq!(
        game.pending_once(SCOPE, budget()).await.unwrap(),
        Progress::Completed
    );
    local(&store, &game, ("who", "/스자 전적 새이름"), "u2").await;
    let text = reply(&store, "who", "reply").await;
    assert!(text.contains("새이름님의 전적 - 총 1판"), "{text}");
    local(&store, &game, ("ranking", "/스자 전적 룸"), "reader").await;
    let text = reply(&store, "ranking", "reply").await;
    assert!(text.contains("새이름: 1판"), "{text}");
}

#[tokio::test]
async fn room_rank_uses_session_time_and_an_anonymous_label_for_missing_names() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let (game, _) = bot(&store, &[]).await;
    store
        .test_execute(
            "INSERT INTO game_sessions VALUES
         (1,'at','room','food','배','SURRENDER',1,1,0,1800000000000,1800000000000),
         (2,'after','room','food','감','CORRECT',1,1,0,1800000000001,1800000000001);
         INSERT INTO game_logs VALUES
         (1,'room','at','   ','food',1,0,0,'SURRENDER','배',1800000000001,1800000000000,'at'),
         (2,'room','after','미래','food',1,0,0,'CORRECT','감',1800000000000,1800000000000,'after')",
        )
        .await;
    local(&store, &game, ("ranking", "/스자 전적 룸"), "u").await;
    let text = reply(&store, "ranking", "reply").await;
    assert!(!text.contains("미래"), "{text}");
    let anonymous = crate::message_templates::sample().fixed("user.anonymous");
    assert!(text.contains(&format!("{anonymous}: 1판")), "{text}");
}

#[tokio::test]
async fn unreadable_nicknames_do_not_stop_the_next_command() {
    let (_dir, store) = setup().await;
    let (game, _) = bot(&store, &[]).await;
    local(&store, &game, ("begin", "/스자 시작 생물"), "a").await;
    local(&store, &game, ("end", "/스자 포기"), "a").await;
    store
        .test_execute("UPDATE user_nickname_map SET last_sender=CAST(x'80' AS TEXT)")
        .await;
    admit(&store, "bad", "/스자 전적 룸", "a").await;
    assert_eq!(
        game.inbox_once(budget()).await.unwrap(),
        Progress::Quarantined
    );
    local(&store, &game, ("next", "/스자 모델"), "b").await;
}

#[tokio::test]
async fn yearly_retention_keeps_logs_until_the_session_falls_out_of_the_window() {
    let (_dir, store) = setup().await;
    store.clock.millis.store(NOW, Ordering::Relaxed);
    let boundary = crate::store::cleanup::year_ago(NOW).unwrap();
    store.write(sqlitedb::Priority::Normal,move |tx,_|{
        tx.execute("INSERT INTO game_sessions VALUES(1,'edge','room','food','배','SURRENDER',1,1,0,?1,?1)",[boundary])?;
        tx.execute("INSERT INTO game_logs VALUES(1,'room','a','이름','food',1,0,0,'SURRENDER','배',?1-1,?1-1,'edge')",[boundary])?;
        Ok(())
    }).await.unwrap();
    for _ in 0..2 {
        let report = store
            .room_stats("room", crate::command::Period::All)
            .await
            .unwrap();
        assert_eq!((report.games, report.participants), (1, 1));
        let Some(crate::store::api::View::Summary(summary)) =
            store.view(crate::store::api::Read::Summary).await.unwrap()
        else {
            panic!()
        };
        assert_eq!((summary.games_played, summary.participants), (1, 1));
        assert_eq!(store.retain_statistics().await.unwrap().deleted, 0);
    }
    store.advance_replay_clock();
    assert_eq!(store.retain_statistics().await.unwrap().deleted, 2);
}
