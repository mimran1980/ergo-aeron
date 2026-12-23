//! Test/example support: an embedded media driver with RAII teardown.
//!
//! The driver stops and joins on `Drop`, so teardown order lives in one place.

use crate::{AeronCError, AeronDriver, AeronDriverContext, EmbeddedMediaDriver, IntoCString};
use std::sync::atomic::{AtomicU64, Ordering};

/// The context's directory with this process's ID and a counter added, so no other driver on the host
/// uses it. A clock reading is not enough: two test runs can start a driver in the same tick, and
/// delete-on-start then removes the other one's directory
pub(crate) fn unique_dir(context: &AeronDriverContext) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}{}-{id}", context.get_dir_owned(), std::process::id())
}

/// An embedded media driver running on a background thread, with a unique directory,
/// stopped and joined automatically on `Drop`.
///
/// ```no_run
/// # use ergo_aeron::testing::EmbeddedDriver;
/// let driver = EmbeddedDriver::launch().unwrap();
/// // connect clients against driver.dir() ...
/// // driver stops and joins when it goes out of scope
/// ```
pub struct EmbeddedDriver {
    dir: String,
    context: AeronDriverContext,
    driver: EmbeddedMediaDriver,
}

impl EmbeddedDriver {
    /// Launch an embedded driver in a unique directory (deleted on start and shutdown).
    ///
    /// # Errors
    ///
    /// A setting was refused or the driver could not start; see [`AeronDriver::launch_embedded`].
    pub fn launch() -> Result<Self, AeronCError> {
        Self::launch_with(|_| Ok(()))
    }

    /// Launch with extra [`AeronDriverContext`] configuration, such as timeouts, applied before the
    /// driver starts. To choose idle strategies, use [`Self::launch_with_context`].
    ///
    /// # Errors
    ///
    /// `configure` failed or the driver could not start; see [`AeronDriver::launch_embedded`].
    pub fn launch_with(
        configure: impl FnOnce(&AeronDriverContext) -> Result<(), AeronCError>,
    ) -> Result<Self, AeronCError> {
        let context = AeronDriverContext::new()?;
        Self::use_unique_dir(&context)?;
        configure(&context)?;
        Self::start(context)
    }

    /// Launch with a context you created, such as one from
    /// [`AeronDriverContext::with_idle_strategies`]. This replaces its directory with a unique one.
    ///
    /// # Errors
    ///
    /// The driver could not start; see [`AeronDriver::launch_embedded`].
    pub fn launch_with_context(context: AeronDriverContext) -> Result<Self, AeronCError> {
        Self::use_unique_dir(&context)?;
        Self::start(context)
    }

    fn use_unique_dir(context: &AeronDriverContext) -> Result<(), AeronCError> {
        context.set_dir_delete_on_shutdown(true)?;
        context.set_dir_delete_on_start(true)?;
        context.set_dir(&unique_dir(context).into_c_string())?;
        Ok(())
    }

    fn start(context: AeronDriverContext) -> Result<Self, AeronCError> {
        let dir = context.get_dir_owned();
        let driver = AeronDriver::launch_embedded(context.clone())?;
        Ok(Self { dir, context, driver })
    }

    /// The aeron directory clients should connect to.
    #[inline]
    pub fn dir(&self) -> &str {
        &self.dir
    }

    /// The driver's context, e.g. for reading configured values.
    #[inline]
    pub fn context(&self) -> &AeronDriverContext {
        &self.context
    }

    /// Stop the driver now instead of waiting for `Drop`, which ignores a failure.
    ///
    /// # Errors
    ///
    /// The driver had stopped on a native error while it ran, or its thread panicked.
    pub fn stop(self) -> Result<(), AeronCError> {
        self.driver.stop_and_join()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::find_unused_udp_port;

    #[test]
    fn embedded_driver_launches_and_stops_on_drop() {
        let driver = EmbeddedDriver::launch().unwrap();
        assert!(!driver.dir().is_empty());
        let dir = driver.dir().to_string();
        drop(driver); // stops, joins and deletes the dir
        assert!(!std::path::Path::new(&dir).join("cnc.dat").exists());
    }

    /// An explicit stop returns the worker's result, which is a success for a healthy driver.
    #[test]
    fn explicit_stop_succeeds_for_a_healthy_driver() {
        let driver = EmbeddedDriver::launch().unwrap();
        driver.stop().unwrap();
    }

    #[test]
    fn find_unused_udp_port_returns_bindable_port() {
        let port = find_unused_udp_port(23000).unwrap();
        assert!(std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok());
    }

    /// Two test processes started together must not both pick the start port.
    #[test]
    fn find_unused_udp_port_starts_at_a_per_process_offset() {
        let spread = (std::process::id() % 1000) as u16 * 8;
        assert!(find_unused_udp_port(23000).unwrap() >= 23000 + spread);
    }
}
