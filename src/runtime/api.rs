use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use envutil::Env;
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use http_body::Body;
use http_body_util::Full;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{
    Error, Service,
    ingress::{Reply, response},
};
use crate::store::{
    self,
    api::{Page, Read, Write},
};
use gate::Gate;

mod gate;
mod input;
mod output;

const MIN_REMOTE_KEY_BYTES: usize = 32;

pub(super) struct Api {
    public: Gate,
    admin: Gate,
    admin_h3: bool,
}

impl Api {
    pub fn load(env: &Env, local: bool) -> Result<Self, Error> {
        let enforce = env.bool("TWENTYQ_REQUIRE_STATIC_SECRETS")?.unwrap_or(false);
        let public = env.secret("TWENTYQ_API_KEY")?;
        let admin = env.secret("ADMIN_API_KEY")?;
        let admin_enabled = env.bool("ADMIN_AUTH_ENABLED")?.unwrap_or(true);
        let allow_remote_admin_h3 = env.bool("TWENTYQ_ADMIN_H3_ENABLED")?.unwrap_or(false);
        let strong_admin_key = admin.as_ref().is_some_and(|key| {
            key.expose().len() >= MIN_REMOTE_KEY_BYTES
                && !key.expose().chars().any(char::is_whitespace)
        });
        if public.is_none()
            && (!local
                || enforce
                || !env
                    .bool("TWENTYQ_API_AUTH_DISABLED_FOR_LOCAL")?
                    .unwrap_or(false))
            || (admin_enabled && admin.is_none())
            || (!admin_enabled
                && (!local
                    || enforce
                    || !env.bool("ADMIN_AUTH_DISABLED_EXPLICITLY")?.unwrap_or(false)))
            || (allow_remote_admin_h3 && (!admin_enabled || !strong_admin_key))
        {
            return Err(Error::Config);
        }
        Ok(Self {
            public: Gate::new(env, public)?,
            admin: Gate::new(env, admin.filter(|_| admin_enabled))?,
            admin_h3: local || allow_remote_admin_h3,
        })
    }
}

struct Fault {
    status: StatusCode,
    code: &'static str,
    message: Option<&'static str>,
}

impl Fault {
    const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message: Some(message),
        }
    }
    const fn plain(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            message: None,
        }
    }
    const fn internal() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "operation failed",
        )
    }
    const fn invalid() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "invalid request",
        )
    }
    const fn missing() -> Self {
        Self::plain(StatusCode::NOT_FOUND, "not_found")
    }
    const fn method() -> Self {
        Self::plain(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
    }
    fn response(self) -> Reply {
        let mut body = json!({"error":self.code});
        if let Some(message) = self.message {
            body["message"] = message.into();
        }
        json_response(self.status, &body)
    }
}

impl From<store::Error> for Fault {
    fn from(error: store::Error) -> Self {
        if matches!(error, store::Error::Fenced) {
            return Self::plain(StatusCode::CONFLICT, "SESSION_BUSY");
        }
        Self::internal()
    }
}

fn json_response(status: StatusCode, body: &Value) -> Reply {
    let mut result = response(status, "{}");
    *result.body_mut() = Full::new(Bytes::from(body.to_string()));
    result
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?.trim();
    (!first.is_empty() && values.next().is_none()).then_some(first)
}

fn valid_identifier(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
        && !s.contains("..")
        && !["javascript:", "data:"].iter().any(|word| {
            s.get(..word.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(word))
        })
}

fn session_header(headers: &HeaderMap) -> Option<(&str, &str)> {
    let mut values = headers.get_all("x-session-id").iter();
    let raw = values.next()?.as_bytes();
    if values.next().is_some() {
        return None;
    }
    let key = std::str::from_utf8(raw).ok()?;
    let room = crate::scope::Scope::session_room(key)?;
    (key != room
        || valid_identifier(key)
        || !key.is_ascii() && key.chars().all(char::is_alphanumeric))
    .then_some((key, room))
}

