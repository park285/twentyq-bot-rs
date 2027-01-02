use super::error::Error;
use envutil::Env;
use gate::{Fault, Gate};
use http::StatusCode;

mod dispatch;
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

impl Fault {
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
}
