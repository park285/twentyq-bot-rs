use std::path::Path;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize, Serializer};
use sqlitedb::DbPath;
use templates::{Bundle, Catalog, Contract, Entry, Key, Scope, Spec};
use templates_sqlite::{Operation, Snapshot, SqliteStore};
use yaml_serde::Value;

use super::specs::MESSAGES;

#[cfg(test)]
mod tests;

const YAML: &str = include_str!("../../assets/game-messages.yml");
const CONTRACT: &str = "twentyq/ko/v2";
const V1_CONTRACT: &str = "twentyq/ko/v1";
const V2_ONLY: &[&str] = &["topic.category_path"];
const MAX_OUTPUT_BYTES: usize = 4 << 20;

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    compile(YAML).unwrap_or_else(|error| panic!("invalid built-in game messages: {error}"))
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    toon: yaml_serde::Mapping,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("template database has an existing file or SQLite companion file")]
    Occupied,
    #[error("inspect template database path")]
    Path(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] templates_sqlite::Error),
    #[error("invalid message YAML: {0}")]
    Yaml(#[from] yaml_serde::Error),
    #[error("invalid key or text at toon.{0}")]
    Entry(String),
    #[error(transparent)]
    Template(#[from] templates::Error),
}

fn key(name: &str) -> Key {
    Key::new(name, "ko", "plain")
}

fn flatten(
    table: yaml_serde::Mapping,
    prefix: &str,
    entries: &mut Vec<Entry>,
) -> Result<(), Error> {
    for (part, value) in table {
        let Value::String(part) = part else {
            return Err(Error::Entry(prefix.to_owned()));
        };
        if part.trim().is_empty() || part.contains('.') {
            return Err(Error::Entry(format!("{prefix}{part}")));
        }
        let name = format!("{prefix}{part}");
        match value {
            Value::Mapping(children) if !children.is_empty() => {
                flatten(children, &format!("{name}."), entries)?;
            }
            Value::String(body) => entries.push(Entry {
                key: key(&name),
                scope: Scope::Base,
                body,
            }),
            _ => return Err(Error::Entry(name)),
        }
    }
    Ok(())
}

fn build_contract<'a>(
    id: &str,
    items: impl Iterator<Item = &'a (&'static str, &'static [&'static str])>,
) -> Result<Contract, templates::Error> {
    let specs = items.map(|(name, variables)| {
        let mut spec = Spec::simple(key(name), variables);
        spec.max_output_bytes = MAX_OUTPUT_BYTES;
        spec
    });
    Contract::new(id, specs)
}

pub fn contract() -> Result<Contract, templates::Error> {
    build_contract(CONTRACT, MESSAGES.iter())
}

pub fn v1_contract() -> Result<Contract, templates::Error> {
    build_contract(
        V1_CONTRACT,
        MESSAGES.iter().filter(|(name, _)| !V2_ONLY.contains(name)),
    )
}

pub fn defaults(yaml: &str) -> Result<Bundle, Error> {
    let document: Document = yaml_serde::from_str(yaml)?;
    let mut entries = Vec::with_capacity(MESSAGES.len());
    flatten(document.toon, "", &mut entries)?;
    Ok(Bundle {
        id: "game-messages".into(),
        contract_id: CONTRACT.into(),
        defaults_ref: "assets/game-messages.yml".into(),
        entries,
    })
}

fn compile(yaml: &str) -> Result<Catalog, Error> {
    Ok(contract()?.validate(defaults(yaml)?)?)
}

pub(crate) fn valid_game_path(path: &Path) -> bool {
    path.is_absolute()
        && independent_files(path)
        && path.file_name().is_some_and(|name| {
            !matches!(
                name.as_encoded_bytes(),
                b"templates.db"
                    | b"templates.db-wal"
                    | b"templates.db-shm"
                    | b"templates.db-journal"
                    | b"templates.db.lock"
            )
        })
}

const COMPANIONS: [&str; 4] = ["-wal", "-shm", "-journal", ".lock"];

pub(crate) fn independent_files(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::iter::once("").chain(COMPANIONS).all(|suffix| {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::symlink_metadata(file) {
            Ok(info) => info.is_file() && info.nlink() == 1,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }
    })
}

pub fn check_path(path: &Path) -> Result<(), Error> {
    let name = path.file_name().ok_or(Error::Occupied)?.as_encoded_bytes();
    if !independent_files(path)
        || matches!(name, b"game.db")
        || COMPANIONS
            .iter()
            .any(|suffix| name.ends_with(suffix.as_bytes()))
    {
        return Err(Error::Occupied);
    }
    Ok(())
}

