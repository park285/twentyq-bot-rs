use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant, SystemTime, UNIX_EPOCH};

use super::error::Error;

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    wall: i64,
    at: StdInstant,
}

#[derive(Clone)]
pub(super) struct Clock {
    pub(super) read: fn() -> SystemTime,
    pub(super) mono: fn() -> StdInstant,
    pub(super) anchor: Arc<Mutex<Option<Anchor>>>,
    #[cfg(test)]
    pub(super) millis: Arc<std::sync::atomic::AtomicI64>,
}

impl Clock {
    pub(super) fn system() -> Self {
        Self {
            read: SystemTime::now,
            mono: StdInstant::now,
            anchor: Arc::default(),
            #[cfg(test)]
            millis: Arc::default(),
        }
    }

    pub(super) fn now(&self) -> Result<i64, Error> {
        #[cfg(test)]
        {
            let now = self.millis.load(std::sync::atomic::Ordering::Relaxed);
            if now > 0 {
                return Ok(now);
            }
        }
        let elapsed = (self.read)()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Time)?;
        let wall = i64::try_from(elapsed.as_millis()).map_err(|_| Error::Time)?;
        let at = (self.mono)();
        let mut guard = self
            .anchor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = match *guard {
            None => {
                *guard = Some(Anchor { wall, at });
                wall
            }
            Some(prev) => Self::advance(&mut guard, prev, wall, at)?,
        };
        Ok(now)
    }

    fn advance(
        guard: &mut Option<Anchor>,
        prev: Anchor,
        wall: i64,
        at: StdInstant,
    ) -> Result<i64, Error> {
        let delta = i64::try_from(at.saturating_duration_since(prev.at).as_millis())
            .map_err(|_| Error::Time)?;
        let stepped = prev.wall.checked_add(delta).ok_or(Error::Time)?;
        if wall > stepped {
            *guard = Some(Anchor { wall, at });
            Ok(wall)
        } else if delta > 0 {
            let step = Duration::from_millis(u64::try_from(delta).map_err(|_| Error::Time)?);
            *guard = Some(Anchor {
                wall: stepped,
                at: prev.at.checked_add(step).unwrap_or(at),
            });
            Ok(stepped)
        } else {
            Ok(prev.wall)
        }
    }
}

pub(super) fn deadline(now: i64, ttl: Duration) -> Result<i64, Error> {
    let millis = i64::try_from(ttl.as_millis()).map_err(|_| Error::Time)?;
    if millis == 0 {
        return Err(Error::Time);
    }
    now.checked_add(millis).ok_or(Error::Time)
}
