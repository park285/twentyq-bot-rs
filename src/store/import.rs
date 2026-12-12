use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlitedb::Priority;
use sqlitedb::rusqlite::{Transaction, params, params_from_iter, types::Value as Sql};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::{Error, RECORD_ORIGIN, Store};
use crate::scope::digest;

const TABLES: &[&str] = &[
    "audit_logs",
    "game_completion_analytics_events",
    "game_completion_stats_events",
    "game_logs",
    "game_pending_messages",
    "game_rate_limits",
    "game_runtime_categories",
    "game_runtime_hint_counts",
    "game_runtime_history",
    "game_runtime_judge_consensus",
    "game_runtime_players",
    "game_runtime_sessions",
    "game_runtime_surrender_votes",
    "game_runtime_topic_history",
    "game_runtime_wrong_guesses",
    "game_sessions",
    "game_synonyms",
    "iris_nonce",
    "iris_reply_outbox",
    "iris_webhook_inbox",
    "refund_logs",
    "schema_migrations",
    "user_nickname_map",
    "user_stats",
    "game_reply_chunk_cursor",
];
const COLUMNS: &str = include_str!("queries/import_columns.sql");
const COUNT: &str = include_str!("queries/import_count.sql");
const INSERT: &str = include_str!("queries/import_insert.sql");
const LEDGER: &str = include_str!("queries/import_ledger.sql");
const FK: &str = include_str!("queries/import_fk.sql");
const SEQUENCE: &str = include_str!("queries/import_sequence.sql");
const NEW_SEQUENCE: &str = include_str!("queries/import_new_sequence.sql");
const OLD_LEDGER: &str = include_str!("released_migrations.txt");
const MAX_ROW: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Record {
    Header {
        version: u32,
        database: String,
    },
    Table {
        name: String,
        columns: Vec<String>,
        rows: i64,
        sequence: Option<i64>,
    },
    Row {
        data: String,
        sha256: String,
    },
    End,
}

#[derive(Serialize)]
pub struct ImportReport {
    pub tables: BTreeMap<&'static str, i64>,
}

struct Snapshot<R> {
    input: R,
    line: String,
}

impl<R: BufRead> Snapshot<R> {
    fn next(&mut self) -> Result<Record, Error> {
        self.line.clear();
        let size = self
            .input
            .by_ref()
            .take(MAX_ROW + 1)
            .read_line(&mut self.line)
            .map_err(|_| Error::Snapshot)?;
        if size == 0 || size as u64 > MAX_ROW {
            return Err(Error::Snapshot);
        }
        jsonv::from_str(&self.line).map_err(|_| Error::Snapshot)
    }

    fn row(&mut self, columns: &[String]) -> Result<Vec<Sql>, Error> {
        let Record::Row { data, sha256 } = self.next()? else {
            return Err(Error::Snapshot);
        };
        if digest(data.as_bytes()) != sha256 {
            return Err(Error::Snapshot);
        }
        let fields: BTreeMap<String, jsonv::RawJson> =
            jsonv::from_str(&data).map_err(|_| Error::Snapshot)?;
        if fields.keys().ne(columns.iter()) {
            return Err(Error::Snapshot);
        }
        fields
            .into_iter()
            .map(|(column, value)| convert(&column, value))
            .collect()
    }

