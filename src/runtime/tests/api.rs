use super::*;
use tempfile::TempDir;

const API: &str = "synthetic-public";
const ADMIN: &str = "synthetic-admin";

async fn setup() -> (TempDir, Arc<Service>) {
    let (dir, store) = store::tests::imported().await;
    service_for(dir, store).await
}

async fn service_for(dir: TempDir, store: Arc<Store>) -> (TempDir, Arc<Service>) {
    tls::certificate(dir.path());
    let env = settings(dir.path(), "127.0.0.1:1".parse().unwrap());
    let cfg = Config::load(&env).unwrap();
    let templates = install_templates(&cfg.database).await;
    let (decisions, _) = local_client().await;
    let vertex = Vertex::new(
        &env,
        google_cloud_auth::credentials::anonymous::Builder::new().build(),
    )
    .unwrap();
    (
        dir,
        Service::new(
            &env,
            cfg,
            Stores {
                game: store,
                templates,
            },
            Models { decisions, vertex },
        )
        .unwrap(),
    )
}

struct Call<'a> {
    service: &'a Arc<Service>,
    method: &'a str,
    path: &'a str,
    key: &'a str,
}

const fn request<'a>(
    service: &'a Arc<Service>,
    method: &'a str,
    path: &'a str,
    key: &'a str,
) -> Call<'a> {
    Call {
        service,
        method,
        path,
        key,
    }
}

impl Call<'_> {
    async fn send(self, data: &str, headers: &[(&str, &str)], status: u16) -> Value {
        let Self {
            service,
            method,
            path,
            key,
        } = self;
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("x-api-key", key);
        for (name, value) in headers {
            builder = builder.header(*name, value.as_bytes());
        }
        let request = builder
            .body(Full::new(Bytes::copy_from_slice(data.as_bytes())))
            .unwrap();
        let response = Arc::clone(service)
            .api(request, "127.0.0.1".parse().unwrap())
            .await;
        assert_eq!(response.status().as_u16(), status, "{method} {path}");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }
}

async fn admin(service: &Arc<Service>, path: &str) -> Value {
    request(service, "GET", path, ADMIN)
        .send("", &[], 200)
        .await
}

