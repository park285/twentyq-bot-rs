use super::*;
use tempfile::TempDir;

const API: &str = "synthetic-public";
const ADMIN: &str = "synthetic-admin";

async fn setup() -> (TempDir, Arc<Service>) {
    let (dir, store) = store::tests::imported().await;
    tls::certificate(dir.path());
    let env = settings(dir.path(), "127.0.0.1:1".parse().unwrap());
    let cfg = Config::load(&env).unwrap();
    let (decisions, _) = local_client().await;
    let vertex = Vertex::new(
        &env,
        google_cloud_auth::credentials::anonymous::Builder::new().build(),
    )
    .unwrap();
    (
        dir,
        Service::new(&env, cfg, store, Models { decisions, vertex }).unwrap(),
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
            builder = builder.header(*name, *value);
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
async fn public_reads_are_scoped_to_the_principal_and_never_register_spectators() {
    let (_dir, service) = setup().await;
    let route = "/api/twentyq/riddles";
    for value in ["", "data:unknown", "..", "x/y", "x;y", &"x".repeat(129)] {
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
        ("/admin/users/room%3Au1/stats", "categoryStatsJson"),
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
    let user = "/admin/users/room%3Au1/stats";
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
async fn active_scope_is_fenced_from_admin_cleanup_and_can_be_cleared_after_settlement() {
    let (_dir, service) = setup().await;
    let job = service
        .store
        .claim_pending("room", Duration::from_secs(30))
        .await
        .unwrap()
        .unwrap();
    service.store.begin_model(&job).await.unwrap();
    let path = "/admin/sessions/room";
    request(&service, "DELETE", path, ADMIN)
        .send("", &[], 500)
        .await;
    assert_eq!(admin(&service, path).await["target"], "고양이");
    service
        .store
        .fail(
            job,
            store::Failure::CallbackTimeout,
            store::FailurePolicy {
                timeout: Duration::from_secs(5),
                dead_retention: Duration::from_hours(192),
            },
        )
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
    let personal = "/api/twentyq/stats/rooms/roomthread%3Av1%3Acm9vbQ%3AMTAw/users/u1";
    let response = request(&service, "GET", personal, API)
        .send("", &[("x-user-id", "u1")], 200)
        .await;
    assert_eq!(response["totalGamesCompleted"], 1);
    let response = admin(
        &service,
        "/admin/games?chatId=roomthread%3Av1%3Acm9vbQ%3AMTAw",
    )
    .await;
    assert_eq!(response["games"][0]["sessionId"], "game-100");
}
