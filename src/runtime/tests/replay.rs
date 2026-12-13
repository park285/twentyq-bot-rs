use super::*;
use crate::category::Category;
use serde::Deserialize;
use sqlitedb::rusqlite::{Connection, OpenFlags};

mod checks;
mod driver;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Player {
    questions: u8,
    wrong: u8,
    won: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
enum ResultKind {
    Correct,
    Surrender,
}

impl ResultKind {
    const fn label(self) -> &'static str {
        match self {
            Self::Correct => "CORRECT",
            Self::Surrender => "SURRENDER",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Game {
    category: Category,
    topic_sha256: Option<String>,
    result: ResultKind,
    players: Vec<Player>,
    hints: u8,
}

impl Game {
    fn parse(line: &str) -> Option<Self> {
        let game: Self = jsonv::from_str(line).ok()?;
        let won = game.result == ResultKind::Correct;
        let valid = game.hints <= 1
            && (1..=32).contains(&game.players.len())
            && game.players.iter().filter(|p| p.won).count() == usize::from(won)
            && game.topic_sha256.is_some() == won
            && game.topic_sha256.as_ref().is_none_or(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            });
        valid.then_some(game)
    }

    fn questions(&self) -> usize {
        self.players.iter().map(|p| usize::from(p.questions)).sum()
    }

    fn wrong(&self) -> usize {
        self.players.iter().map(|p| usize::from(p.wrong)).sum()
    }

    fn check(&self, file: &Path, target: &str, labeled: bool) {
        let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let expected = if self.result == ResultKind::Correct {
            target
        } else {
            ""
        };
        let count: u32 = db
            .query_one(
                "SELECT count(*) FROM game_sessions WHERE result=?1 AND category=?2 AND target=?3
             AND participant_count=?4 AND question_count=?5 AND hint_count=?6",
                sqlitedb::rusqlite::params![
                    self.result.label(),
                    self.category.key(),
                    expected,
                    i64::try_from(self.players.len()).unwrap(),
                    i64::try_from(self.questions()).unwrap(),
                    self.hints
                ],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        self.check_players(&db, target);
        self.check_judgments(&db, labeled);
        check_settlement(&db, self.players.len());
    }

    fn check_judgments(&self, db: &Connection, labeled: bool) {
        let sql = "SELECT count(*),
            count(*) FILTER (WHERE result='ACCEPT' AND consensus->>?1='ACCEPT'),
            count(*) FILTER (WHERE result='REJECT' AND consensus->>?1='REJECT')
            FROM game_runtime_judge_consensus";
        let key = if labeled {
            "$.review.decided"
        } else {
            "$.review.confirmed"
        };
        let saved: (u32, u32, u32) = db
            .query_one(sql, [key], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        let wins = u32::from(self.players.iter().any(|p| p.won && p.wrong > 0));
        let rejected = u32::try_from(self.players.iter().filter(|p| p.wrong > 0).count()).unwrap();
        assert_eq!(
            saved,
            (u32::try_from(self.wrong()).unwrap() + wins, wins, rejected)
        );
    }

    fn check_players(&self, db: &Connection, target: &str) {
        for (index, player) in self.players.iter().enumerate() {
            let user = format!("player-{index}");
            let sql = "SELECT EXISTS (
                SELECT 1 FROM game_logs l JOIN game_sessions s USING(session_id)
                JOIN user_stats u ON u.user_id=l.user_id AND u.chat_id=l.chat_id
                WHERE l.user_id=?1 AND l.question_count=?2 AND l.wrong_guess_count=?3
                AND l.target IS ?4 AND l.result=s.result AND l.hint_count=s.hint_count
                AND l.category=s.category AND u.total_games_completed=1
                AND u.total_questions_asked=?2 AND u.total_wrong_guesses=?3
                AND u.best_score_target IS ?4 AND u.total_hints_used=l.hint_count
                AND u.total_surrenders=(s.result='SURRENDER'))";
            let matches: bool = db
                .query_one(
                    sql,
                    sqlitedb::rusqlite::params![
                        user,
                        player.questions,
                        player.wrong,
                        player.won.then_some(target)
                    ],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(
                matches,
                "mismatched completion for synthetic player {index}"
            );
        }
    }
}

fn check_settlement(db: &Connection, players: usize) {
    let complete: bool = db
        .query_one(
            "SELECT (SELECT count(*) FROM game_sessions)=1
         AND (SELECT count(*) FROM game_completion_analytics_events)=1
         AND (SELECT count(*) FROM game_logs)=?1
         AND (SELECT count(*) FROM game_completion_stats_events)=?1
         AND NOT EXISTS (SELECT 1 FROM game_runtime_sessions)
         AND NOT EXISTS (SELECT 1 FROM game_runtime_history)
         AND NOT EXISTS (SELECT 1 FROM iris_webhook_inbox WHERE status!='completed')
         AND NOT EXISTS (SELECT 1 FROM iris_reply_outbox WHERE status!='accepted')
         AND NOT EXISTS (SELECT 1 FROM pragma_foreign_key_check)",
            [i64::try_from(players).unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert!(complete);
    assert_eq!(
        db.query_one("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

const GAMES: &str = include_str!("../../../tests/fixtures/replay.jsonl");

fn fixtures() -> (String, Option<String>) {
    let games = std::env::var_os("TWENTYQ_REPLAY_FILE");
    let checks = std::env::var_os("TWENTYQ_REPLAY_CHECKS");
    let topics = match checks {
        Some(path) => Some(std::fs::read_to_string(path).expect("cannot read topic checks")),
        None if games.is_none() => Some(checks::SAMPLES.to_owned()),
        None => None,
    };
    let games = games.map_or_else(
        || GAMES.to_owned(),
        |p| std::fs::read_to_string(p).expect("cannot read replay cases"),
    );
    (games, topics)
}

fn parse_games(fixture: &str) -> Vec<Game> {
    let games: Vec<_> = fixture
        .lines()
        .enumerate()
        .map(|(n, line)| {
            Game::parse(line).unwrap_or_else(|| panic!("invalid game at line {}", n + 1))
        })
        .collect();
    assert!(!games.is_empty());
    games
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn archived_games() {
    let (fixture, topics) = fixtures();
    let games = parse_games(&fixture);
    let scripts = topics.as_deref().map(|lines| {
        checks::load(&games, lines)
            .expect("topic checks are incomplete, inconsistent or unrelated to these games")
    });
    let start = Instant::now();
    let mut original = Calls::default();
    for (n, game) in games.iter().enumerate() {
        println!("replaying game {}", n + 1);
        original.add(run_game(n, game, None).await);
    }
    report_games(&games, &original);
    println!("replay_elapsed_ms={}", start.elapsed().as_millis());
    if let Some(scripts) = scripts {
        let check_start = Instant::now();
        let mut labeled = Calls::default();
        for (n, trial) in scripts.iter().enumerate() {
            labeled.add(run_game(n, &trial.game, Some(&trial.checks)).await);
        }
        report_checks(scripts.len(), &labeled);
        println!(
            "topic_checks_elapsed_ms={}",
            check_start.elapsed().as_millis()
        );
    }
}

async fn run_game(n: usize, game: &Game, checks: Option<&checks::Checks>) -> Calls {
    let calls = timeout(Duration::from_secs(60), play(game, checks))
        .await
        .unwrap_or_else(|_| panic!("game {} did not settle", n + 1));
    calls.check(game, checks.is_some());
    calls
}

fn report_games(games: &[Game], calls: &Calls) {
    let wins = games
        .iter()
        .filter(|g| g.result == ResultKind::Correct)
        .count();
    println!(
        "games={} wins={wins} surrenders={} players={} questions={} wrong={} hints={}",
        games.len(),
        games.len() - wins,
        games.iter().map(|g| g.players.len()).sum::<usize>(),
        games.iter().map(Game::questions).sum::<usize>(),
        games.iter().map(Game::wrong).sum::<usize>(),
        games.iter().map(|g| usize::from(g.hints)).sum::<usize>()
    );
    calls.report();
}

fn report_checks(topics: usize, calls: &Calls) {
    assert_eq!(calls.properties, topics * 3);
    assert_eq!(calls.accepts, topics);
    assert_eq!(calls.rejects, topics);
    assert_eq!(calls.reviews, topics * 5);
    println!(
        "topic_checks={} topics={topics} properties={} accepted={} rejected={}",
        calls.properties + calls.accepts + calls.rejects,
        calls.properties,
        calls.accepts,
        calls.rejects
    );
    calls.report();
}

#[derive(Clone, Copy, Default)]
struct Calls {
    properties: usize,
    accepts: usize,
    rejects: usize,
    reviews: usize,
}

impl Calls {
    fn check(self, game: &Game, labeled: bool) {
        let wins = usize::from(game.players.iter().any(|p| p.won && p.wrong > 0));
        let first_wrong = game.players.iter().filter(|p| p.wrong > 0).count();
        assert_eq!(self.properties, game.questions());
        assert_eq!(self.rejects, game.wrong());
        assert_eq!(self.accepts, wins);
        let questions = if labeled {
            game.questions()
        } else {
            usize::from(game.questions() > 0)
        };
        assert_eq!(self.reviews, questions + first_wrong + wins);
    }

    fn add(&mut self, other: Self) {
        self.properties += other.properties;
        self.accepts += other.accepts;
        self.rejects += other.rejects;
        self.reviews += other.reviews;
    }

    fn report(&self) {
        println!(
            "mock_decisions={} mock_reviews={} reviewed_accepts={} rejected_guesses={}",
            self.properties + self.accepts + self.rejects,
            self.reviews,
            self.accepts,
            self.rejects
        );
    }
}

async fn play(game: &Game, checks: Option<&checks::Checks>) -> Calls {
    let dir = tempfile::tempdir_in("/dev/shm").unwrap();
    tls::certificate(dir.path());
    let endpoint = tls::server(dir.path());
    let server = tls::server(dir.path());
    let addr = server.local_addr().unwrap();
    let env = test_settings(dir.path(), endpoint.local_addr().unwrap(), true);
    let (store, mut service, listener) = service_with_settings(env).await;
    let target = Arc::get_mut(&mut service)
        .unwrap()
        .bot
        .pin_replay_topic(game.category, game.topic_sha256.as_deref());
    let (tx, rx) = mpsc::channel(8);
    let peer_stop = CancellationToken::new();
    let peer = spawn_peer(endpoint, tx, peer_stop.clone());
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let probes = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let work = tokio::spawn(async move {
        service
            .supervise(
                Listeners {
                    server,
                    probes,
                    health: None,
                },
                None,
                cancel.cancelled(),
            )
            .await
    });
    let client = WebhookClient {
        client: tls::client(dir.path(), addr),
        addr,
    };
    let calls = driver::Driver::new(client, rx, listener, &store)
        .run(game, &target, checks)
        .await;
    stop.cancel();
    work.await.unwrap().unwrap();
    peer_stop.cancel();
    assert_eq!(peer.await.unwrap(), iris_h3::Drained::Complete);
    close_store(store).await;
    game.check(&dir.path().join("db/game.db"), &target, checks.is_some());
    calls
}

async fn close_store(store: Arc<Store>) {
    Arc::try_unwrap(store).ok().unwrap().close().await.unwrap();
}

#[test]
fn rejects_impossible_or_identifying_replays() {
    let sample = include_str!("../../../tests/fixtures/replay.jsonl")
        .lines()
        .next()
        .unwrap();
    assert!(Game::parse(sample).is_some());
    for invalid in [
        sample.replace("CORRECT", "SURRENDER"),
        sample.replace("\"won\":true", "\"won\":false"),
        sample.replace("\"hints\":1", "\"hints\":2"),
        sample.replace("\"questions\":1", "\"user_id\":0,\"questions\":1"),
        sample.replace("\"wrong\":1", "\"wrong\":-1"),
        sample.replace("\"category\":", "\"category\":\"food\",\"category\":"),
    ] {
        assert!(Game::parse(&invalid).is_none());
    }
}
