use std::path::Path;

use templates::{Entry, Key, Scope};
use templates_sqlite::{Operation, SqliteStore};
use twentyq::message_templates;

use twentyq::store::{ReplayExport, Store};

const USAGE: &str = "usage: twentyq-state fresh PATH | check PATH | export-games SNAPSHOT NEW_FILE | export-replays SNAPSHOT NEW_FILE | export-failures SNAPSHOT NEW_FILE | templates init|status DB | templates migrate OLD NEW ID ACTOR REASON | templates operation DB ID | templates set DB BASE ID ACTOR REASON KEY FILE [ROOM] | templates rollback DB BASE ID ACTOR REASON TARGET";

#[tokio::main(flavor = "current_thread")]
async fn main() -> ResultBox<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, action, path, tail @ ..] if command == "templates" => {
            let action = action.to_str().ok_or(USAGE)?;
            let params: Vec<_> = tail
                .iter()
                .map(|value| value.to_str().ok_or(USAGE))
                .collect::<Result<_, _>>()?;
            templates(action, Path::new(path), &params).await?;
        }
        [action, path] if action == "fresh" => {
            Store::create(Path::new(path)).await?.close().await?;
            println!("fresh");
        }
        [action, path] if action == "check" => {
            let prefix = twentyq::command::configured_prefix(&envutil::Env::from_process())?;
            let origin = Store::inspect_with_prefix(Path::new(path), &prefix).await?;
            println!("{origin:?}");
        }
        [action, path, output] => {
            let (mode, label) = match action.to_str() {
                Some("export-games") => (ReplayExport::Totals, "games"),
                Some("export-replays") => (ReplayExport::Transcripts, "games"),
                Some("export-failures") => (ReplayExport::Failures, "failures"),
                _ => return Err(USAGE.into()),
            };
            let (written, skipped) = mode
                .write(Path::new(path), Path::new(output))
                .map_err(|error| error.to_string())?;
            println!("{label}={written} skipped={skipped}");
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

type ResultBox<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

enum TemplateCommand<'a> {
    Init,
    Migrate {
        target: &'a str,
        op: Operation,
    },
    Status,
    Operation(&'a str),
    Set {
        op: Operation,
        name: &'a str,
        file: &'a str,
        scope: Scope,
    },
    Rollback {
        op: Operation,
        target: i64,
    },
}

impl<'a> TemplateCommand<'a> {
    fn parse(action: &'a str, params: &[&'a str]) -> ResultBox<Self> {
        match (action, params) {
            ("init", []) => Ok(Self::Init),
            ("migrate", [target, id, actor, reason]) => Ok(Self::Migrate {
                target,
                op: Operation {
                    id: (*id).to_owned(),
                    expected_generation: 0,
                    actor: (*actor).to_owned(),
                    reason: (*reason).to_owned(),
                },
            }),
            ("status", []) => Ok(Self::Status),
            ("operation", [id]) => Ok(Self::Operation(id)),
            ("set", [base, id, actor, reason, name, file, room @ ..]) if room.len() <= 1 => {
                let op = Operation {
                    id: (*id).to_owned(),
                    expected_generation: base.parse()?,
                    actor: (*actor).to_owned(),
                    reason: (*reason).to_owned(),
                };
                let scope = match room {
                    [] => Scope::Global,
                    [id] if !id.is_empty() && id.trim() == *id => Scope::Room((*id).to_owned()),
                    _ => {
                        return Err(
                            "room ID must be nonempty without surrounding whitespace".into()
                        );
                    }
                };
                Ok(Self::Set {
                    op,
                    name,
                    file,
                    scope,
                })
            }
            ("rollback", [base, id, actor, reason, target]) => Ok(Self::Rollback {
                op: Operation {
                    id: (*id).to_owned(),
                    expected_generation: base.parse()?,
                    actor: (*actor).to_owned(),
                    reason: (*reason).to_owned(),
                },
                target: target.parse()?,
            }),
            _ => Err(USAGE.into()),
        }
    }
}

async fn templates(action: &str, path: &Path, params: &[&str]) -> ResultBox<()> {
    let command = TemplateCommand::parse(action, params)?;
    if matches!(command, TemplateCommand::Init) {
        message_templates::install(path).await?;
        return Ok(());
    }
    if let TemplateCommand::Migrate { target, op } = command {
        let publication = message_templates::migrate(path, Path::new(target), op).await?;
        println!("{}", serde_json::to_string(&publication)?);
        return Ok(());
    }
    message_templates::check_path(path)?;
    let store = SqliteStore::open(path, message_templates::contract()?).await?;
    let result = edit(&store, command).await;
    let close = store.close().await;
    let status = result?;
    close?;
    println!("{status}");
    Ok(())
}

async fn edit(store: &SqliteStore, command: TemplateCommand<'_>) -> ResultBox<String> {
    let publication = match command {
        TemplateCommand::Init | TemplateCommand::Migrate { .. } => unreachable!(),
        TemplateCommand::Status => {
            message_templates::check_scopes(store.snapshot().bundle())?;
            return Ok(serde_json::to_string(&store.status().await?)?);
        }
        TemplateCommand::Operation(id) => {
            return Ok(serde_json::to_string(&store.operation(id).await?)?);
        }
        TemplateCommand::Set {
            op,
            name,
            file,
            scope,
        } => {
            let body = std::fs::read_to_string(file)?;
            let mut bundle = store.bundle_at(op.expected_generation).await?;
            bundle.id = format!("edit/{}", op.id);
            let key = Key::new(name, "ko", "plain");
            bundle
                .entries
                .retain(|entry| entry.key != key || entry.scope != scope);
            bundle.entries.push(Entry { key, scope, body });
            message_templates::check_scopes(&bundle)?;
            store.publish(op, bundle).await?
        }
        TemplateCommand::Rollback { op, target } => {
            message_templates::check_scopes(&store.bundle_at(target).await?)?;
            store.rollback(op, target).await?
        }
    };
    Ok(serde_json::to_string(&publication)?)
}
