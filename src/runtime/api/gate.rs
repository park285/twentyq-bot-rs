use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::Duration;

use envutil::{Env, SecretString};
use http::{HeaderMap, StatusCode};
use ipnet::IpNet;
use tokio::time::Instant;

use super::{Fault, header};
use crate::runtime::Error;

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Identity {
    Authorized,
    Client(IpAddr),
}

struct Window {
    start: Instant,
    used: u32,
}

pub(super) struct Gate {
    key: Option<SecretString>,
    clients: Mutex<HashMap<Identity, Window>>,
    trusted: Vec<IpNet>,
    limit: u32,
    capacity: usize,
    ttl: Duration,
}

impl Gate {
    pub fn new(env: &Env, key: Option<SecretString>) -> Result<Self, Error> {
        let rate = env.parse_or("RATE_LIMIT_REQUESTS_PER_MINUTE", 120i32)?;
        let capacity = env.parse_or("RATE_LIMIT_CACHE_SIZE", 10_000usize)?;
        let lifetime = env.parse_or("RATE_LIMIT_CACHE_TTL_SECONDS", 120u64)?;
        if capacity == 0
            || lifetime < 60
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
                    .or_else(|_| s.parse::<IpAddr>().map(IpNet::from))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Error::Config)?;
        Ok(Self {
            key,
            clients: Mutex::default(),
            trusted,
            limit: u32::try_from(rate).unwrap_or_default(),
            capacity,
            ttl: Duration::from_secs(lifetime),
        })
    }

    fn client(&self, mut peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        let trusted = |ip| self.trusted.iter().any(|net| net.contains(&ip));
        let Some(forwarded) = header(headers, "x-forwarded-for") else {
            return peer;
        };
        for item in forwarded.rsplit(',') {
            if !trusted(peer) {
                break;
            }
            let Ok(ip) = item.trim().parse::<IpAddr>() else {
                break;
            };
            peer = ip.to_canonical();
        }
        peer
    }

    fn consume(&self, id: Identity) -> bool {
        if self.limit == 0 {
            return true;
        }
        let now = Instant::now();
        let Ok(mut windows) = self.clients.lock() else {
            return false;
        };
        if id != Identity::Authorized
            && windows.len() >= self.capacity
            && !windows.contains_key(&id)
        {
            windows.retain(|_, entry| now.saturating_duration_since(entry.start) < self.ttl);
            if windows.len() >= self.capacity {
                return false;
            }
        }
        let window = windows.entry(id).or_insert(Window {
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
        let authenticated = self.key.as_ref().is_some_and(|key| {
            header(headers, "x-api-key")
                .is_some_and(|provided| httputil::constant_time_eq(provided, key.expose()))
        });
        let identity = if authenticated {
            Identity::Authorized
        } else {
            Identity::Client(self.client(remote.to_canonical(), headers))
        };
        if !self.consume(identity) {
            return Err(Fault::new(
                StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMIT_EXCEEDED",
                "Too many requests",
            ));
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

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[tokio::test(start_paused = true)]
    async fn limits_are_separate_for_valid_keys_and_observed_clients() {
        let env = Env::from_pairs([
            ("TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES", "192.0.2.0/24"),
            ("RATE_LIMIT_REQUESTS_PER_MINUTE", "1"),
        ]);
        let gate = Gate::new(&env, Some(SecretString::new("local".into()))).unwrap();
        let ip: IpAddr = "192.0.2.4".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.1, 192.0.2.9"),
        );
        assert_eq!(
            gate.authorize(&headers, ip).unwrap_err().status,
            StatusCode::UNAUTHORIZED
        );
        headers.insert("x-api-key", HeaderValue::from_static("unauthorized"));
        assert_eq!(
            gate.authorize(&headers, ip).unwrap_err().status,
            StatusCode::TOO_MANY_REQUESTS
        );
        headers.insert("x-api-key", HeaderValue::from_static("local"));
        assert!(gate.authorize(&headers, ip).is_ok());
        assert_eq!(
            gate.authorize(&headers, "203.0.113.1".parse().unwrap())
                .unwrap_err()
                .status,
            StatusCode::TOO_MANY_REQUESTS
        );
        tokio::time::advance(Duration::from_mins(1)).await;
        assert!(gate.authorize(&headers, ip).is_ok());
    }

    #[test]
    fn forwarded_addresses_only_apply_to_declared_proxies() {
        let gate = Gate::new(
            &Env::from_pairs([(
                "TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES",
                "192.0.2.4,192.0.2.8/29",
            )]),
            None,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.1, 198.51.100.2, 192.0.2.9"),
        );
        let expected: IpAddr = "198.51.100.2".parse().unwrap();
        assert_eq!(
            gate.client("192.0.2.4".parse().unwrap(), &headers),
            expected
        );
        let outside = "203.0.113.7".parse().unwrap();
        assert_eq!(gate.client(outside, &headers), outside);
    }
}
