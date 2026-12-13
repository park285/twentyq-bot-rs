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
            ttl: Duration::from_secs(lifetime),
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
        let retention = Duration::from_mins(1).min(self.ttl);
        if windows.len() >= self.capacity && !windows.contains_key(&client) {
            windows.retain(|_, entry| now.saturating_duration_since(entry.start) < retention);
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
        assert_eq!(
            gate.authorize(&headers, ip).unwrap_err().status,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(
            gate.authorize(&headers, "203.0.113.1".parse().unwrap())
                .is_ok()
        );
        tokio::time::advance(Duration::from_mins(1)).await;
        assert!(gate.authorize(&headers, ip).is_ok());
        assert_eq!(
            gate.authorize(&headers, ip).unwrap_err().status,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[test]
    fn local_exceptions_require_a_direct_loopback_connection() {
        let gate = Gate::new(
            &Env::from_pairs([("RATE_LIMIT_REQUESTS_PER_MINUTE", "1")]),
            None,
        )
        .unwrap();
        let local = "127.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        assert!(gate.authorize(&headers, local).is_ok());
        assert_eq!(
            gate.authorize(&headers, "192.0.2.1".parse().unwrap())
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );
        for field in ["forwarded", "x-forwarded-for", "x-real-ip"] {
            headers.clear();
            headers.insert(field, HeaderValue::from_static("127.0.0.1"));
            assert_eq!(
                gate.authorize(&headers, local).unwrap_err().status,
                StatusCode::FORBIDDEN
            );
        }
    }

    #[test]
    fn forwarded_addresses_only_apply_to_declared_proxies() {
        let gate = Gate::new(
            &Env::from_pairs([(
                "TWENTYQ_RATE_LIMIT_TRUSTED_PROXIES",
                "::ffff:192.0.2.4,192.0.2.8/29",
            )]),
            None,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.1, 198.51.100.2, 192.0.2.9"),
        );
        headers.append("x-forwarded-for", HeaderValue::from_static("192.0.2.10"));
        assert!(
            gate.authorize(&headers, "127.0.0.1".parse().unwrap())
                .is_err()
        );
        assert!(
            gate.authorize(&HeaderMap::new(), "203.0.113.1".parse().unwrap())
                .is_err()
        );
        let expected: IpAddr = "198.51.100.2".parse().unwrap();
        assert_eq!(
            gate.client("192.0.2.4".parse().unwrap(), &headers),
            expected
        );
        let outside = "203.0.113.7".parse().unwrap();
        assert_eq!(gate.client(outside, &headers), outside);
    }

    #[tokio::test(start_paused = true)]
    async fn unauthenticated_flood_cannot_exhaust_valid_api_key_capacity() {
        let env = Env::from_pairs([
            ("RATE_LIMIT_REQUESTS_PER_MINUTE", "2"),
            ("RATE_LIMIT_CACHE_SIZE", "2"),
        ]);
        let gate = Gate::new(&env, Some(SecretString::new("secret".into()))).unwrap();
        let empty = HeaderMap::new();
        for host in ["203.0.113.1", "203.0.113.2"] {
            assert_eq!(
                gate.authorize(&empty, host.parse().unwrap())
                    .unwrap_err()
                    .status,
                StatusCode::UNAUTHORIZED
            );
        }
        assert_eq!(
            gate.authorize(&empty, "203.0.113.3".parse().unwrap())
                .unwrap_err()
                .status,
            StatusCode::TOO_MANY_REQUESTS
        );
        let mut valid = HeaderMap::new();
        valid.insert("x-api-key", HeaderValue::from_static("secret"));
        assert!(
            gate.authorize(&valid, "198.51.100.10".parse().unwrap())
                .is_ok()
        );
        assert!(
            gate.authorize(&valid, "198.51.100.11".parse().unwrap())
                .is_ok()
        );
    }
}
