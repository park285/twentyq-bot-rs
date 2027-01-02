use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use envutil::{Env, SecretString};
use http::{HeaderMap, StatusCode};
use ipnet::IpNet;
use tokio::time::Instant;

use crate::runtime::error::Error;

pub(super) struct Fault {
    pub(super) status: StatusCode,
    pub(super) code: &'static str,
    pub(super) message: Option<&'static str>,
}

impl Fault {
    pub(super) const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self {
            status,
            code,
            message: Some(message),
        }
    }
    pub(super) const fn plain(status: StatusCode, code: &'static str) -> Self {
        Self {
            status,
            code,
            message: None,
        }
    }
}

pub(super) fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let first = values.next()?.to_str().ok()?.trim();
    (!first.is_empty() && values.next().is_none()).then_some(first)
}

struct Window {
    start: Instant,
    used: u32,
}

pub(super) struct Gate {
    key: Option<SecretString>,
    authorized: Mutex<HashMap<IpAddr, Window>>,
    unauthenticated: Mutex<HashMap<IpAddr, Window>>,
    trusted: Vec<IpNet>,
    limit: u32,
    capacity: usize,
}

impl Gate {
    pub fn new(env: &Env, key: Option<SecretString>) -> Result<Self, Error> {
        let rate = env.parse_or("RATE_LIMIT_REQUESTS_PER_MINUTE", 120i32)?;
        let capacity = env.parse_or("RATE_LIMIT_CACHE_SIZE", 10_000usize)?;
        if capacity == 0
            || (rate <= 0 && !env.bool("RATE_LIMIT_DISABLED_EXPLICITLY")?.unwrap_or(false))
        {
            return Err(Error::Config);
        }
        let trusted = env
            .parse::<String>("TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES")?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(|s| {
                s.parse::<IpNet>()
                    .map(canonical_net)
                    .or_else(|_| s.parse::<IpAddr>().map(|ip| IpNet::from(ip.to_canonical())))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Config)?;
        Ok(Self {
            key,
            authorized: Mutex::default(),
            unauthenticated: Mutex::default(),
            trusted,
            limit: u32::try_from(rate).unwrap_or_default(),
            capacity,
        })
    }

    fn client(&self, mut peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let fields = headers.get_all("x-forwarded-for");
        let hops = fields
            .iter()
            .rev()
            .map_while(|field| field.to_str().ok())
            .flat_map(|value| value.rsplit(','));
        for item in hops {
            if !self.trusted.iter().any(|net| net.contains(&peer)) {
                break;
            }
            let Ok(ip) = item.trim().parse::<IpAddr>() else {
                break;
            };
            peer = ip.to_canonical();
        }
        peer
    }

    fn is_throttled(&self, pool: &Mutex<HashMap<IpAddr, Window>>, client: IpAddr) -> bool {
        if self.limit == 0 {
            return false;
        }
        let now = Instant::now();
        let Ok(windows) = pool.lock() else {
            return true;
        };
        windows.get(&client).is_some_and(|window| {
            now.saturating_duration_since(window.start) < Duration::from_mins(1)
                && window.used >= self.limit
        })
    }

    fn consume(&self, pool: &Mutex<HashMap<IpAddr, Window>>, client: IpAddr) -> bool {
        if self.limit == 0 {
            return true;
        }
        let now = Instant::now();
        let Ok(mut windows) = pool.lock() else {
            return false;
        };
        if windows.len() >= self.capacity && !windows.contains_key(&client) {
            windows.retain(|_, entry| {
                now.saturating_duration_since(entry.start) < Duration::from_mins(1)
            });
            if windows.len() >= self.capacity {
                return false;
            }
        }
        let window = windows.entry(client).or_insert(Window {
            start: now,
            used: 0,
        });
        if now.saturating_duration_since(window.start) >= Duration::from_mins(1) {
            *window = Window {
                start: now,
                used: 0,
            };
        }
        if window.used >= self.limit {
            return false;
        }
        window.used += 1;
        true
    }

    pub fn authorize(&self, headers: &HeaderMap, remote: IpAddr) -> Result<(), Fault> {
        let remote = remote.to_canonical();
        if self.key.is_none()
            && (!remote.is_loopback()
                || headers.keys().any(|key| {
                    matches!(key.as_str(), "forwarded" | "x-real-ip")
                        || key.as_str().starts_with("x-forwarded-")
                }))
        {
            return Err(Fault::plain(StatusCode::FORBIDDEN, "forbidden"));
        }
        let client = self.client(remote, headers);
        let rate_limited = || {
            Err(Fault::new(
                StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMIT_EXCEEDED",
                "Too many requests",
            ))
        };
        if self.key.is_some() && self.is_throttled(&self.unauthenticated, client) {
            return rate_limited();
        }
        let authenticated = self.key.as_ref().is_some_and(|key| {
            header(headers, "x-api-key")
                .is_some_and(|provided| httputil::constant_time_eq(provided, key.expose()))
        });
        let pool = if authenticated || self.key.is_none() {
            &self.authorized
        } else {
            &self.unauthenticated
        };
        if !self.consume(pool, client) {
            return rate_limited();
        }
        if self.key.is_some() && !authenticated {
            return Err(Fault::new(
                StatusCode::UNAUTHORIZED,
                "UNAUTHORIZED",
                "Invalid or missing API key",
            ));
        }
        Ok(())
    }
}

fn canonical_net(net: IpNet) -> IpNet {
    match net {
        IpNet::V6(v6) => match v6.addr().to_ipv4_mapped() {
            Some(v4) if v6.prefix_len() >= 96 => IpNet::V4(
                ipnet::Ipv4Net::new(v4, v6.prefix_len() - 96).unwrap_or_else(|_| v4.into()),
            ),
            _ => IpNet::V6(v6),
        },
        IpNet::V4(v4) => IpNet::V4(v4),
    }
}

#[cfg(test)]
mod tests;