fn parameter(uri: &Uri, key: &str) -> Option<String> {
    form_urlencoded::parse(uri.query()?.as_bytes()).find_map(|(name, value)| {
        (name == key)
            .then(|| value.trim().to_owned())
            .filter(|v| !v.is_empty())
    })
}

fn page(uri: &Uri) -> Page {
    let number = |name| {
        parameter(uri, name)
            .and_then(|n| n.parse::<i64>().ok())
            .filter(|n| *n > 0)
    };
    Page {
        limit: number("limit").unwrap_or(50).min(100),
        offset: number("offset").unwrap_or_default(),
    }
}

fn session_key(key: &str) -> Result<&str, Fault> {
    crate::scope::Scope::session_room(key).ok_or_else(Fault::invalid)?;
    Ok(key)
}

fn admin_read(path: &[&str], uri: &Uri) -> Result<Read, Fault> {
    let page = page(uri);
    Ok(match path {
        ["stats"] => Read::Summary,
        ["stats", "categories"] => Read::Categories,
        ["sessions"] => Read::Sessions(page),
        ["sessions", key] => Read::Session(session_key(key)?.into()),
        ["games"] => Read::Games {
            page,
            room: parameter(uri, "chatId").map(|id| crate::scope::Scope::room_id(&id)),
        },
        ["games", key] => Read::Game(key.trim().into()),
        ["leaderboard"] => Read::Leaderboard(page),
        ["synonyms"] => Read::Synonyms {
            query: parameter(uri, "q")
                .as_deref()
                .map(input::synonym_query)
                .transpose()?
                .unwrap_or_default(),
            page,
        },
        ["nicknames"] => Read::Nicknames(page),
        ["users", "stats"] => Read::Users(page),
        ["users", id, "stats"] => Read::User((*id).into()),
        ["audits"] => Read::Audits(page),
        ["refunds"] => Read::Refunds(page),
        _ => return Err(Fault::missing()),
    })
}

const fn missing(query: &Read) -> Fault {
    match query {
        Read::Session(_) => Fault::new(
            StatusCode::NOT_FOUND,
            "SESSION_NOT_FOUND",
            "session not found",
        ),
        Read::User(_) => Fault::new(
            StatusCode::NOT_FOUND,
            "USER_STATS_NOT_FOUND",
            "user stats not found",
        ),
        Read::Game(_) => Fault::new(StatusCode::NOT_FOUND, "GAME_NOT_FOUND", "game not found"),
        Read::Personal { .. } => Fault::plain(StatusCode::NOT_FOUND, "user stats not found"),
        _ => Fault::missing(),
    }
}

async fn change<B: Body<Data = Bytes> + Send>(
    path: &[&str],
    method: &Method,
    body: B,
) -> Result<Write, Fault> {
    match (method, path) {
        (&Method::DELETE, ["sessions", name]) => Ok(Write::Clear(session_key(name)?.into())),
        (&Method::DELETE, ["synonyms", name]) => Ok(Write::Delete(input::legacy_synonym(name)?)),
        (&Method::DELETE, ["users", id, "stats"]) => Ok(Write::Reset((*id).into())),
        (&Method::POST, ["sessions", "cleanup"]) => Ok(Write::Expired),
        (&Method::POST, ["synonyms"]) => input::synonyms(body).await,
        (&Method::POST, ["games", session, "audit"]) => input::audit(session, body).await,
        (&Method::POST, ["games", session, "refund"]) => input::refund(session, body).await,
        _ => Err(Fault::method()),
    }
}

impl Service {
    pub(super) async fn api<B: Body<Data = Bytes> + Send>(
        self: Arc<Self>,
        req: Request<B>,
        remote: IpAddr,
    ) -> Reply {
        match self.route(req, remote).await {
            Ok(reply) => reply,
            Err(error) => error.response(),
        }
    }

