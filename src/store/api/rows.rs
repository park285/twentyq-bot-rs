use serde_json::{Value, json};
use sqlitedb::rusqlite::{self, Row};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

type Result = rusqlite::Result<Value>;

fn time(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    let stamp: i64 = row.get(index)?;
    let date = OffsetDateTime::from_unix_timestamp_nanos(i128::from(stamp) * 1_000_000)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, stamp))?;
    date.format(&Rfc3339)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, stamp))
}

fn omit_null(mut value: Value) -> Value {
    if let Value::Object(object) = &mut value {
        object.retain(|_, v| !v.is_null());
    }
    value
}

pub fn session(row: &Row<'_>) -> Result {
    Ok(
        json!({"chatId":row.get::<_,String>(0)?,"category":row.get::<_,String>(1)?,
        "target":row.get::<_,String>(2)?,"ttlSeconds":row.get::<_,i64>(3)?}),
    )
}

pub fn game(row: &Row<'_>) -> Result {
    Ok(
        json!({"sessionId":row.get::<_,String>(0)?,"chatId":row.get::<_,String>(1)?,
        "category":row.get::<_,String>(2)?,"target":row.get::<_,String>(3)?,
        "result":row.get::<_,String>(4)?,"participantCount":row.get::<_,u32>(5)?,
        "questionCount":row.get::<_,u32>(6)?,"hintCount":row.get::<_,u32>(7)?,"completedAt":time(row,8)?}),
    )
}

pub fn summary(row: &Row<'_>) -> Result {
    Ok(
        json!({"status":"ok","totalGamesPlayed":row.get::<_,i64>(0)?,
        "totalGamesCompleted":row.get::<_,i64>(1)?,"totalSurrenders":row.get::<_,i64>(2)?,
        "totalParticipants":row.get::<_,i64>(3)?,"last24HoursGames":row.get::<_,i64>(4)?}),
    )
}

pub fn leaderboard(row: &Row<'_>, rank: i64) -> Result {
    Ok(omit_null(
        json!({"rank":rank,"chatId":row.get::<_,String>(0)?,"userId":row.get::<_,String>(1)?,
       "totalGamesCompleted":row.get::<_,i64>(2)?,"bestQuestionCount":row.get::<_,Option<u32>>(3)?,
       "bestTarget":row.get::<_,Option<String>>(4)?,"successRate":row.get::<_,f64>(5)?}),
    ))
}

pub fn category(row: &Row<'_>) -> Result {
    Ok(
        json!({"category":row.get::<_,String>(0)?,"totalGames":row.get::<_,i64>(1)?,
          "successCount":row.get::<_,i64>(2)?,"surrenderRate":row.get::<_,f64>(3)?}),
    )
}

pub fn nickname(row: &Row<'_>) -> Result {
    Ok(
        json!({"userId":row.get::<_,String>(0)?,"lastSender":row.get::<_,String>(1)?,"lastSeenAt":time(row,2)?}),
    )
}

pub fn synonym(row: &Row<'_>) -> Result {
    Ok(
        json!({"alias":row.get::<_,String>(0)?,"canonical":row.get::<_,String>(1)?,"updatedAt":time(row,2)?}),
    )
}

pub fn audit(row: &Row<'_>) -> Result {
    Ok(
        json!({"id":row.get::<_,i64>(0)?,"session_id":row.get::<_,String>(1)?,
         "question_index":row.get::<_,i64>(2)?,"verdict":row.get::<_,String>(3)?,"reason":row.get::<_,String>(4)?,
         "admin_user_id":row.get::<_,String>(5)?,"created_at":time(row,6)?}),
    )
}

pub fn refund(row: &Row<'_>) -> Result {
    Ok(
        json!({"id":row.get::<_,i64>(0)?,"session_id":row.get::<_,String>(1)?,
        "user_id":row.get::<_,String>(2)?,"admin_user_id":row.get::<_,String>(3)?,
        "reason":row.get::<_,String>(4)?,"created_at":time(row,5)?}),
    )
}

fn totals(row: &Row<'_>) -> Result {
    Ok(
        json!({"userId":row.get::<_,String>(2)?,"totalGamesStarted":row.get::<_,i64>(3)?,
        "totalGamesCompleted":row.get::<_,i64>(4)?,"totalSurrenders":row.get::<_,i64>(5)?,
        "totalQuestionsAsked":row.get::<_,i64>(6)?,"totalHintsUsed":row.get::<_,i64>(7)?,
        "totalWrongGuesses":row.get::<_,i64>(8)?}),
    )
}

pub fn personal(row: &Row<'_>) -> Result {
    let mut record = totals(row)?;
    if let Some(count) = row.get::<_, Option<u32>>(9)? {
        record["bestScore"] = json!({"questionCount":count,"wrongGuessCount":row.get::<_,u32>(10)?,
            "target":row.get::<_,String>(11)?,"category":row.get::<_,String>(12)?,"achievedAt":time(row,13)?});
    }
    Ok(record)
}

pub fn user(row: &Row<'_>) -> Result {
    let mut record = totals(row)?;
    record["id"] = row.get::<_, String>(0)?.into();
    record["chatId"] = row.get::<_, String>(1)?.into();
    if let Some(count) = row.get::<_, Option<u32>>(9)? {
        record["bestScoreQuestionCount"] = count.into();
        record["bestScoreWrongGuessCount"] = row.get::<_, u32>(10)?.into();
        record["bestScoreTarget"] = row.get::<_, String>(11)?.into();
        record["bestScoreCategory"] = row.get::<_, String>(12)?.into();
        record["bestScoreAchievedAt"] = time(row, 13)?.into();
    }
    if let Some(categories) = row.get::<_, Option<String>>(14)? {
        record["categoryStatsJson"] = categories.into();
    }
    record["createdAt"] = time(row, 15)?.into();
    record["updatedAt"] = time(row, 16)?.into();
    record["version"] = row.get::<_, i64>(17)?.into();
    Ok(record)
}
