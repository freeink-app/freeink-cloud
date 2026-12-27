//! Devices that wait for changes. A push wakes those of its account, and nobody asks the database
//! meanwhile.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::Notify;

/// The longest that a request may wait, in seconds. Many proxies cut one after 60.
pub const WAIT: u64 = 25;
/// So many requests of one account may wait. Another one gets its answer at once.
pub const PLACES: usize = 20;

#[derive(Default)]
pub struct News(Mutex<Waiting>);

#[derive(Default)]
struct Waiting {
    /// Who waits, and how many requests they have.
    accounts: HashMap<i64, (Arc<Notify>, usize)>,
    is_over: bool,
}

/// A request that may wait. It ends with the request, also if the client goes away.
pub struct Place<'a> {
    news: &'a News,
    account: i64,
    pub push: Arc<Notify>,
}

impl News {
    fn waiting(&self) -> MutexGuard<'_, Waiting> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if too many wait already, or the server is about to end.
    pub fn place(&self, account: i64) -> Option<Place<'_>> {
        let mut waiting = self.waiting();
        if waiting.is_over {
            return None;
        }
        let (push, count) = waiting.accounts.entry(account).or_default();
        if *count >= PLACES {
            return None;
        }
        *count += 1;
        let push = push.clone();
        Some(Place {
            news: self,
            account,
            push,
        })
    }

    pub fn tell(&self, account: i64) {
        if let Some((push, _)) = self.waiting().accounts.get(&account) {
            push.notify_waiters();
        }
    }

    /// Everybody gets an answer, so that the server can end at once.
    pub fn stop(&self) {
        let mut waiting = self.waiting();
        waiting.is_over = true;
        for (push, _) in waiting.accounts.values() {
            push.notify_waiters();
        }
    }

    /// How many requests wait now.
    pub fn count(&self) -> usize {
        self.waiting().accounts.values().map(|(_, n)| n).sum()
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        let mut waiting = self.news.waiting();
        if let Some((_, count)) = waiting.accounts.get_mut(&self.account) {
            *count -= 1;
            if *count == 0 {
                waiting.accounts.remove(&self.account);
            }
        }
    }
}