    async fn mutate<B: Body<Data = Bytes> + Send>(
        &self,
        path: &[&str],
        method: &Method,
        body: B,
    ) -> Result<Reply, Fault> {
        let mut action = timeout(Duration::from_secs(10), change(path, method, body))
            .await
            .map_err(|_| {
                Fault::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "INVALID_REQUEST",
                    "request body timed out",
                )
            })??;
        let synonyms = matches!(action, Write::Upsert(_));
        if let Write::Upsert(batch) = &mut action
            && !batch.resolve(|name| self.bot.canonical_topic(name))
        {
            return Err(Fault::invalid());
        }
        let result = self.store.update(action).await.map_err(|error| {
            if synonyms && matches!(error, store::Error::InvalidData) {
                Fault::invalid()
            } else {
                error.into()
            }
        })?;
        Ok(json_response(StatusCode::OK, &output::updated(result)))
    }

    async fn read(&self, read: Read) -> Result<Reply, Fault> {
        let absent = missing(&read);
        let answer = self.store.view(read).await?.ok_or(absent)?;
        Ok(json_response(StatusCode::OK, &output::view(answer)?))
    }

    async fn public_read(&self, path: &[&str], headers: &HeaderMap) -> Result<Reply, Fault> {
        match path {
            ["riddles"] => {
                let (scope, room) = session_header(headers)
                    .ok_or_else(|| Fault::plain(StatusCode::BAD_REQUEST, "invalid_request"))?;
                let round = self
                    .store
                    .round_state(scope.to_owned(), String::new())
                    .await?
                    .ok_or_else(|| Fault::plain(StatusCode::NOT_FOUND, "session_not_found"))?;
                let text = self
                    .bot
                    .messages(room)
                    .round(&round)
                    .status_text()
                    .map_err(|_| Fault::internal())?;
                Ok(json_response(StatusCode::OK, &json!({"status":text})))
            }
            ["stats", "rooms", room, "users", user] => {
                if header(headers, "x-user-id").filter(|s| s.len() <= 128 && valid_identifier(s))
                    != Some(user)
                {
                    return Err(Fault::plain(
                        StatusCode::FORBIDDEN,
                        "forbidden: caller may only read its own stats",
                    ));
                }
                self.read(Read::Personal {
                    room: crate::scope::Scope::room_id(room),
                    user: (*user).into(),
                })
                .await
            }
            _ => Err(Fault::missing()),
        }
    }

    async fn route<B: Body<Data = Bytes> + Send>(
        &self,
        req: Request<B>,
        remote: IpAddr,
    ) -> Result<Reply, Fault> {
        let (parts, body) = req.into_parts();
        let segments = parts
            .uri
            .path()
            .split('/')
            .skip(1)
            .map(|p| {
                percent_decode_str(p)
                    .decode_utf8()
                    .map_err(|_| Fault::invalid())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let path = segments.iter().map(AsRef::as_ref).collect::<Vec<&str>>();
        if !valid_path(&parts.method, &path) {
            return Err(Fault::missing());
        }
        let read = match path.as_slice() {
            ["api", "twentyq", tail @ ..] => {
                if !matches!(tail, ["riddles"] | ["stats", "rooms", _, "users", _]) {
                    return Err(Fault::missing());
                }
                if parts.method != Method::GET {
                    return Err(Fault::method());
                }
                self.api.public.authorize(&parts.headers, remote)?;
                return self.public_read(tail, &parts.headers).await;
            }
            ["admin", tail @ ..] if self.api.admin_h3 || parts.version != http::Version::HTTP_3 => {
                self.api.admin.authorize(&parts.headers, remote)?;
                if parts.method != Method::GET {
                    return self.mutate(tail, &parts.method, body).await;
                }
                if tail == ["ready"] {
                    return Ok(self.ready().await);
                }
                admin_read(tail, &parts.uri)?
            }
            _ => return Err(Fault::missing()),
        };
        self.read(read).await
    }
}

fn valid_path(method: &Method, path: &[&str]) -> bool {
    if path.iter().any(|s| s.is_empty()) {
        return false;
    }
    match (method, path) {
        (&Method::DELETE, ["admin", "synonyms", _])
        | (&Method::GET | &Method::DELETE, ["admin", "users", _, "stats"]) => true,
        _ => !path.iter().any(|s| s.chars().any(char::is_control)),
    }
}
