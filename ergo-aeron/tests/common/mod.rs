//! Waiting, shared by the integration tests
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Repeats `attempt` until it returns a value, and fails the test once [`TIMEOUT`] has passed
#[track_caller]
pub fn eventually<T>(mut attempt: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(value) = attempt() {
            return value;
        }
        assert!(started.elapsed() < TIMEOUT, "no result after {TIMEOUT:?}");
        std::thread::park_timeout(Duration::from_micros(200));
    }
}
