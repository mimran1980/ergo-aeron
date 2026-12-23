//! When to try again, and when to stop.

use super::service::Work;
use std::time::{Duration, Instant};

/// A longer time between two passes is a pause of this process, such as a frozen virtual machine. It says
/// nothing about the others, so the rest of it does not count.
const LONGEST_PASS: Duration = Duration::from_secs(1);

/// A pause after each failure, and a limit for the time without progress.
///
/// Only the time counts in which something was wrong. While all is well, both sums stand still or end.
pub struct Retry {
    pause: Duration,
    give_up_after: Duration,
    try_at: Option<Instant>,
    last_pass: Option<Instant>,
    /// How long nothing has moved, although something must.
    waited: Duration,
    /// The time with failures and waiting since the last new message.
    trouble: Duration,
    /// How long all has been well.
    well: Duration,
}

impl Retry {
    pub const fn new(pause: Duration, give_up_after: Duration) -> Self {
        Self {
            pause,
            give_up_after,
            try_at: None,
            last_pass: None,
            waited: Duration::ZERO,
            trouble: Duration::ZERO,
            well: Duration::ZERO,
        }
    }

    /// Whether the pause after the last failure is over.
    pub fn is_due(&self, now: Instant) -> bool {
        self.try_at.is_none_or(|try_at| now >= try_at)
    }

    /// Something must come, and nothing moves. Returns `true` when it is time to give up.
    pub fn waiting(&mut self, now: Instant) -> bool {
        let time = self.since_last_pass(now);
        self.well = Duration::ZERO;
        self.trouble += time;
        self.waited += time;
        self.waited > self.give_up_after
    }

    /// It failed. Returns `true` when it is time to give up.
    pub fn failed(&mut self, now: Instant) -> bool {
        self.try_at = Some(now + self.pause);
        self.waiting(now);
        self.waited = Duration::ZERO;
        self.trouble > self.give_up_after
    }

    /// Something moves, or there is nothing to do. This ends the waiting, but not the trouble: a service can
    /// connect, replay old messages and fail again for ever. Only a new message ends that, or a long time in
    /// which all is well, also in the levels below.
    pub fn up(&mut self, now: Instant, work: Work) {
        let time = self.since_last_pass(now);
        self.waited = Duration::ZERO;
        if work.trouble {
            self.well = Duration::ZERO;
            self.trouble += time;
        } else {
            self.well += time;
        }
        if work.new > 0 || self.well > self.give_up_after {
            self.trouble = Duration::ZERO;
        }
    }

    fn since_last_pass(&mut self, now: Instant) -> Duration {
        let last = self.last_pass.replace(now).unwrap_or(now);
        (now - last).min(LONGEST_PASS)
    }
}
