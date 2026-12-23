//! When to try again after a failure, and when to stop.

use std::time::{Duration, Instant};

/// A pause after each failure, and a limit for a row of failures.
///
/// Connecting is no proof that something works: it can connect and fail again for ever. So only
/// [`Self::working`] ends the row at once.
pub struct Retry {
    pause: Duration,
    give_up_after: Duration,
    try_at: Option<Instant>,
    failing_since: Option<Instant>,
    standing_since: Option<Instant>,
}

impl Retry {
    pub const fn new(pause: Duration, give_up_after: Duration) -> Self {
        Self {
            pause,
            give_up_after,
            try_at: None,
            failing_since: None,
            standing_since: None,
        }
    }

    /// Whether the pause is over.
    pub fn is_due(&self, now: Instant) -> bool {
        self.try_at.is_none_or(|try_at| now >= try_at)
    }

    /// Call this after each failure. It gives the error back once the row has lasted too long.
    pub fn failed<E>(&mut self, now: Instant, error: E) -> Result<(), E> {
        let stood_for = self.standing_since.take().map(|since| now - since);
        if stood_for > Some(self.give_up_after) {
            self.failing_since = None;
        }
        if now - *self.failing_since.get_or_insert(now) > self.give_up_after {
            return Err(error);
        }
        self.try_at = Some(now + self.pause);
        Ok(())
    }

    /// Call this when real work was done, such as a message that arrived.
    pub fn working(&mut self) {
        self.failing_since = None;
    }

    /// Call this when everything is there, but there is no work to do. A quiet service proves itself
    /// when it stands for as long as the limit.
    pub fn standing(&mut self, now: Instant) {
        self.standing_since.get_or_insert(now);
    }
}
