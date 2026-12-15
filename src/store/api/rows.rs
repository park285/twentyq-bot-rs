use sqlitedb::rusqlite::{self, Row};

pub struct Session {
    pub chat_id: String,
    pub category: String,
    pub target: String,
    pub ttl_seconds: i64,
}

pub(super) fn session(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        chat_id: row.get(0)?,
        category: row.get(1)?,
        target: row.get(2)?,
        ttl_seconds: row.get(3)?,
    })
}

pub struct Game {
    pub session_id: String,
    pub chat_id: String,
    pub category: String,
    pub target: String,
    pub result: String,
    pub participant_count: u32,
    pub question_count: u32,
    pub hint_count: u32,
    pub completed_at: i64,
}

pub(super) fn game(row: &Row<'_>) -> rusqlite::Result<Game> {
    Ok(Game {
        session_id: row.get(0)?,
        chat_id: row.get(1)?,
        category: row.get(2)?,
        target: row.get(3)?,
        result: row.get(4)?,
        participant_count: row.get(5)?,
        question_count: row.get(6)?,
        hint_count: row.get(7)?,
        completed_at: row.get(8)?,
    })
}

pub struct Summary {
    pub games_played: i64,
    pub completed: i64,
    pub surrenders: i64,
    pub participants: i64,
    pub last_day: i64,
}

pub(super) fn summary(row: &Row<'_>) -> rusqlite::Result<Summary> {
    Ok(Summary {
        games_played: row.get(0)?,
        completed: row.get(1)?,
        surrenders: row.get(2)?,
        participants: row.get(3)?,
        last_day: row.get(4)?,
    })
}

pub struct Standing {
    pub chat_id: String,
    pub user_id: String,
    pub completed: i64,
    pub best_count: Option<u32>,
    pub best_target: Option<String>,
    pub success_rate: f64,
}

pub(super) fn standing(row: &Row<'_>) -> rusqlite::Result<Standing> {
    Ok(Standing {
        chat_id: row.get(0)?,
        user_id: row.get(1)?,
        completed: row.get(2)?,
        best_count: row.get(3)?,
        best_target: row.get(4)?,
        success_rate: row.get(5)?,
    })
}

pub struct Category {
    pub code: String,
    pub games: i64,
    pub correct: i64,
    pub surrender_rate: f64,
}

pub(super) fn category(row: &Row<'_>) -> rusqlite::Result<Category> {
    Ok(Category {
        code: row.get(0)?,
        games: row.get(1)?,
        correct: row.get(2)?,
        surrender_rate: row.get(3)?,
    })
}

pub struct Nickname {
    pub user_id: String,
    pub last_sender: String,
    pub last_seen_at: i64,
}

pub(super) fn nickname(row: &Row<'_>) -> rusqlite::Result<Nickname> {
    Ok(Nickname {
        user_id: row.get(0)?,
        last_sender: row.get(1)?,
        last_seen_at: row.get(2)?,
    })
}

pub struct Synonym {
    pub alias: String,
    pub canonical: String,
    pub updated_at: i64,
}

pub(super) fn synonym(row: &Row<'_>) -> rusqlite::Result<Synonym> {
    Ok(Synonym {
        alias: row.get(0)?,
        canonical: row.get(1)?,
        updated_at: row.get(2)?,
    })
}

pub struct Audit {
    pub id: i64,
    pub session_id: String,
    pub question_index: i64,
    pub verdict: String,
    pub reason: String,
    pub admin_user_id: String,
    pub created_at: i64,
}

pub(super) fn audit(row: &Row<'_>) -> rusqlite::Result<Audit> {
    Ok(Audit {
        id: row.get(0)?,
        session_id: row.get(1)?,
        question_index: row.get(2)?,
        verdict: row.get(3)?,
        reason: row.get(4)?,
        admin_user_id: row.get(5)?,
        created_at: row.get(6)?,
    })
}

pub struct Refund {
    pub id: i64,
    pub session_id: String,
    pub user_id: String,
    pub admin_user_id: String,
    pub reason: String,
    pub created_at: i64,
}

pub(super) fn refund(row: &Row<'_>) -> rusqlite::Result<Refund> {
    Ok(Refund {
        id: row.get(0)?,
        session_id: row.get(1)?,
        user_id: row.get(2)?,
        admin_user_id: row.get(3)?,
        reason: row.get(4)?,
        created_at: row.get(5)?,
    })
}

pub struct Best {
    pub questions: u32,
    pub wrong: u32,
    pub target: String,
    pub category: String,
    pub achieved_at: i64,
}

pub struct Personal {
    pub user_id: String,
    pub started: i64,
    pub completed: i64,
    pub surrenders: i64,
    pub questions: i64,
    pub hints: i64,
    pub wrong: i64,
    pub best: Option<Best>,
}

pub(super) fn personal(row: &Row<'_>) -> rusqlite::Result<Personal> {
    Ok(Personal {
        user_id: row.get(2)?,
        started: row.get(3)?,
        completed: row.get(4)?,
        surrenders: row.get(5)?,
        questions: row.get(6)?,
        hints: row.get(7)?,
        wrong: row.get(8)?,
        best: if let Some(questions) = row.get(9)? {
            Some(Best {
                questions,
                wrong: row.get(10)?,
                target: row.get(11)?,
                category: row.get(12)?,
                achieved_at: row.get(13)?,
            })
        } else {
            None
        },
    })
}

pub struct User {
    pub id: String,
    pub chat_id: String,
    pub stats: Personal,
    pub categories: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub version: i64,
}

pub(super) fn user(row: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        chat_id: row.get(1)?,
        stats: personal(row)?,
        categories: row.get(14)?,
        created_at: row.get(15)?,
        updated_at: row.get(16)?,
        version: row.get(17)?,
    })
}