#[tokio::test]
async fn external_h3_cannot_read_admin_sessions_even_with_a_valid_key() {
    let (_dir, mut service) = setup().await;
    let env = Env::from_pairs([("TWENTYQ_API_KEY", API), ("ADMIN_API_KEY", ADMIN)]);
    Arc::get_mut(&mut service).unwrap().api = super::super::api::Api::load(&env, false).unwrap();
    for (version, expected) in [
        (http::Version::HTTP_3, StatusCode::NOT_FOUND),
        (http::Version::HTTP_11, StatusCode::OK),
    ] {
        let request = Request::get("/admin/sessions")
            .version(version)
            .header("x-api-key", ADMIN)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = Arc::clone(&service)
            .api(request, "127.0.0.1".parse().unwrap())
            .await;
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn public_status_counts_distinct_omitted_guesses_and_keeps_the_error_contract() {
    let (_dir, service) = setup().await;
    let route = "/api/twentyq/riddles";
    let absent = request(&service, "GET", route, API)
        .send("", &[("x-session-id", "no-game")], 404)
        .await;
    assert_eq!(absent, json!({"error":"session_not_found"}));
    service
        .store
        .test_execute(
            "WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<11)
         INSERT INTO game_runtime_wrong_guesses
         SELECT 'twentyq','room','u2',format('보기%02d',i),4083955200000,1794395534000 FROM ids;
         INSERT INTO game_runtime_wrong_guesses VALUES
         ('twentyq','room','u3','보기11',4083955200000,1794395534000),
         ('twentyq','room','u1','만료',1,0)",
        )
        .await;
    let data = request(&service, "GET", route, API)
        .send("", &[("x-session-id", "room")], 200)
        .await;
    let status = data["status"].as_str().unwrap();
    assert!(status.contains("보기11 외 2개"), "{status}");
    assert!(!status.contains("보기01") && !status.contains("만료"));
    assert!(status.contains("야행성입니다"));
    assert_eq!(data, json!({"status":status}));
}

#[tokio::test]
async fn external_h3_admin_requires_explicit_opt_in_and_strong_key() {
    let (_dir, mut service) = setup().await;
    let strong = "synthetic-admin-key-with-at-least-32-bytes";
    for invalid in [
        Env::from_pairs([
            ("TWENTYQ_API_KEY", API),
            ("ADMIN_API_KEY", ADMIN),
            ("TWENTYQ_ADMIN_H3_ENABLED", "true"),
        ]),
        Env::from_pairs([
            ("TWENTYQ_API_KEY", API),
            (
                "ADMIN_API_KEY",
                "synthetic admin key with spaces and 32 bytes",
            ),
            ("TWENTYQ_ADMIN_H3_ENABLED", "true"),
        ]),
        Env::from_pairs([
            ("TWENTYQ_API_KEY", API),
            ("ADMIN_AUTH_ENABLED", "false"),
            ("ADMIN_AUTH_DISABLED_EXPLICITLY", "true"),
            ("TWENTYQ_ADMIN_H3_ENABLED", "true"),
        ]),
    ] {
        assert!(super::super::api::Api::load(&invalid, false).is_err());
        assert!(super::super::api::Api::load(&invalid, true).is_err());
    }
    let valid = Env::from_pairs([
        ("TWENTYQ_API_KEY", API),
        ("ADMIN_API_KEY", strong),
        ("TWENTYQ_ADMIN_H3_ENABLED", "true"),
    ]);
    Arc::get_mut(&mut service).unwrap().api = super::super::api::Api::load(&valid, false).unwrap();
    for (path, key, expected) in [
        ("/admin/ready", strong, StatusCode::OK),
        ("/admin/sessions", strong, StatusCode::OK),
        ("/admin/sessions", API, StatusCode::UNAUTHORIZED),
    ] {
        let request = Request::get(path)
            .version(http::Version::HTTP_3)
            .header("x-api-key", key)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let response = Arc::clone(&service)
            .api(request, "198.51.100.10".parse().unwrap())
            .await;
        assert_eq!(response.status(), expected, "{path}");
    }
}

#[tokio::test]
async fn public_reads_are_scoped_to_the_principal_and_never_register_spectators() {
    let (_dir, service) = setup().await;
    let route = "/api/twentyq/riddles";
    for value in ["", "data:unknown", "..", "x/y", "x;y", &"x".repeat(1025)] {
        let response = request(&service, "GET", route, API)
            .send("", &[("x-session-id", value)], 400)
            .await;
        assert_eq!(response, json!({"error":"invalid_request"}));
    }
    let snapshot = request(&service, "GET", route, API)
        .send("", &[("x-session-id", "room")], 200)
        .await;
    assert!(
        snapshot["status"]
            .as_str()
            .unwrap()
            .contains("야행성입니다")
    );
    assert!(!snapshot.to_string().contains("고양이"));
    for (path, expected) in [
        (route, 405),
        ("/api/twentyq/riddles/hints", 404),
        ("/api/twentyq/riddles/answers", 404),
    ] {
        request(&service, "POST", path, API)
            .send("", &[], expected)
            .await;
    }
}

#[tokio::test]
async fn full_length_rooms_and_threads_survive_listing_public_lookup_and_reset() {
    let (_dir, service) = setup().await;
    service.store.test_execute("WITH parts(raw) AS (SELECT replace(hex(zeroblob(128)), '0', '𐐀')),
        keys(id) AS (SELECT 'roomthread:v2:1024:' || raw || ':' || raw FROM parts
          UNION ALL SELECT 'roomthread:v2:239:roomthread:' || replace(hex(zeroblob(38)), '0', '방') || ':')
        INSERT INTO game_runtime_sessions SELECT game, id, secret, expires_at, created_at, updated_at FROM game_runtime_sessions CROSS JOIN keys WHERE chat_id='room'").await;
    let field = "𐐀".repeat(256);
    let keys = [
        format!("roomthread:v2:1024:{field}:{field}"),
        format!("roomthread:v2:239:roomthread:{}:", "방".repeat(76)),
    ];
    let list = admin(&service, "/admin/sessions").await;
    let sessions = list["sessions"].as_array().unwrap();
    assert!(sessions.iter().any(|row| row["chatId"] == "room"));
    for key in keys {
        assert!(sessions.iter().any(|row| row["chatId"] == key));
        request(&service, "GET", "/api/twentyq/riddles", API)
            .send("", &[("x-session-id", &key)], 200)
            .await;
        let escaped =
            percent_encoding::utf8_percent_encode(&key, percent_encoding::NON_ALPHANUMERIC);
        let path = format!("/admin/sessions/{escaped}");
        assert_eq!(admin(&service, &path).await["chatId"], key);
        assert_eq!(
            request(&service, "DELETE", &path, ADMIN)
                .send("", &[], 200)
                .await["deleted"],
            true
        );
        request(&service, "GET", &path, ADMIN)
            .send("", &[], 404)
            .await;
    }
    assert_eq!(
        admin(&service, "/admin/sessions/room").await["target"],
        "고양이"
    );
}

#[tokio::test]
async fn unaddressable_scopes_do_not_reach_admin_reset() {
    let (_dir, service) = setup().await;
    let too_long = format!("roomthread:v2:2:42:{}", "x".repeat(257));
    request(
        &service,
        "DELETE",
        &format!("/admin/sessions/{too_long}"),
        ADMIN,
    )
    .send("", &[], 400)
    .await;
    request(
        &service,
        "DELETE",
        "/admin/sessions/roomthread:v2:2:42:1%092",
        ADMIN,
    )
    .send("", &[], 404)
    .await;
}

#[tokio::test]
async fn public_status_keeps_utf8_and_delimiters_in_the_exact_session_key() {
    let (_dir, service) = setup().await;
    let route = "/api/twentyq/riddles";
    service.store.test_execute("WITH keys(id) AS (VALUES ('roomthread:v2:3:a/b:100'), ('roomthread:v2:3:방:100'), ('roomthread:v2:5:a%2Fb:100'), ('roomthread:v2:19:roomthread:v2:1:a:b:'), ('방'))
        INSERT INTO game_runtime_sessions SELECT game, id, secret, expires_at, created_at, updated_at FROM game_runtime_sessions CROSS JOIN keys WHERE chat_id='room';
        UPDATE game_runtime_history SET chat_id='roomthread:v2:3:방:100' WHERE chat_id='room';
        UPDATE game_runtime_hint_counts SET chat_id='roomthread:v2:3:방:100' WHERE chat_id='room'").await;
    for key in [
        "roomthread:v2:3:a/b:100",
        "roomthread:v2:3:방:100",
        "roomthread:v2:5:a%2Fb:100",
        "roomthread:v2:19:roomthread:v2:1:a:b:",
        "방",
    ] {
        let result = request(&service, "GET", route, API)
            .send("", &[("x-session-id", key)], 200)
            .await;
        assert_eq!(
            result["status"].as_str().unwrap().contains("야행성입니다"),
            key == "roomthread:v2:3:방:100"
        );
    }
    for key in [
        "roomthread:v1:cm9vbQ:MTAw",
        "roomthread:v2:1:방:100",
        "roomthread:v2:03:방:100",
        "roomthread:v2:3:방:",
        "roomthread:v2:3:방:1\t2",
        "roomthread:v2:3:방:100 ",
    ] {
        request(&service, "GET", route, API)
            .send("", &[("x-session-id", key)], 400)
            .await;
    }
    request(&service, "GET", route, API)
        .send("", &[("x-session-id", "room"), ("x-session-id", "방")], 400)
        .await;
}

#[tokio::test]
async fn personal_statistics_require_a_matching_user_and_do_not_add_players() {
    let (_dir, service) = setup().await;
    let stats = "/api/twentyq/stats/rooms/room/users/u1";
    for user in ["", "observer"] {
        request(&service, "GET", stats, API)
            .send("", &[("x-user-id", user)], 403)
            .await;
    }
    let response = request(&service, "GET", stats, API)
        .send("", &[("x-user-id", "u1")], 200)
        .await;
    assert_eq!(response["totalGamesStarted"], 2);
    assert_eq!(response["totalGamesCompleted"], 1);
    for absent in ["id", "categoryStatsJson", "version", "chatId"] {
        assert!(response.get(absent).is_none());
    }
    request(
        &service,
        "GET",
        "/api/twentyq/stats/rooms/room/users/observer",
        API,
    )
    .send("", &[("x-user-id", "observer")], 404)
    .await;
    assert_eq!(admin(&service, "/admin/users/stats").await["total"], 1);
    assert_eq!(
        service
            .store
            .round("room".into(), "observer".into())
            .await
            .unwrap()
            .unwrap()
            .players
            .len(),
        1
    );
}

#[tokio::test]
async fn historical_admin_views_preserve_field_names_filters_and_order() {
    let (_dir, service) = setup().await;
    for (route, field) in [
        ("/admin/ready", "status"),
        ("/admin/stats", "totalParticipants"),
        ("/admin/stats/categories", "categories"),
        ("/admin/sessions", "sessions"),
        ("/admin/sessions/room", "ttlSeconds"),
        ("/admin/games", "games"),
        ("/admin/games/game-100", "sessionId"),
        ("/admin/leaderboard", "leaderboard"),
        ("/admin/synonyms", "synonyms"),
        ("/admin/nicknames", "nicknames"),
        ("/admin/users/stats", "users"),
        (
            "/admin/users/player%3Av3%3A4%3Aroom%3Au1/stats",
            "categoryStatsJson",
        ),
        ("/admin/audits", "audits"),
        ("/admin/refunds", "refunds"),
    ] {
        let denied = request(&service, "GET", route, API)
            .send("", &[], 401)
            .await;
        assert_eq!(denied["error"], "UNAUTHORIZED");
        assert!(admin(&service, route).await.get(field).is_some(), "{route}");
    }
}

#[tokio::test]
async fn admin_summary_includes_the_upper_boundary_and_excludes_future_records() {
    let (_dir, service) = setup().await;
    service
        .store
        .test_execute(
            "INSERT INTO game_sessions VALUES
         (2,'at','room','food','배','SURRENDER',1,1,0,1794399140000,1794399140000),
         (3,'after','room','food','감','CORRECT',1,1,0,1794399140001,1794399140001);
         INSERT INTO game_logs VALUES
         (2,'room','at','현재','food',1,0,0,'SURRENDER','배',1794399140001,1794399140000,'at'),
         (3,'room','u1','미래','food',1,0,0,'CORRECT','감',1794399140000,1794399140001,'after')",
        )
        .await;
    assert_eq!(
        admin(&service, "/admin/stats").await,
        json!({"status":"ok","totalGamesPlayed":2,"totalGamesCompleted":1,"totalSurrenders":1,"totalParticipants":2,"last24HoursGames":2})
    );
}

#[tokio::test]
async fn admin_reports_keep_historical_totals_filters_and_timestamps() {
    let (_dir, service) = setup().await;
    assert_eq!(
        admin(&service, "/admin/stats").await,
        json!({"status":"ok","totalGamesPlayed":1,"totalGamesCompleted":1,"totalSurrenders":0,"totalParticipants":1,"last24HoursGames":1})
    );
    assert_eq!(
        admin(&service, "/admin/games?chatId=other&limit=800&offset=-9").await,
        json!({"status":"ok","limit":100,"offset":0,"games":[]})
    );
    assert_eq!(
        admin(&service, "/admin/leaderboard").await["leaderboard"][0]["rank"],
        1
    );
    assert_eq!(
        admin(&service, "/admin/games?chatId=room").await["games"][0]["completedAt"],
        "2026-11-11T11:12:13.012Z"
    );
    assert_eq!(
        admin(&service, "/admin/sessions/room").await["target"],
        "고양이"
    );
    for (path, code) in [
        ("/admin/sessions/missing", "SESSION_NOT_FOUND"),
        ("/admin/games/missing", "GAME_NOT_FOUND"),
        ("/admin/users/missing/stats", "USER_STATS_NOT_FOUND"),
    ] {
        assert_eq!(
            request(&service, "GET", path, ADMIN)
                .send("", &[], 404)
                .await["error"],
            code
        );
    }
}

#[tokio::test]
async fn authenticated_changes_validate_the_whole_payload_before_any_write() {
    let (_dir, service) = setup().await;
    let synonyms = "/admin/synonyms";
    let payload = r#"{"canonical":"고양이","aliases":["괭이","냥/이","a%_"]}"#;
    request(&service, "POST", synonyms, API)
        .send(payload, &[], 401)
        .await;
    for (body, status) in [
        ("", 400),
        (r#"{"canonical":"고양이","aliases":["전부취소"," "]}"#, 400),
        (r#"{"canonical":"고양이","aliases":["고양이"]}"#, 400),
        (r#"{"canonical":"고양이","aliases":["가\n나"]}"#, 400),
        (
            r#"{"canonical":"고양이","canonical":"감","aliases":["전부취소"]}"#,
            400,
        ),
        (r#"{"canonical":"고양이","aliases":["전부취소"]}{}"#, 400),
        (&"x".repeat(1_048_577), 413),
    ] {
        request(&service, "POST", synonyms, ADMIN)
            .send(body, &[], status)
            .await;
    }
    assert_eq!(
        admin(&service, synonyms).await["synonyms"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    request(&service, "POST", synonyms, ADMIN)
        .send(payload, &[], 200)
        .await;
    assert_eq!(
        admin(&service, "/admin/synonyms?q=%25_").await["synonyms"][0]["alias"],
        "a%_"
    );
    for expected in [1, 0] {
        let deleted = request(
            &service,
            "DELETE",
            "/admin/synonyms/%EB%83%A5%2F%EC%9D%B4",
            ADMIN,
        )
        .send("", &[], 200)
        .await;
        assert_eq!(deleted["deleted"], expected);
    }
}

#[tokio::test]
async fn audits_and_refunds_require_valid_requests_and_preserve_their_order() {
    let (_dir, service) = setup().await;
    let audit = "/admin/games/game-100/audit";
    let refund = "/admin/games/game-100/refund";
    request(&service, "POST", audit, ADMIN)
        .send(
            r#"{"questionIndex":0,"verdict":"AI_WRONG","adminUserId":"mod"}"#,
            &[],
            400,
        )
        .await;
    request(&service, "POST", audit, ADMIN)
        .send(
            r#"{"questionIndex":3,"verdict":"AI_WRONG","adminUserId":"mod"}"#,
            &[],
            200,
        )
        .await;
    request(&service, "POST", refund, ADMIN)
        .send(
            r#"{"userId":"u1","adminUserId":"mod","reason":"재검토"}"#,
            &[],
            200,
        )
        .await;
    let audits = admin(&service, "/admin/audits").await;
    assert_eq!(audits["audits"].as_array().unwrap().len(), 2);
    assert_eq!(audits["audits"][0]["question_index"], 3);
    assert_eq!(
        admin(&service, "/admin/refunds").await["refunds"][0]["reason"],
        "재검토"
    );
}

#[tokio::test]
async fn resetting_a_user_keeps_the_room_statistics() {
    let (_dir, service) = setup().await;
    let users = admin(&service, "/admin/users/stats").await;
    assert_eq!(users["users"][0]["id"], "player:v3:4:room:u1");
    let user = "/admin/users/player%3Av3%3A4%3Aroom%3Au1/stats";
    request(&service, "DELETE", user, API)
        .send("", &[], 401)
        .await;
    assert_eq!(
        request(&service, "DELETE", user, ADMIN)
            .send("", &[], 200)
            .await["deleted"],
        1
    );
    assert_eq!(admin(&service, "/admin/users/stats").await["total"], 0);
    assert_eq!(admin(&service, "/admin/stats").await["totalGamesPlayed"], 1);
}

#[tokio::test]
async fn old_stats_ids_round_trip_without_trimming_or_decoding_twice() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("state/game.db");
    Store::create(&db).await.unwrap().close().await.unwrap();
    let users = [
        "u",
        "u ",
        "1\t2",
        "1%092",
        "방:/?#%한글",
        "u\0tail",
        "u\u{3000}",
    ];
    {
        let conn = sqlitedb::rusqlite::Connection::open(&db).unwrap();
        for (n, user) in users.iter().enumerate() {
            conn.execute(
                "INSERT INTO user_stats(id,chat_id,user_id,created_at,updated_at)
                 VALUES (?1,'42',?2,1,2)",
                sqlitedb::rusqlite::params![format!("old-{n}"), user],
            )
            .unwrap();
        }
    }
    let store = Arc::new(Store::open(&db).await.unwrap());
    let (_dir, service) = service_for(dir, store).await;
    let listed = admin(&service, "/admin/users/stats").await;
    let rows = listed["users"].as_array().unwrap();
    assert_eq!(rows.len(), users.len());
    for user in &users[1..] {
        let row = rows.iter().find(|row| row["userId"] == *user).unwrap();
        let id = row["id"].as_str().unwrap();
        let escaped = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
        let path = format!("/admin/users/{escaped}/stats");
        assert_eq!(admin(&service, &path).await["userId"], *user);
        request(&service, "DELETE", &path, API)
            .send("", &[], 401)
            .await;
        for count in [1, 0] {
            let result = request(&service, "DELETE", &path, ADMIN)
                .send("", &[], 200)
                .await;
            assert_eq!(result["deleted"], count);
        }
        request(&service, "GET", &path, ADMIN)
            .send("", &[], 404)
            .await;
    }
    let kept = admin(&service, "/admin/users/stats").await;
    assert_eq!(kept["total"], 1);
    assert_eq!(kept["users"][0]["userId"], "u");
}

#[tokio::test]
async fn active_scope_is_fenced_from_admin_cleanup_and_can_be_cleared_after_settlement() {
    let (_dir, service) = setup().await;
    store::tests::admit_in_room(&service.store, "room", "/스자 현황").await;
    let job = service
        .store
        .claim_inbox(Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    service.store.begin_model(&job).await.unwrap();
    let path = "/admin/sessions/room";
    request(&service, "DELETE", path, ADMIN)
        .send("", &[], 409)
        .await;
    assert_eq!(admin(&service, path).await["target"], "고양이");
    service
        .store
        .fail(job, store::Failure::CallbackTimeout, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(
        request(&service, "DELETE", path, ADMIN)
            .send("", &[], 200)
            .await["deleted"],
        true
    );
    request(&service, "GET", path, ADMIN)
        .send("", &[], 404)
        .await;
    assert_eq!(
        request(&service, "POST", "/admin/sessions/cleanup", ADMIN)
            .send("", &[], 200)
            .await["deleted"],
        0
    );
    assert_eq!(
        admin(&service, "/admin/stats").await["totalParticipants"],
        1
    );
}

#[test]
fn local_auth_exceptions_cannot_enable_remote_or_static_profiles() {
    let open = Env::from_pairs([
        ("TWENTYQ_API_AUTH_DISABLED_FOR_LOCAL", "true"),
        ("ADMIN_AUTH_ENABLED", "false"),
        ("ADMIN_AUTH_DISABLED_EXPLICITLY", "true"),
    ]);
    assert!(super::super::api::Api::load(&open, true).is_ok());
    assert!(super::super::api::Api::load(&open, false).is_err());
    assert!(super::super::api::Api::load(&Env::default(), true).is_err());
    let locked = Env::from_pairs([
        ("TWENTYQ_API_KEY", "local"),
        ("ADMIN_AUTH_ENABLED", "false"),
        ("ADMIN_AUTH_DISABLED_EXPLICITLY", "true"),
        ("TWENTYQ_REQUIRE_STATIC_SECRETS", "true"),
    ]);
    assert!(super::super::api::Api::load(&locked, true).is_err());
}

#[tokio::test]
async fn scoped_api_identifiers_resolve_to_room_wide_statistics() {
    let (_dir, service) = setup().await;
    let personal = "/api/twentyq/stats/rooms/roomthread%3Av2%3A4%3Aroom%3A100/users/u1";
    let response = request(&service, "GET", personal, API)
        .send("", &[("x-user-id", "u1")], 200)
        .await;
    assert_eq!(response["totalGamesCompleted"], 1);
    let response = admin(
        &service,
        "/admin/games?chatId=roomthread%3Av2%3A4%3Aroom%3A100",
    )
    .await;
    assert_eq!(response["games"][0]["sessionId"], "game-100");
}

#[tokio::test]
async fn catalog_aliases_resolve_to_the_same_stored_name_and_key() {
    let (_dir, service) = setup().await;
    let path = "/admin/synonyms";
    request(&service, "POST", path, ADMIN)
        .send(r#"{"canonical":"김밥","aliases":["스 시"]}"#, &[], 400)
        .await;
    request(&service, "POST", path, ADMIN)
        .send(r#"{"canonical":"스 시","aliases":["sushi"]}"#, &[], 200)
        .await;
    let found = admin(&service, "/admin/synonyms?q=sushi").await;
    assert_eq!(found["synonyms"][0]["canonical"], "초밥");
    service.store.check().await.unwrap();
}

#[tokio::test]
async fn synonym_integrity_uses_literal_keys_and_allows_deleting_legacy_rows() {
    let (_dir, service) = setup().await;
    for body in [
        r#"{"canonical":"배","aliases":["사 과"]}"#,
        r#"{"canonical":"고양이","aliases":["고 양 이"]}"#,
        r#"{"canonical":"고양이","aliases":["Cat","c a t"]}"#,
        r#"{"canonical":"고양이","aliases":["냥 이"]}"#,
        r#"{"canonical":"냥 이","aliases":["새별칭"]}"#,
        r#"{"canonical":"파 리","aliases":["파리시"]}"#,
        r#"{"canonical":"프랑스 파리","aliases":["파리시"]}"#,
        r#"{"canonical":"박쥐","aliases":["박쥐 영화"]}"#,
    ] {
        request(&service, "POST", "/admin/synonyms", ADMIN)
            .send(body, &[], 400)
            .await;
    }
    request(&service, "POST", "/admin/synonyms", ADMIN)
        .send(r#"{"canonical":"고 양 이","aliases":["야옹"]}"#, &[], 200)
        .await;
    let listed = admin(
        &service,
        "/admin/synonyms?q=%EA%B3%A0%EC%96%91%EC%9D%B4&limit=1&offset=0",
    )
    .await;
    assert_eq!(listed["synonyms"].as_array().unwrap().len(), 1);
    assert_eq!(listed["synonyms"][0]["canonical"], "고양이");
    let round = service
        .store
        .round("room".into(), "u1".into())
        .await
        .unwrap()
        .unwrap();
    let aliases = round.topic.details["aliases"].as_array().unwrap();
    assert!(aliases.iter().any(|v| v == "야옹"));
}

#[tokio::test]
async fn synonym_delete_is_exact_and_idempotent_for_legacy_rows() {
    let (_dir, service) = setup().await;
    service
        .store
        .test_execute("INSERT INTO game_synonyms(game,alias,canonical,updated_at) VALUES ('twentyq',' 냥이 ','고양이',1)")
        .await;
    let deleted = request(
        &service,
        "DELETE",
        "/admin/synonyms/%20%EB%83%A5%EC%9D%B4%20",
        ADMIN,
    )
    .send("", &[], 200)
    .await;
    assert_eq!(deleted["deleted"], 1);
    let retry = request(
        &service,
        "DELETE",
        "/admin/synonyms/%20%EB%83%A5%EC%9D%B4%20",
        ADMIN,
    )
    .send("", &[], 200)
    .await;
    assert_eq!(retry["deleted"], 0);
    let kept = admin(&service, "/admin/synonyms?q=%EB%83%A5%EC%9D%B4").await;
    assert!(
        kept["synonyms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["alias"] == "냥이")
    );
}

#[tokio::test]
async fn category_stats_merge_legacy_korean_and_english_keys() {
    let (_dir, service) = setup().await;
    service
        .store
        .test_execute(
            "INSERT INTO game_sessions(session_id,chat_id,category,target,result,participant_count,question_count,hint_count,completed_at,created_at)
             VALUES ('legacy-kr','room','음식','사과','CORRECT',1,2,0,1794399133012,1794399133012),
                    ('legacy-obj','room','일상 사물','의자','CORRECT',1,2,0,1794399133013,1794399133013),
                    ('legacy-idiom','room','속담·사자성어','일석이조','SURRENDER',1,2,0,1794399133014,1794399133014),
                    ('legacy-idiom2','room','idiom/proverb','금상첨화','CORRECT',1,2,0,1794399133015,1794399133015)",
        )
        .await;
    let categories = admin(&service, "/admin/stats/categories").await;
    let list = categories["categories"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert!(
        list.iter()
            .any(|c| c["category"] == "food" && c["totalGames"] == 2)
    );
    assert!(
        list.iter()
            .any(|c| c["category"] == "object" && c["totalGames"] == 1)
    );
    assert!(
        list.iter()
            .any(|c| c["category"] == "idiom_proverb" && c["totalGames"] == 2)
    );
    assert_eq!(
        "일상 사물".parse::<crate::category::Category>().unwrap(),
        crate::category::Category::Object
    );
    assert_eq!(
        "속담·사자성어"
            .parse::<crate::category::Category>()
            .unwrap(),
        crate::category::Category::IdiomProverb
    );
    assert_eq!(
        "idiom/proverb"
            .parse::<crate::category::Category>()
            .unwrap(),
        crate::category::Category::IdiomProverb
    );
}

#[tokio::test]
async fn synonym_batches_validate_before_updating_and_filter_before_paging() {
    let (_dir, service) = setup().await;
    let path = "/admin/synonyms";
    service
        .store
        .test_execute(
            "INSERT INTO game_synonyms(game,alias,canonical,updated_at) VALUES
        ('twentyq','P u rr 2','고 양 이',1), ('twentyq','ＰＵＲＲ1','고양이',2);
        UPDATE twentyq_synonym_keys SET alias_key='purr2',canonical_key='고양이' WHERE alias='P u rr 2';
        UPDATE twentyq_synonym_keys SET alias_key='purr1',canonical_key='고양이' WHERE alias='ＰＵＲＲ1'",
        )
        .await;
    request(&service, "POST", path, ADMIN)
        .send(
            r#"{"canonical":"고양이","aliases":["purr0","purr2"]}"#,
            &[],
            400,
        )
        .await;
    let all = admin(&service, "/admin/synonyms?q=purr").await;
    let matches = all["synonyms"].as_array().unwrap();
    assert_eq!(matches.len(), 2);
    let page = admin(&service, "/admin/synonyms?q=purr&limit=1&offset=1").await;
    assert_eq!(page["synonyms"], json!([matches[1]]));
    let all = admin(&service, path).await;
    let page = admin(&service, "/admin/synonyms?limit=1&offset=1").await;
    assert_eq!(page["synonyms"], json!([all["synonyms"][1]]));
}

#[tokio::test]
async fn synonym_field_validation_and_post_normalization_spacing_remain_compatible() {
    let (_dir, service) = setup().await;
    let path = "/admin/synonyms";
    for payload in [
        r#"{"canonical":"고양이","aliases":["고 양 이"]}"#,
        r#"{"canonical":"고양이","aliases":["Cat","c a t"]}"#,
    ] {
        let error = request(&service, "POST", path, ADMIN)
            .send(payload, &[], 400)
            .await;
        assert_eq!(
            error,
            json!({"error":"VALIDATION_ERROR","message":"invalid field value"})
        );
    }
    service
        .store
        .test_execute("INSERT INTO game_synonyms VALUES('twentyq','̈cat','고양이',1)")
        .await;
    let result = request(&service, "POST", path, ADMIN)
        .send(r#"{"canonical":"고양이","aliases":["¨cat"]}"#, &[], 200)
        .await;
    assert_eq!(result, json!({"status":"ok"}));
    let view = admin(&service, "/admin/synonyms?q=cat").await;
    assert_eq!(view["synonyms"].as_array().unwrap().len(), 1);
    assert_eq!(view["synonyms"][0]["alias"], "\u{308}cat");
}
