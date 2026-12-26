//! How often somebody may ask. In memory: a restart forgets it, which does no harm.

use crate::Fault;
use freeink_sync::wire::Problem;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Who {
    /// Somebody who has not signed in.
    Address(IpAddr),
    /// Somebody who tries to sign in as this user.
    User(String),
    Account(i64),
}

impl Who {
    /// How many requests at once, and how many more in a second.
    fn allowed(&self) -> (f64, f64) {
        match self {
            Self::Address(_) | Self::User(_) => (30.0, 0.2),
            Self::Account(_) => (3000.0, 50.0),
        }
    }

    /// One customer of an IPv6 provider has at least 2^64 addresses.
    pub fn address(ip: IpAddr) -> Self {
        Self::Address(match ip.to_canonical() {
            IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() >> 64 << 64).into()),
            v4 => v4,
        })
    }
}

#[derive(Default)]
pub struct Limits {
    /// For tests, which are faster than any user.
    pub off: bool,
    left: Mutex<HashMap<Who, (f64, Instant)>>,
}

impl Limits {
    pub fn check(&self, who: Who) -> Result<(), Fault> {
        self.check_at(who, Instant::now())
    }

    fn check_at(&self, who: Who, now: Instant) -> Result<(), Fault> {
        if self.off {
            return Ok(());
        }
        let mut all = self.left.lock().unwrap_or_else(PoisonError::into_inner);
        let left = |who: &Who, (left, at): &(f64, Instant)| {
            let (most, more) = who.allowed();
            (left + now.duration_since(*at).as_secs_f64() * more).min(most)
        };
        if all.len() > 100_000 {
            all.retain(|who, state| left(who, state) < who.allowed().0);
        }
        let state = all.entry(who.clone()).or_insert((who.allowed().0, now));
        *state = (left(&who, state), now);
        if state.0 < 1.0 {
            return Err(Fault::Say(
                Problem::TooManyRequests,
                "Too many requests. Try again in a minute",
            ));
        }
        state.0 -= 1.0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn somebody_who_asks_too_often_has_to_wait() {
        let (limits, now) = (Limits::default(), Instant::now());
        let ip = |text: &str| Who::address(text.parse().unwrap());
        for _ in 0..30 {
            limits.check_at(ip("2001:db8::1"), now).unwrap();
        }
        assert!(
            limits.check_at(ip("2001:db8::2"), now).is_err(),
            "same network"
        );
        limits.check_at(ip("2001:db8:0:1::1"), now).unwrap();
        limits.check_at(ip("192.0.2.1"), now).unwrap();
        let later = now + Duration::from_secs(6);
        limits.check_at(ip("2001:db8::2"), later).unwrap();
        assert!(limits.check_at(ip("2001:db8::2"), later).is_err());
    }
}