    fn read_table(&mut self, tx: &Transaction<'_>, expected: &'static str) -> Result<i64, Error> {
        let Record::Table {
            name,
            columns,
            rows,
            sequence,
        } = self.next()?
        else {
            return Err(Error::Snapshot);
        };
        if name != expected || rows < 0 {
            return Err(Error::Snapshot);
        }
        let table = if expected == "schema_migrations" {
            "postgres_migrations"
        } else {
            expected
        };
        let local = tx
            .prepare_cached(COLUMNS)?
            .query_map([table], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if local != columns || local.is_empty() {
            return Err(Error::Snapshot);
        }
        let has_sequence = local.iter().any(|column| column == "id") && table != "user_stats";
        if has_sequence != sequence.is_some() || sequence.is_some_and(|n| n < 0) {
            return Err(Error::Snapshot);
        }
        let sql = insert_statement(table, &local);
        let mut insert = tx.prepare(&sql)?;
        for _ in 0..rows {
            let values = self.row(&local)?;
            if insert.execute(params_from_iter(values))? != 1 {
                return Err(Error::Snapshot);
            }
        }
        let count: i64 = tx.query_row(&COUNT.replace("@table@", table), [], |row| row.get(0))?;
        if count != rows {
            return Err(Error::Snapshot);
        }
        if let Some(high) = sequence
            && tx.execute(SEQUENCE, params![table, high])? == 0
        {
            tx.execute(NEW_SEQUENCE, params![table, high])?;
        }
        Ok(count)
    }

    fn copy(mut self, tx: &Transaction<'_>, source: &str, now: i64) -> Result<ImportReport, Error> {
        if !matches!(self.next()?, Record::Header { version: 1, database } if database == source && !source.trim().is_empty())
        {
            return Err(Error::Snapshot);
        }
        let mut tables = BTreeMap::new();
        for &table in TABLES {
            tables.insert(table, self.read_table(tx, table)?);
        }
        if !matches!(self.next()?, Record::End)
            || !self
                .input
                .fill_buf()
                .map_err(|_| Error::Snapshot)?
                .is_empty()
        {
            return Err(Error::Snapshot);
        }
        let filenames = tx
            .prepare(LEDGER)?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        if filenames != ["0036_twentyq_baseline.sql"]
            && filenames.iter().map(String::as_str).ne(OLD_LEDGER.lines())
        {
            return Err(Error::Snapshot);
        }
        if !tx.query_row(FK, [], |row| row.get::<_, bool>(0))? {
            return Err(Error::Snapshot);
        }
        validate_runtime(tx, now)?;
        super::statistics::validate(tx).map_err(|_| Error::Snapshot)?;
        tx.execute(RECORD_ORIGIN, params!["imported", source, now])?;
        Ok(ImportReport { tables })
    }
}

fn validate_runtime(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    if !tx.query_one(include_str!("queries/import_settled.sql"), [now], |row| {
        row.get::<_, bool>(0)
    })? {
        return Err(Error::Snapshot);
    }
    let mut query = tx.prepare(include_str!("queries/import_sessions.sql"))?;
    let mut rows = query.query([now])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(0)?;
        super::snapshot::load(tx, &scope, "", now)
            .map_err(|_| Error::Snapshot)?
            .ok_or(Error::Snapshot)?;
    }
    validate_pending(tx)
}

fn validate_pending(tx: &Transaction<'_>) -> Result<(), Error> {
    let mut query = tx.prepare(include_str!("queries/import_pending.sql"))?;
    let mut rows = query.query([])?;
    while let Some(row) = rows.next()? {
        let scope: String = row.get(0)?;
        let payload: String = row.get(2)?;
        super::queue::Pending::decode(&scope, row.get(1)?, &payload)
            .map_err(|_| Error::Snapshot)?;
    }
    Ok(())
}

fn insert_statement(table: &str, local: &[String]) -> String {
    let binds = (1..=local.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",");
    INSERT
        .replace("@table@", table)
        .replace("@columns@", &local.join(","))
        .replace("@parameters@", &binds)
}

fn convert(name: &str, raw: jsonv::RawJson) -> Result<Sql, Error> {
    if raw.as_str() == "null" {
        return Ok(Sql::Null);
    }
    if matches!(
        name,
        "payload" | "item" | "consensus" | "votes" | "secret" | "vote" | "category_stats_json"
    ) {
        return Ok(Sql::Text(raw.into_boxed_str().into_string()));
    }
    let value: Value = jsonv::from_str(raw.as_str()).map_err(|_| Error::Snapshot)?;
    if name.ends_with("_at") || name == "lease_until" {
        let text = value.as_str().ok_or(Error::Snapshot)?;
        let parsed = OffsetDateTime::parse(text, &Rfc3339).map_err(|_| Error::Snapshot)?;
        if name == "applied_at" {
            return Ok(Sql::Text(text.to_owned()));
        }
        let nanos = parsed.unix_timestamp_nanos();
        let linger = matches!(name, "expires_at" | "available_at" | "lease_until")
            && nanos.rem_euclid(1_000_000) != 0;
        return i64::try_from(nanos.div_euclid(1_000_000) + i128::from(linger))
            .map(Sql::Integer)
            .map_err(|_| Error::Snapshot);
    }
    match value {
        Value::Bool(v) => Ok(Sql::Integer(i64::from(v))),
        Value::Number(v) => v.as_i64().map(Sql::Integer).ok_or(Error::Snapshot),
        Value::String(v) => Ok(Sql::Text(v)),
        _ => Err(Error::Snapshot),
    }
}

impl Store {
    pub async fn import_postgres(
        path: &Path,
        source: &str,
        file: File,
    ) -> Result<ImportReport, Error> {
        if !file.metadata().is_ok_and(|meta| meta.is_file()) {
            return Err(Error::Snapshot);
        }
        let store = Self::new_target(path).await?;
        let input = Snapshot {
            input: BufReader::new(file),
            line: String::new(),
        };
        let source = source.to_owned();
        let result = store
            .write(Priority::Normal, move |tx, clock| {
                input.copy(tx, &source, clock.now()?)
            })
            .await;
        let closed = store.close().await;
        let report = result?;
        closed?;
        Ok(report)
    }
}
