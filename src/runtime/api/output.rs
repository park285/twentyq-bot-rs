use serde_json::{Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::Fault;
use crate::store::api::{Page, Updated, View, rows};

fn timestamp(millis: i64) -> Result<String, Fault> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(millis) * 1_000_000)
        .map_err(|_| Fault::internal())?
        .format(&Rfc3339)
        .map_err(|_| Fault::internal())
}

fn page(bounds: Page, field: &str, items: Vec<Value>) -> Value {
    let mut body = json!({"status":"ok","limit":bounds.limit,"offset":bounds.offset});
    body[field] = Value::Array(items);
    body
}

fn records<T>(
    bounds: Page,
    field: &str,
    items: Vec<T>,
    render: impl FnMut(T) -> Result<Value, Fault>,
) -> Result<Value, Fault> {
    Ok(page(
        bounds,
        field,
        items.into_iter().map(render).collect::<Result<_, _>>()?,
    ))
}

fn session(item: &rows::Session) -> Value {
    json!({"chatId":item.chat_id,"category":item.category,"target":item.target,"ttlSeconds":item.ttl_seconds})
}

fn game(item: &rows::Game) -> Result<Value, Fault> {
    Ok(json!({
        "sessionId":item.session_id,"chatId":item.chat_id,"category":item.category,
        "target":item.target,"result":item.result,"participantCount":item.participant_count,
        "questionCount":item.question_count,"hintCount":item.hint_count,
        "completedAt":timestamp(item.completed_at)?
    }))
}

fn totals(stats: &rows::Personal) -> Value {
    json!({
        "userId":stats.user_id,"totalGamesStarted":stats.started,"totalGamesCompleted":stats.completed,
        "totalSurrenders":stats.surrenders,"totalQuestionsAsked":stats.questions,
        "totalHintsUsed":stats.hints,"totalWrongGuesses":stats.wrong
    })
}

fn personal(stats: rows::Personal) -> Result<Value, Fault> {
    let mut fields = totals(&stats);
    if let Some(best) = stats.best {
        fields["bestScore"] = json!({
            "questionCount":best.questions,"wrongGuessCount":best.wrong,"target":best.target,
            "category":best.category,"achievedAt":timestamp(best.achieved_at)?
        });
    }
    Ok(fields)
}

fn user(account: rows::User) -> Result<Value, Fault> {
    let mut fields = totals(&account.stats);
    fields["id"] = account.id.into();
    fields["chatId"] = account.chat_id.into();
    if let Some(best) = account.stats.best {
        fields["bestScoreQuestionCount"] = best.questions.into();
        fields["bestScoreWrongGuessCount"] = best.wrong.into();
        fields["bestScoreTarget"] = best.target.into();
        fields["bestScoreCategory"] = best.category.into();
        fields["bestScoreAchievedAt"] = timestamp(best.achieved_at)?.into();
    }
    if let Some(categories) = account.categories {
        fields["categoryStatsJson"] = categories.into();
    }
    fields["createdAt"] = timestamp(account.created_at)?.into();
    fields["updatedAt"] = timestamp(account.updated_at)?.into();
    fields["version"] = account.version.into();
    Ok(fields)
}

fn leaderboard(bounds: Page, standings: Vec<rows::Standing>) -> Value {
    let mut rank = bounds.offset;
    let items = standings
        .into_iter()
        .map(|item| {
            rank = rank.saturating_add(1);
            let mut fields = json!({
                "rank":rank,"chatId":item.chat_id,"userId":item.user_id,
                "totalGamesCompleted":item.completed,"successRate":item.success_rate
            });
            if let Some(best) = item.best_count {
                fields["bestQuestionCount"] = best.into();
            }
            if let Some(target) = item.best_target {
                fields["bestTarget"] = target.into();
            }
            fields
        })
        .collect();
    page(bounds, "leaderboard", items)
}

fn categories(items: &[rows::Category]) -> Value {
    let entries = items
        .iter()
        .map(|entry| {
            json!({
                "category":entry.code, "totalGames":entry.games,
                "successCount":entry.correct, "surrenderRate":entry.surrender_rate
            })
        })
        .collect::<Vec<_>>();
    json!({"status":"ok","categories":entries})
}

pub(super) fn view(result: View) -> Result<Value, Fault> {
    match result {
        View::User(row) => user(row),
        View::Personal(row) => personal(row),
        View::Summary(row) => Ok(json!({
            "status":"ok","totalGamesPlayed":row.games_played,"totalGamesCompleted":row.completed,
            "totalSurrenders":row.surrenders,"totalParticipants":row.participants,
            "last24HoursGames":row.last_day
        })),
        View::Session(row) => Ok(session(&row)),
        View::Sessions(bounds, items) => Ok(page(
            bounds,
            "sessions",
            items.iter().map(session).collect(),
        )),
        View::Game(row) => game(&row),
        View::Games(bounds, items) => records(bounds, "games", items, |item| game(&item)),
        View::Leaderboard(bounds, items) => Ok(leaderboard(bounds, items)),
        View::Categories(items) => Ok(categories(&items)),
        View::Users(bounds, items, count) => {
            let mut body = records(bounds, "users", items, user)?;
            body["total"] = count.into();
            Ok(body)
        }
        View::Nicknames(bounds, items) => records(bounds, "nicknames", items, |item| {
            Ok(json!({
                "userId":item.user_id,"lastSender":item.last_sender,"lastSeenAt":timestamp(item.last_seen_at)?
            }))
        }),
        View::Synonyms(bounds, items) => records(bounds, "synonyms", items, |item| {
            Ok(json!({
                "alias":item.alias,"canonical":item.canonical,"updatedAt":timestamp(item.updated_at)?
            }))
        }),
        View::Audits(bounds, items) => records(bounds, "audits", items, |item| {
            Ok(json!({
                "id":item.id,"session_id":item.session_id,"question_index":item.question_index,
                "verdict":item.verdict,"reason":item.reason,"admin_user_id":item.admin_user_id,
                "created_at":timestamp(item.created_at)?
            }))
        }),
        View::Refunds(bounds, items) => records(bounds, "refunds", items, |item| {
            Ok(json!({
                "id":item.id,"session_id":item.session_id,"user_id":item.user_id,
                "admin_user_id":item.admin_user_id,"reason":item.reason,"created_at":timestamp(item.created_at)?
            }))
        }),
    }
}

pub(super) fn updated(result: Updated) -> Value {
    match result {
        Updated::Cleared => json!({"status":"ok","deleted":true}),
        Updated::Deleted(rows) => json!({"status":"ok","deleted":rows}),
        Updated::Saved => json!({"status":"ok"}),
    }
}
