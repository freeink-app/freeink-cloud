//! How often somebody may ask. In memory: a restart forgets it, which does no harm.

use crate::Fault;
use freeink_sync::wire::Problem;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Who {
    /// Somebody who has not signed in.
    Address(IpAddr),
    /// Somebody who tries to sign in as this user, from anywhere.
    User(String),
    /// The same from one address, which gets less. So it takes many to keep a user out.
    Guess(String, IpAddr),
    Account(i64),
    /// A device that is signed in, but has to prove more. It may be stolen.
    Proof(i64),
}

impl Who {
    /// How many requests at once, and how many more in a second.
    fn allowed(&self) -> (f64, f64) {
        match self {
            Self::Address(_) => (30.0, 0.2),
            Self::User(_) => (30.0, 0.02),
            Self::Guess(..) | Self::Proof(_) => (10.0, 0.003),
            Self::Account(_) => (3000.0, 50.0),
        }
    }
}

/// One customer of an IPv6 provider has at least 2^64 addresses.
pub fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() >> 64 << 64).into()),
        v4 => v4,
    }
}

/// So many requests one account may have at once, those that wait for news among them. A body or an
/// answer may take 2 MB each.
pub const AT_ONCE: usize = 40;

/// A request of an account that is not over yet.
pub struct Busy {
    all: Arc<Mutex<HashMap<i64, AtOnce>>>,
    account: i64,
    pub turn: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct AtOnce {
    count: usize,
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(of_account) = all.get_mut(&self.account) {
            of_account.count -= 1;
            if of_account.count == 0 {
                all.remove(&self.account);
            }
        }
    }
}

#[derive(Default)]
pub struct Limits {
    /// For tests, which are faster than any user.
    pub off: bool,
    left: Mutex<HashMap<Who, (f64, Instant)>>,
    busy: Arc<Mutex<HashMap<i64, AtOnce>>>,
}

const TOO_MANY: Fault = Fault::Say(
    Problem::TooManyRequests,
    "Too many requests. Try again in some minutes",
);

impl Limits {
    pub fn check(&self, who: Who) -> Result<(), Fault> {
        self.check_at(who, Instant::now())
    }

    pub fn begin(&self, account: i64) -> Result<Busy, Fault> {
        let mut all = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let of_account = all.entry(account).or_default();
        if of_account.count >= AT_ONCE {
            return Err(TOO_MANY);
        }
        of_account.count += 1;
        Ok(Busy {
            all: self.busy.clone(),
            account,
            turn: of_account.turn.clone(),
        })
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
            return Err(TOO_MANY);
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
        let ip = |text: &str| Who::Address(network(text.parse().unwrap()));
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