pub fn check_scopes(bundle: &Bundle) -> Result<(), Error> {
    for entry in &bundle.entries {
        if matches!(&entry.scope, Scope::Channel(_))
            || matches!(&entry.scope, Scope::Room(id) if id.is_empty() || id.trim() != id)
        {
            return Err(Error::Entry(entry.key.name.clone()));
        }
    }
    Ok(())
}

fn check_new_path(path: &Path) -> Result<(), Error> {
    check_path(path)?;
    for suffix in std::iter::once("").chain(COMPANIONS) {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        match std::fs::symlink_metadata(file) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => return Err(Error::Occupied),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn check_create_operation(op: &Operation) -> Result<(), Error> {
    if op.expected_generation != 0
        || [&op.id, &op.actor, &op.reason]
            .into_iter()
            .any(|value| value.trim().is_empty() || value.contains('\0'))
    {
        return Err(templates_sqlite::Error::InvalidOperation.into());
    }
    Ok(())
}

pub async fn install(path: &Path) -> Result<(), Error> {
    check_new_path(path)?;
    let store = SqliteStore::create(
        path,
        contract()?,
        defaults(YAML)?,
        Operation {
            id: "built-in".into(),
            expected_generation: 0,
            actor: "twentyq-state".into(),
            reason: "initial game messages".into(),
        },
    )
    .await?;
    store.close().await?;
    Ok(())
}

pub async fn migrate(
    source: &Path,
    target: &Path,
    op: Operation,
) -> Result<templates_sqlite::Publication, Error> {
    check_path(source)?;
    check_new_path(target)?;
    let _ = DbPath::try_from(source).map_err(templates_sqlite::Error::from)?;
    let _ = DbPath::try_from(target).map_err(templates_sqlite::Error::from)?;
    check_create_operation(&op)?;
    let old_store = SqliteStore::open(source, v1_contract()?).await?;
    let old = old_store.snapshot().bundle().clone();
    old_store.close().await?;
    check_scopes(&old)?;
    let mut bundle = defaults(YAML)?;
    bundle.id = format!("migrate/{}", op.id);
    bundle.entries.extend(
        old.entries
            .into_iter()
            .filter(|entry| !matches!(entry.scope, Scope::Base)),
    );
    check_scopes(&bundle)?;
    let op_id = op.id.clone();
    let created = SqliteStore::create(target, contract()?, bundle, op).await?;
    let receipt = created.operation(&op_id).await;
    let closed = created.close().await;
    let receipt = receipt?;
    closed?;
    receipt.ok_or_else(|| Error::Entry(op_id))
}

pub async fn load(path: &Path) -> Result<Arc<Snapshot>, Error> {
    check_path(path)?;
    let store = SqliteStore::open(path, contract()?).await?;
    let snapshot = store.snapshot();
    store.close().await?;
    check_scopes(snapshot.bundle())?;
    Ok(snapshot)
}

struct Arguments<'a>(&'a [(&'a str, &'a str)]);

impl Serialize for Arguments<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().copied())
    }
}

pub(crate) type Rendered<T = String> = Result<T, templates::Error>;

pub(crate) struct Messages<'a>(templates::View<'a>);

impl<'a> Messages<'a> {
    pub(crate) fn published(snapshot: &'a Snapshot, room: &str) -> Self {
        Self(snapshot.for_room(room, "ko", "plain"))
    }

    pub(crate) fn embedded(room: &str) -> Self {
        Self(CATALOG.for_room(room, "ko", "plain"))
    }

    pub(crate) fn render(&self, name: &str, replacements: &[(&str, &str)]) -> Rendered {
        self.0.render_key(name, &Arguments(replacements))
    }

    pub(crate) fn waiting(&self, key: &'static str) -> crate::turn::WaitingNotice {
        crate::turn::WaitingNotice {
            key,
            text: self.fixed(key),
        }
    }

    pub(crate) fn fixed(&self, name: &str) -> String {
        self.0
            .render_key(name, &())
            .expect("validated message without variables")
    }

    pub(crate) fn topic_title(&self, topic: &crate::game::Topic) -> Rendered {
        let parent = topic.category.topic_label();
        match topic.subcategory() {
            Some(subcategory) => self.render(
                "topic.category_path",
                &[("parent", parent), ("subcategory", subcategory)],
            ),
            None => Ok(parent.to_owned()),
        }
    }
}

#[cfg(test)]
pub(crate) fn sample() -> Messages<'static> {
    Messages::embedded("test")
}
