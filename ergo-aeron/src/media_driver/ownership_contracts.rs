//! Compile-time ownership and FFI safety contracts.
//! Run with `cargo test --doc ownership_contracts --features archive,media-driver`.

/// Only a driver that was started for it has a main loop to run
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(driver: &RunningAeronDriver) {
///     let _ = driver.do_work();
/// }
/// ```
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(driver: &AeronDriver) {
///     let _ = driver.do_work();
/// }
/// ```
fn only_a_manual_driver_has_a_main_loop() {}

/// ```compile_fail,E0382
/// # use ergo_aeron::*;
/// fn check(driver: AeronDriver) -> Result<(), AeronCError> {
///     let _running = driver.start()?;
///     let _manual = driver.start_manual()?;
///     Ok(())
/// }
/// ```
fn a_driver_starts_once() {}

/// The main loop stays on the thread that started it
///
/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(driver: ManualAeronDriver) {
///     std::thread::spawn(move || driver.do_work());
/// }
/// ```
fn a_manual_driver_stays_on_its_thread() {}

/// The driver owns its agents.
///
/// ```compile_fail,E0432
/// use ergo_aeron::AeronDriverConductor;
/// ```
fn driver_conductor_is_private() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(driver: AeronDriver) -> bindings::aeron_driver_t { driver.into() }
/// ```
fn driver_cannot_be_copied_out() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(driver: &AeronDriver) -> String {
///     let _ = driver.context();
///     format!("{driver:?}")
/// }
/// ```
fn driver_debug_and_context_stay_safe() {}

/// The driver's own objects have no getters, because the driver can free them.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(context: &AeronDriverContext) { let _ = context.counters_manager(); }
/// ```
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(driver: &AeronDriver) { let _ = driver.runners(); }
/// ```
fn driver_internals_have_no_getters() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(driver: &AeronDriver) -> String {
///     let context = driver.context();
///     let _ = context.get_threading_mode();
///     format!("{:?}", *context)
/// }
/// ```
fn driver_context_config_and_debug_stay_safe() {}
