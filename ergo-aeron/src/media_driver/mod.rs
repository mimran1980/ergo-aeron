//! The media driver's hand-written API, extensions and tests; the crate root re-exports every
//! public item.

use crate::*;
use log::info;
use std::ffi::CStr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{JoinHandle, sleep};

#[cfg(doctest)]
#[doc = include_str!("../../docs/media-driver.md")]
mod readme_doctests {}

/// A media driver that runs on threads of its own, from [`AeronDriver::start`].
///
/// Dropping it stops the threads and closes the driver before the drop returns, so you can delete
/// the driver directory straight after. A transport or interceptor written in C must outlive it and
/// the last clone of its context: declare that first, because locals drop in reverse order.
///
/// The [`AeronDriverContext`] closes with its last clone, and deletes the directory then if
/// [`AeronDriverContext::set_dir_delete_on_shutdown`] is on. Drop yours before you start another
/// driver in the same directory.
#[must_use = "dropping it stops the driver"]
pub struct RunningAeronDriver {
    driver: AeronDriver,
}

impl RunningAeronDriver {
    /// The context that this driver runs with, to read its configuration.
    pub fn context(&self) -> Ref<'_, AeronDriverContext> {
        self.driver.context()
    }

    /// Stops the driver, as a drop does, and returns the failure if it could not close.
    ///
    /// # Errors
    ///
    /// Aeron could not stop or close one of the driver's agents.
    pub fn close(self) -> Result<(), AeronCError> {
        self.driver.inner.close_resource_deferred_if_shared()
    }
}

/// A media driver whose main loop you run, from [`AeronDriver::start_manual`].
///
/// It stays on the thread that started it. Dropping it closes the driver before the drop returns,
/// under the same rules as [`RunningAeronDriver`].
#[must_use = "dropping it stops the driver"]
pub struct ManualAeronDriver {
    driver: AeronDriver,
}

impl ManualAeronDriver {
    /// Runs the main loop's agents once and returns how much work they did, for [`Self::idle`].
    /// Call it all the time: clients take the driver for dead when it stops.
    ///
    /// Do not call it from a callback or extension that it runs.
    ///
    /// # Errors
    ///
    /// The duty cycle failed. The driver can go on: `aeronmd` ignores this and keeps looping.
    // C runs the main loop of any driver, however it started and on any thread. The handle that a
    // start returns has the main loop only if the caller asked to run it
    #[doc(alias = "aeron_driver_main_do_work")]
    #[inline]
    pub fn do_work(&self) -> Result<i32, AeronCError> {
        // SAFETY: the driver was started with a manual main loop, and this handle, which stays on
        // one thread, is the only way to run it.
        AeronCError::check_status(unsafe { aeron_driver_main_do_work(self.driver.get_inner()) })
    }

    /// Waits as the conductor's idle strategy does after a cycle that did `work_count` work.
    #[doc(alias = "aeron_driver_main_idle_strategy")]
    #[inline]
    pub fn idle(&self, work_count: i32) {
        // SAFETY: as for `do_work`.
        unsafe { aeron_driver_main_idle_strategy(self.driver.get_inner(), work_count) }
    }

    /// The context that this driver runs with, to read its configuration.
    pub fn context(&self) -> Ref<'_, AeronDriverContext> {
        self.driver.context()
    }

    /// Names the calling thread after the driver's conductor, as `aeronmd` does, when the driver's
    /// thread naming is `new`. Does nothing under `classic` naming.
    ///
    /// # Errors
    ///
    /// The operating system refused the name.
    pub fn name_thread_as_conductor(&self) -> Result<(), AeronCError> {
        let driver = self.driver.get_inner();
        // SAFETY: the driver is initialised, so its context pointer is live and its conductor runner
        // holds a NUL-terminated role name that lives as long as the driver.
        let (naming, role) = unsafe {
            (
                (*(*driver).context).thread_naming,
                CStr::from_ptr((*driver).runners[AERON_AGENT_RUNNER_CONDUCTOR as usize].role_name),
            )
        };
        if naming != aeron_thread_naming_t::AERON_THREAD_NAMING_NEW {
            return Ok(());
        }
        // SAFETY: C only reads the name.
        AeronCError::check_status(unsafe { aeron_thread_set_name(role.as_ptr()) }).map(|_| ())
    }

    /// Stops the driver, as a drop does, and returns the failure if it could not close.
    ///
    /// # Errors
    ///
    /// Aeron could not stop or close one of the driver's agents.
    pub fn close(self) -> Result<(), AeronCError> {
        self.driver.inner.close_resource_deferred_if_shared()
    }
}

/// A media driver that runs its main loop on a thread of its own, from
/// [`AeronDriver::launch_embedded`]. Dropping it stops the thread and joins it, also on a panic or
/// early return. [`Self::stop_and_join`] does the same and returns the driver's failure.
///
/// To let the driver run until something else ends it, hand out [`Self::stop_flag`] and call
/// [`Self::wait`].
#[must_use = "dropping it stops the driver"]
pub struct EmbeddedMediaDriver {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<(), AeronCError>>>,
}

impl EmbeddedMediaDriver {
    /// Ask the driver to stop, without waiting for it. [`Self::stop_and_join`] waits.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// The flag that stops the driver when it becomes `true`, for another thread or a signal handler
    /// to hold.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Whether the driver thread has finished.
    pub fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }

    /// Stop the driver and wait until its thread ends.
    ///
    /// # Errors
    ///
    /// As [`Self::wait`].
    pub fn stop_and_join(self) -> Result<(), AeronCError> {
        self.request_stop();
        self.wait()
    }

    /// Wait until the driver's thread ends, without stopping it. It ends when the driver fails, or
    /// when another thread sets the [`Self::stop_flag`].
    ///
    /// ```no_run
    /// # use ergo_aeron::{AeronCError, AeronDriver, AeronDriverContext};
    /// # fn main() -> Result<(), AeronCError> {
    /// let driver = AeronDriver::launch_embedded(AeronDriverContext::new()?)?;
    /// let stop = driver.stop_flag();
    /// std::thread::spawn(move || {
    ///     let _ = std::io::stdin().read_line(&mut String::new());
    ///     stop.store(true, std::sync::atomic::Ordering::SeqCst);
    /// });
    /// driver.wait()
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// The driver stopped on a native error while it ran, or its thread panicked.
    pub fn wait(mut self) -> Result<(), AeronCError> {
        match self.handle.take() {
            Some(handle) => handle
                .join()
                .map_err(|_| AeronCError::with_message(-1, "the media driver thread panicked"))
                .and_then(|result| result),
            None => Ok(()),
        }
    }
}

impl Drop for EmbeddedMediaDriver {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Aeron {
    #[cfg(feature = "internals")]
    #[doc(alias = "aeron_bind")]
    #[inline]
    pub fn socket_bind(fd: aeron_socket_t, address: &Sockaddr) -> Result<i32, AeronCError> {
        let length = std::mem::size_of::<sockaddr>() as socklen_t;
        // SAFETY: C only reads the address, which has this length.
        let result = unsafe { aeron_bind(fd, address.get_inner(), length) };
        let outcome = AeronCError::check_status(result);
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_bind() -> {result}");
        outcome
    }
}

mod aeronmd;
pub use aeronmd::run_aeronmd;
pub mod environment;
pub mod extensions;
#[cfg(doctest)]
mod ownership_contracts;
pub mod testing;
pub use extensions::{DriverIdleStrategies, DriverIdleStrategy, IdleStrategyRole, NativeNameResolver};

impl AeronDriverContext {
    /// Checks the CPUs set for the driver's threads and works out which CPU each one gets.
    /// [`Self::set_thread_affinity_on_start`] calls this. Call it yourself only if your own on-start
    /// function calls Aeron's.
    ///
    /// The numbers are CPU IDs, or positions in this process's cpuset after
    /// [`Self::set_thread_affinity_use_cpuset_offsets`] or `AERON_THREAD_AFFINITY_USE_CPUSET_OFFSETS`.
    /// Set the threading mode and the CPUs first, and call this before [`AeronDriver::new`]. Only
    /// the CPUs that the threading mode uses count.
    ///
    /// # Errors
    ///
    /// - A thread cannot run on its CPU: the host does not have it, or the cpuset of this process
    ///   (its pod) leaves it out.
    /// - The CPU is above 255, the highest that Aeron can pin a thread to.
    /// - A CPU is set on a platform other than Linux, where Aeron cannot pin threads.
    /// - The cpuset could not be read, or a warning came up with
    ///   [`Self::set_thread_affinity_fail_on_validation_errors`] on.
    pub fn apply_cgroup_cpuset_affinity(&self) -> Result<(), AeronCError> {
        self.aeron_driver_validate_and_apply_affinity_configuration()
            .map(|_| ())
    }

    /// [`Self::apply_cgroup_cpuset_affinity`] under its C name.
    ///
    /// # Errors
    ///
    /// As [`Self::apply_cgroup_cpuset_affinity`].
    pub fn aeron_driver_validate_and_apply_affinity_configuration(&self) -> Result<i32, AeronCError> {
        use aeron_threading_mode_enum::*;
        // Agents in this order: conductor, sender, receiver, native resource agent.
        let used = match self.get_threading_mode() {
            AERON_THREADING_MODE_DEDICATED => [true; 4],
            AERON_THREADING_MODE_SHARED_NETWORK => [true, true, false, true],
            AERON_THREADING_MODE_SHARED | AERON_THREADING_MODE_INVOKER => [true, false, false, false],
        };
        let offsets = cfg!(target_os = "linux") && self.get_thread_affinity_use_cpuset_offsets();
        let context = self.get_inner();
        // SAFETY: the context is live, and no driver thread uses it before the driver starts.
        unsafe {
            let configured = [
                &raw mut (*context).conductor_cpu_affinity_no,
                &raw mut (*context).sender_cpu_affinity_no,
                &raw mut (*context).receiver_cpu_affinity_no,
                &raw mut (*context).native_resource_agent_cpu_affinity_no,
            ];
            let resolved = [
                &raw mut (*context).conductor_cpu_affinity_resolved,
                &raw mut (*context).sender_cpu_affinity_resolved,
                &raw mut (*context).receiver_cpu_affinity_resolved,
                &raw mut (*context).native_resource_agent_cpu_affinity_resolved,
            ];
            let cpus = configured.map(|cpu| *cpu);
            let wanted: [i32; 4] = std::array::from_fn(|agent| if used[agent] { cpus[agent] } else { -1 });
            if !offsets {
                // Before the call, which reads out of bounds for a CPU above the host's highest one.
                check_cpus(wanted, wanted)?;
            }
            for agent in 0..4 {
                // The call also checks the CPUs that no thread uses, and it leaves an earlier CPU
                // in place for an agent without an offset.
                *configured[agent] = wanted[agent];
                *resolved[agent] = -1;
            }
            let result = aeron_driver_validate_and_apply_affinity_configuration(context);
            for agent in 0..4 {
                *configured[agent] = cpus[agent];
            }
            #[cfg(feature = "log-c-bindings")]
            log::info!("aeron_driver_validate_and_apply_affinity_configuration(context) -> {result}");
            if result < 0 {
                return Err(AeronCError::cause_of(result));
            }
            if offsets {
                check_cpus(wanted, resolved.map(|cpu| *cpu))?;
            }
            Ok(result)
        }
    }

    /// Pins each driver thread, as it starts, to its CPU.
    ///
    /// Set the threading mode and the CPUs first, with [`Self::set_conductor_cpu_affinity`] and its
    /// siblings or with `AERON_CONDUCTOR_CPU_AFFINITY` and the like. Call this after the last of
    /// them, and before [`AeronDriver::new`] or [`AeronDriver::launch_embedded`].
    ///
    /// The threading mode decides which thread each setter pins:
    ///
    /// | Setter | `DEDICATED` | `SHARED_NETWORK` | `SHARED`, `INVOKER` |
    /// | --- | --- | --- | --- |
    /// | `set_conductor_cpu_affinity` | conductor | conductor | the only driver thread |
    /// | `set_sender_cpu_affinity` | sender | sender and receiver | not used |
    /// | `set_receiver_cpu_affinity` | receiver | not used | not used |
    /// | `set_native_resource_agent_cpu_affinity` | native resource agent | native resource agent | not used |
    ///
    /// An on-start function already set still runs, after the pinning. Set any other one first.
    ///
    /// ```no_run
    /// # use ergo_aeron::{AeronCError, AeronDriver, AeronDriverContext};
    /// # fn main() -> Result<(), AeronCError> {
    /// let context = AeronDriverContext::new()?;
    /// context.set_conductor_cpu_affinity(1)?;
    /// context.set_sender_cpu_affinity(2)?;
    /// context.set_receiver_cpu_affinity(3)?;
    /// context.set_thread_affinity_on_start()?;
    /// let driver = AeronDriver::launch_embedded(context)?;
    /// # driver.stop_and_join()
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::apply_cgroup_cpuset_affinity`]. The driver's threads are then not pinned.
    pub fn set_thread_affinity_on_start(&self) -> Result<(), AeronCError> {
        self.apply_cgroup_cpuset_affinity()
            .map_err(AeronCError::capture_errmsg)?;
        let context = self.get_inner();
        // SAFETY: the context is live and its agents have not started, so nothing else reads
        // these fields; Aeron's affinity function takes the driver context as its state.
        unsafe {
            // installing it again would make it its own delegate, which calls itself forever
            if (*context).agent_on_start_func.map(|f| f as *const ())
                == Some(aeron_set_thread_affinity_on_start as *const ())
            {
                return Ok(());
            }
            (*context).agent_on_start_func_delegate = (*context).agent_on_start_func;
            (*context).agent_on_start_state_delegate = (*context).agent_on_start_state;
            aeron_driver_context_set_agent_on_start_function(
                context,
                Some(aeron_set_thread_affinity_on_start),
                context.cast(),
            );
        }
        Ok(())
    }
}

/// An error for the first agent that cannot be pinned to its resolved CPU. `set` holds the numbers
/// the application gave, and -1 means no CPU. A driver thread only logs a failure to pin itself,
/// once the driver runs, so this finds it first.
fn check_cpus(set: [i32; 4], resolved: [i32; 4]) -> Result<(), AeronCError> {
    let roles = ["conductor", "sender", "receiver", "native resource agent"];
    for ((role, set), cpu) in roles.into_iter().zip(set).zip(resolved) {
        if cpu < 0 {
            continue;
        }
        let problem = match u8::try_from(cpu) {
            _ if cfg!(not(target_os = "linux")) => "Aeron can pin threads only on Linux".into(),
            Err(_) => "Aeron can pin threads only to CPUs 0 to 255".into(),
            Ok(cpu) => match can_pin_to(cpu) {
                Ok(true) => continue,
                Ok(false) => "the host does not have that CPU, or this process's cpuset leaves it out".into(),
                Err(error) => format!("the thread that checks the CPU did not start: {error}"),
            },
        };
        return Err(AeronCError::with_message(
            -1,
            format!("cannot pin the driver's {role} thread to CPU {cpu} (set as {set}): {problem}"),
        ));
    }
    Ok(())
}

/// Whether Aeron can pin a thread of this process to `cpu`. It tries on a new thread because
/// pinning changes the calling one, and starts that thread through C to keep off the Rust heap.
///
/// # Errors
///
/// The thread could not start.
fn can_pin_to(cpu: u8) -> std::io::Result<bool> {
    use std::os::raw::{c_int, c_void};
    // Aeron defines both for Windows, under its own names.
    unsafe extern "C" {
        #[cfg_attr(windows, link_name = "aeron_thread_create")]
        fn pthread_create(
            thread: *mut aeron_thread_t,
            attributes: *const c_void,
            start: extern "C" fn(*mut c_void) -> *mut c_void,
            argument: *mut c_void,
        ) -> c_int;
        #[cfg_attr(windows, link_name = "aeron_thread_join")]
        fn pthread_join(thread: aeron_thread_t, result: *mut *mut c_void) -> c_int;
    }
    /// Returns null when the thread was pinned.
    extern "C" fn pin(cpu: *mut c_void) -> *mut c_void {
        // SAFETY: the name is NUL-terminated.
        let status = unsafe { aeron_thread_set_affinity(c"cpu-check".as_ptr(), cpu as usize as u8) };
        status as isize as *mut c_void
    }
    let mut thread = std::mem::MaybeUninit::uninit();
    let mut failed = std::ptr::null_mut();
    let cpu = usize::from(cpu) as *mut c_void;
    // SAFETY: the thread is joined once, only after it was created, and touches nothing of ours.
    let error = unsafe {
        match pthread_create(thread.as_mut_ptr(), std::ptr::null(), pin, cpu) {
            0 => pthread_join(thread.assume_init(), &mut failed),
            error => error,
        }
    };
    if error != 0 {
        return Err(std::io::Error::from_raw_os_error(error));
    }
    Ok(failed.is_null())
}

/// Closes a driver context as C does, but lets it delete the directory only if a driver of this
/// context made that directory. If not, another driver can be running there.
///
/// # Safety
///
/// As the C function's.
pub(crate) unsafe fn aeron_driver_context_close(context: *mut aeron_driver_context_t) -> i32 {
    // SAFETY: the caller's contract. A driver that has made its directory maps a new `cnc.dat` there,
    // and only this call unmaps it.
    unsafe {
        if (*context).cnc_map.addr.is_null() {
            aeron_driver_context_set_dir_delete_on_shutdown(context, false);
        }
        bindings::aeron_driver_context_close(context)
    }
}

impl AeronDriver {
    /// The context that this driver runs with, to read its configuration.
    pub fn context(&self) -> Ref<'_, AeronDriverContext> {
        // SAFETY: the driver holds its context, and closes it only when it closes itself.
        unsafe { Ref::new(AeronDriverContext::from_ptr((*self.get_inner()).context)) }
    }

    /// Starts the driver with all its agents on threads of their own. It runs until you drop or
    /// close the handle that this returns.
    ///
    /// To run the driver's main loop on a thread of yours, use [`Self::start_manual`].
    ///
    /// # Errors
    ///
    /// A thread did not start, or the threading mode is [`AeronThreadingMode::Invoker`], which needs
    /// [`Self::start_manual`]. The driver has closed by the time you get the error.
    #[doc(alias = "aeron_driver_start")]
    pub fn start(self) -> Result<RunningAeronDriver, AeronCError> {
        self.start_native(false)?;
        Ok(RunningAeronDriver { driver: self })
    }

    /// Starts the driver but leaves its main loop to the calling thread, as `aeronmd` does. The
    /// main loop runs the conductor, and in `Shared` and `Invoker` mode the sender and receiver too.
    ///
    /// Nothing happens until you call [`ManualAeronDriver::do_work`] in a loop:
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn main() -> Result<(), AeronCError> {
    /// let context = AeronDriverContext::new()?;
    /// let driver = AeronDriver::new(&context)?.start_manual()?;
    /// loop {
    ///     driver.idle(driver.do_work()?);
    /// }
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// A thread did not start. The driver has closed by the time you get the error.
    pub fn start_manual(self) -> Result<ManualAeronDriver, AeronCError> {
        self.start_native(true)?;
        Ok(ManualAeronDriver { driver: self })
    }

    fn start_native(&self, manual_main_loop: bool) -> Result<(), AeronCError> {
        // SAFETY: the driver is initialised, and starts once: a start takes its only handle.
        let result = unsafe { aeron_driver_start(self.get_inner(), manual_main_loop) };
        // Closing the driver, which comes next, can replace the thread's error text.
        AeronCError::check_status(result)
            .map(|_| ())
            .map_err(AeronCError::capture_errmsg)
    }

    /// Starts an embedded media driver on its own thread and returns once it runs. The returned
    /// guard stops and joins the thread on drop, including on a panic or early return. The
    /// application owns its signals: the library installs no handler.
    ///
    /// Cost: it first calls [`Self::wait_for_previous_media_driver_to_timeout`]. If a driver used
    /// the directory a moment ago and the context does not delete it on start, that sleeps for up to
    /// twice the driver timeout, 20 s by default.
    ///
    /// # Errors
    ///
    /// The driver could not be created or started: an unusable or occupied directory, an invalid
    /// setting, or no thread. The error carries Aeron's message. Nothing keeps running then.
    pub fn launch_embedded(aeron_context: AeronDriverContext) -> Result<EmbeddedMediaDriver, AeronCError> {
        AeronDriver::wait_for_previous_media_driver_to_timeout(&aeron_context);

        let dir = aeron_context.get_dir_owned();
        info!("Starting media driver [dir={}]", dir);
        let driver = Self::new(&aeron_context).map_err(AeronCError::capture_errmsg)?;
        let driver_owner = driver
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "driver requires owned storage"))?
            .clone();
        drop(driver);

        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (started_sender, started) = std::sync::mpsc::sync_channel(1);
        let started_dir = dir.clone();
        let handle = std::thread::Builder::new()
            .name("embedded-media-driver".into())
            .spawn(move || {
                // The native driver is initialized but not started. Move only its
                // checked owner; the public driver handle remains local to this worker.
                let driver = match AeronDriver::from_resource(CResource::new(driver_owner)).start_manual() {
                    Ok(driver) => driver,
                    Err(error) => {
                        let _ = started_sender.send(Err(error.clone()));
                        return Err(error);
                    }
                };
                info!("Aeron driver started [dir={}]", started_dir);
                let _ = started_sender.send(Ok(()));

                while !worker_stop.load(Ordering::Acquire) {
                    driver.idle(driver.do_work().map_err(AeronCError::capture_errmsg)?);
                }
                info!("stopping media driver");
                Ok(())
            })
            .map_err(|error| AeronCError::with_message(-1, format!("cannot start the media driver thread: {error}")))?;

        // The worker reports its start, or its failure, before it does anything else.
        match started.recv() {
            Ok(Ok(())) => {
                info!("started media driver [dir={}]", dir);
                Ok(EmbeddedMediaDriver {
                    stop,
                    handle: Some(handle),
                })
            }
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            // The worker dropped its sender without reporting: it panicked while starting.
            Err(_) => {
                let _ = handle.join();
                Err(AeronCError::with_message(
                    -1,
                    "the media driver thread panicked while starting",
                ))
            }
        }
    }

    /// If existing shm files are still within the driver timeout, a new driver tries to reuse them and fails.
    /// This waits in that case and otherwise proceeds
    pub fn wait_for_previous_media_driver_to_timeout(aeron_context: &AeronDriverContext) {
        if aeron_context.get_dir_delete_on_start() {
            return;
        }
        let cnc_file = Path::new(&aeron_context.get_dir_owned()).join("cnc.dat");
        let modified = cnc_file.metadata().and_then(|metadata| metadata.modified());
        let Some(age) = modified.ok().and_then(|time| time.elapsed().ok()) else {
            return;
        };
        let timeout = Duration::from_millis(aeron_context.get_driver_timeout_ms() * 2);
        if age < timeout {
            let sleep_duration = timeout - age + Duration::from_millis(1);
            info!("cnc file already exists, will need to wait {sleep_duration:?} for timeout [file={cnc_file:?}]");
            sleep(sleep_duration);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::error;
    use std::os::raw::c_int;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[test]
    fn rust_threading_mode_names_work_with_native_context_methods() {
        let context = AeronDriverContext::new().unwrap();
        for mode in [
            AeronThreadingMode::Dedicated,
            AeronThreadingMode::SharedNetwork,
            AeronThreadingMode::Shared,
            AeronThreadingMode::Invoker,
        ] {
            context.set_threading_mode(mode).unwrap();
            assert_eq!(context.get_threading_mode(), mode);
        }
        assert_eq!(AeronThreadingMode::try_from(u32::MAX), Err(u32::MAX));
    }

    /// Text that a setter can change is readable three ways: `get_x_owned` copies it, `with_x`
    /// hands it to a closure without allocating, and the unsafe `get_x` borrows it.
    #[test]
    fn changeable_text_has_three_getter_forms() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_name_resolver_init_args(c"first")?;

        assert_eq!(context.get_name_resolver_init_args_owned(), "first");
        context.with_name_resolver_init_args(|text| assert_eq!(text, "first"));
        // SAFETY: nothing changes the context while the text is read.
        assert_eq!(unsafe { context.get_name_resolver_init_args() }, "first");
        crate::test_alloc::assert_no_heap_allocation(|| {
            context.with_name_resolver_init_args(|text| assert_eq!(text, "first"));
        });

        context.set_name_resolver_init_args(c"second")?;
        assert_eq!(context.get_name_resolver_init_args_owned(), "second");
        context.with_name_resolver_init_args(|text| assert_eq!(text, "second"));
        Ok(())
    }

    /// `wait` leaves the driver running, and another thread can end it
    #[test]
    fn a_driver_runs_until_its_stop_flag_is_set_elsewhere() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_dir(&crate::media_driver::testing::unique_dir(&context).into_c_string())?;
        context.set_dir_delete_on_shutdown(true)?;
        let dir = context.get_dir_owned().into_c_string();
        let driver = AeronDriver::launch_embedded(context)?;
        let stop = driver.stop_flag();
        let stopper = std::thread::spawn(move || {
            let active = Aeron::is_driver_active(&dir, Duration::from_secs(10));
            stop.store(true, Ordering::SeqCst);
            active
        });
        driver.wait()?;
        assert!(
            stopper.join().unwrap(),
            "the driver had stopped before the flag was set"
        );
        Ok(())
    }

    /// Two agents on one CPU, which this setting makes an error
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_cpu_layout_names_the_native_cause() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_threading_mode(AeronThreadingMode::Dedicated)?;
        context.set_thread_affinity_fail_on_validation_errors(true)?;
        // The first CPU that this process may use
        let Some(cpu) = (0..=255).find(|cpu| can_pin_to(*cpu).unwrap_or(false)) else {
            return Ok(());
        };
        context.set_conductor_cpu_affinity(cpu.into())?;
        context.set_sender_cpu_affinity(cpu.into())?;
        context.set_receiver_cpu_affinity(cpu.into())?;
        for error in [
            context
                .aeron_driver_validate_and_apply_affinity_configuration()
                .unwrap_err(),
            context.set_thread_affinity_on_start().unwrap_err(),
        ] {
            assert!(error.native_code().is_some_and(|code| code > 0), "{error:?}");
            assert_eq!(context.get_sender_cpu_affinity(), i32::from(cpu));
        }
        Ok(())
    }

    /// C walks the 512-byte records in place and stops at the first unused one
    #[test]
    fn foreach_metadata_walks_whole_records_and_stops_at_an_unused_one() {
        #[repr(C, align(8))]
        struct Records([u8; 3 * 512]);
        let mut records = Records([0; 3 * 512]);
        let size = std::mem::size_of::<aeron_counter_metadata_descriptor_t>();
        assert_eq!(size, 512);
        let label_length = std::mem::offset_of!(aeron_counter_metadata_descriptor_t, label_length);
        let label = std::mem::offset_of!(aeron_counter_metadata_descriptor_t, label);
        let type_id = std::mem::offset_of!(aeron_counter_metadata_descriptor_t, type_id);
        let state = std::mem::offset_of!(aeron_counter_metadata_descriptor_t, state);
        for (record, text) in [(0, &b"abc"[..]), (1, &b"de"[..])] {
            let base = record * size;
            let allocated = AERON_COUNTER_RECORD_ALLOCATED.to_ne_bytes();
            records.0[base + state..][..4].copy_from_slice(&allocated);
            records.0[base + type_id..][..4].copy_from_slice(&(7 + record as i32).to_ne_bytes());
            records.0[base + label_length..][..4].copy_from_slice(&(text.len() as i32).to_ne_bytes());
            records.0[base + label..][..text.len()].copy_from_slice(text);
        }
        // record 2 stays unused (state 0), so the walk stops there
        let mut seen = Vec::new();
        // SAFETY: the buffer is aligned and holds whole records in the driver's layout.
        unsafe {
            AeronCountersReader::foreach_metadata_fn(&mut records.0, |id, type_id, key, label| {
                assert_eq!(key.len(), AeronCountersReader::MAX_KEY_LENGTH);
                seen.push((id, type_id, label.to_vec()));
            });
        }
        assert_eq!(seen, [(0, 7, b"abc".to_vec()), (1, 8, b"de".to_vec())]);
    }

    #[cfg(feature = "internals")]
    #[test]
    fn ipv4_prefix_comparison_uses_both_addresses() {
        let address = |octets: [u8; 4]| {
            let address = InAddr::new_zeroed_on_heap();
            // SAFETY: in_addr is four bytes: an integer, which Windows wraps in a union.
            unsafe { address.get_inner().cast::<[u8; 4]>().write(octets) };
            address
        };
        let first = address([192, 168, 1, 10]);
        let same_subnet = address([192, 168, 1, 11]);
        let other_subnet = address([192, 168, 2, 10]);
        assert!(first.aeron_ipv4_does_prefix_match(&same_subnet, 24).unwrap());
        assert!(!first.aeron_ipv4_does_prefix_match(&same_subnet, 32).unwrap());
        assert!(!first.aeron_ipv4_does_prefix_match(&other_subnet, 24).unwrap());
        assert!(first.aeron_ipv4_does_prefix_match(&other_subnet, 16).unwrap());
        assert!(first.aeron_ipv4_does_prefix_match(&other_subnet, 0).unwrap());
        assert_eq!(Aeron::ipv4_netmask_from_prefixlen(0).unwrap(), 0);
        assert_eq!(Aeron::ipv4_netmask_from_prefixlen(32).unwrap(), u32::MAX);
    }

    /// `getifaddrs` leaves some records' netmask null (most `utun` and `awdl` interfaces on
    /// macOS); the handler gets those as `None` instead of a null reference
    #[cfg(feature = "internals")]
    #[test]
    fn interface_lookup_passes_a_missing_netmask_as_none() -> Result<(), Box<dyn std::error::Error>> {
        #[derive(Default)]
        struct Masks {
            with: usize,
            without: usize,
        }
        impl AeronIfaddrFuncCallback for Masks {
            fn handle_aeron_ifaddr_func(
                &mut self,
                _name: &str,
                addr: &Sockaddr<Borrowed<sockaddr>>,
                netmask: Option<&Sockaddr<Borrowed<sockaddr>>>,
                _flags: std::os::raw::c_uint,
            ) -> c_int {
                let _ = addr.sa_family();
                match netmask {
                    Some(mask) => {
                        let _ = mask.sa_family();
                        self.with += 1;
                    }
                    None => self.without += 1,
                }
                1
            }
        }
        let masks = SharedHandler::new_shared(Masks::default());
        let records = Aeron::lookup_interfaces(Some(&masks))?;
        let masks = masks.lock();
        println!(
            "interfaces: {records} records, {} with a netmask, {} without",
            masks.with, masks.without
        );
        assert_eq!(usize::try_from(records)?, masks.with + masks.without);
        assert!(masks.with > 0, "the loopback interface has a netmask");
        Ok(())
    }

    #[cfg(feature = "internals")]
    #[test]
    fn realpath_reports_a_missing_path_as_an_error() -> Result<(), Box<dyn std::error::Error>> {
        let mut resolved = vec![0u8; 4096];
        if cfg!(windows) {
            // Aeron calls `_fullpath` there, which does not check that the path exists
            assert!(Path::new(&Aeron::realpath(c"/", &mut resolved)?).is_absolute());
            let error = Aeron::realpath(&"a".repeat(5000).into_c_string(), &mut resolved).unwrap_err();
            const ERANGE: i32 = 34;
            assert_eq!(error.kind(), AeronErrorType::Native(ERANGE), "{error}");
            return Ok(());
        }
        assert!(Aeron::realpath(c"/no/such/ergo-aeron/path", &mut resolved).is_err());
        assert_eq!(Aeron::realpath(c"/", &mut resolved)?, "/");
        Ok(())
    }

    #[cfg(feature = "internals")]
    #[test]
    fn temp_dir_returns_the_created_directory() -> Result<(), Box<dyn std::error::Error>> {
        let dir = Aeron::temp_dir(c"ergo-aeron-temp-dir-XXXXXX");
        assert!(
            std::path::Path::new(&dir).is_dir(),
            "Aeron returned {dir:?} for the temporary directory. {}",
            Aeron::errmsg_owned()
        );
        std::fs::remove_dir(&dir)?;
        Ok(())
    }

    #[cfg(feature = "internals")]
    #[test]
    fn invalid_ip_prefixes_are_rejected_before_calling_native_code() {
        let ipv4 = InAddr::new_zeroed_on_heap();
        let ipv6 = In6Addr::new_zeroed_on_heap();
        for prefix in [33, usize::MAX] {
            assert!(ipv4.aeron_ipv4_does_prefix_match(&ipv4, prefix).is_err());
            assert!(Aeron::ipv4_netmask_from_prefixlen(prefix).is_err());
        }
        assert!(ipv6.aeron_ipv6_does_prefix_match(&ipv6, 0).unwrap());
        assert!(ipv6.aeron_ipv6_does_prefix_match(&ipv6, 128).unwrap());
        for prefix in [129, usize::MAX] {
            assert!(ipv6.aeron_ipv6_does_prefix_match(&ipv6, prefix).is_err());
        }
    }
    #[test]
    fn native_enum_conversions_keep_signed_values_and_reject_unknown_commands() {
        use aeron_driver_conductor_command_state_en::*;
        for (code, expected) in [
            (-1, AERON_DRIVER_CONDUCTOR_COMMAND_STATE_ERROR),
            (0, AERON_DRIVER_CONDUCTOR_COMMAND_STATE_RUNNING),
            (1, AERON_DRIVER_CONDUCTOR_COMMAND_STATE_DONE),
        ] {
            assert_eq!(aeron_driver_conductor_command_state_t::try_from(code), Ok(expected));
            assert_eq!(i32::from(expected), code);
        }
        for code in [i32::MIN, -2, 2, i32::MAX] {
            assert_eq!(aeron_driver_conductor_command_state_t::try_from(code), Err(code));
        }
        use aeron_driver_native_resource_agent_command_type_enum::*;
        for (code, expected) in [
            (1, AERON_DRIVER_NATIVE_RESOURCE_AGENT_COMMAND_TYPE_RESOLVE_ADDRESS),
            (2, AERON_DRIVER_NATIVE_RESOURCE_AGENT_COMMAND_TYPE_PARSE_CHANNEL),
            (3, AERON_DRIVER_NATIVE_RESOURCE_AGENT_COMMAND_TYPE_FREE_LOG_BUFFER),
            (4, AERON_DRIVER_NATIVE_RESOURCE_AGENT_COMMAND_TYPE_MAP_LOG_BUFFER),
        ] {
            assert_eq!(
                aeron_driver_native_resource_agent_command_type_t::try_from(code),
                Ok(expected)
            );
            assert_eq!(u32::from(expected), code);
        }
        for code in [0, 5, u32::MAX] {
            assert_eq!(
                aeron_driver_native_resource_agent_command_type_t::try_from(code),
                Err(code)
            );
        }
    }

    /// Reads each strategy from C itself: the function its thread calls, and the arguments that
    /// `print_configuration` shows
    #[test]
    fn each_native_idle_strategy_sets_its_c_function_and_arguments() {
        type Idle = unsafe extern "C" fn(*mut std::ffi::c_void, c_int);
        for (strategy, function, arguments) in [
            (NativeIdleStrategy::NoOp, aeron_idle_strategy_noop_idle as Idle, None),
            (
                NativeIdleStrategy::BusySpin,
                aeron_idle_strategy_busy_spinning_idle,
                None,
            ),
            (NativeIdleStrategy::Yielding, aeron_idle_strategy_yielding_idle, None),
            (
                NativeIdleStrategy::Sleeping(Duration::from_micros(50)),
                aeron_idle_strategy_sleeping_idle,
                Some(c"50000"),
            ),
            (
                NativeIdleStrategy::DEFAULT_BACKOFF,
                aeron_idle_strategy_backoff_idle,
                Some(c"10-20-1000-1000000"),
            ),
        ] {
            let context = AeronDriverContext::with_idle_strategies(
                DriverIdleStrategies::default().with(IdleStrategyRole::Sender, strategy),
            )
            .unwrap();
            // SAFETY: the context is live, and C keeps null or a NUL-terminated copy of the arguments.
            unsafe {
                let raw = &*context.get_inner();
                assert!(std::ptr::fn_addr_eq(raw.sender_idle_strategy_func.unwrap(), function));
                let text = raw.sender_idle_strategy_init_args;
                assert_eq!(
                    (!text.is_null()).then(|| CStr::from_ptr(text)),
                    arguments,
                    "{strategy:?}"
                );
            }
        }
    }

    #[test]
    fn driver_rejects_a_send_batch_larger_than_its_vector_capacity() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        let dir = std::env::temp_dir().join(format!("ergo-aeron-invalid-send-batch-{}", Aeron::nano_clock()));
        context.set_dir(&dir.to_string_lossy().into_c_string())?;
        context.set_dir_delete_on_shutdown(true)?;
        context.set_sender_io_vector_capacity(2)?;
        context.set_network_publication_max_messages_per_send(5)?;
        let error = AeronDriver::new(&context).unwrap_err().capture_errmsg();
        assert!(
            error.to_string().contains(
                "network_publication_max_messages_per_send may not exceed sender_io_vector_capacity (2): value=5"
            ),
            "{error}"
        );
        Ok(())
    }

    #[test]
    fn version_check() {
        crate::assert_bundled_aeron_version();
    }

    #[cfg(all(target_os = "linux", feature = "internals"))]
    #[test]
    fn socket_bindings_match_the_native_library() {
        let address = SockaddrStorage::new_zeroed_on_heap();
        address.aeron_set_ipv4_wildcard_host_and_port();
        // Linux writes a 16-bit AF_INET at offset zero. Darwin bindings read
        // an 8-bit family at offset one and return zero.
        assert_eq!(address.ss_family(), 2);
    }

    #[test]
    fn send_message() -> Result<(), AeronCError> {
        crate::test_logger::init(log::LevelFilter::Info);
        let topic = AERON_IPC_STREAM;
        let stream_id = 32;

        let aeron_context = AeronDriverContext::new()?;
        // The default directory may be that of a driver in use, so it is never deleted
        aeron_context.set_dir(&crate::media_driver::testing::unique_dir(&aeron_context).into_c_string())?;
        aeron_context.set_dir_delete_on_shutdown(true)?;
        aeron_context.set_dir_delete_on_start(true)?;

        let driver = AeronDriver::launch_embedded(aeron_context.clone())?;

        info!("aeron dir: {:?}", aeron_context.get_dir_owned());

        let dir = aeron_context.get_dir_owned();
        let ctx = AeronContext::new()?;
        ctx.set_dir(&dir.into_c_string())?;

        #[derive(Default, Debug)]
        struct ErrorCount {
            error_count: usize,
        }

        impl AeronErrorHandlerCallback for ErrorCount {
            fn handle_aeron_error_handler(&mut self, error_code: c_int, msg: &str) {
                error!("Aeron error {}: {}", error_code, msg);
                self.error_count += 1;
            }
        }

        let error_handler = SharedHandler::new_shared(ErrorCount::default());
        ctx.set_error_handler(Some(error_handler.clone()))?;

        struct Test {}
        impl AeronAvailableCounterCallback for Test {
            fn handle_aeron_on_available_counter(
                &mut self,
                counters_reader: &AeronCountersReaderRef,
                registration_id: i64,
                counter_id: i32,
            ) -> () {
                info!(
                    "new counter counters_reader={counters_reader:?} registration_id={registration_id} counter_id={counter_id}"
                );
            }
        }

        impl AeronNewPublicationCallback for Test {
            fn handle_aeron_on_new_publication(
                &mut self,
                channel: &str,
                stream_id: i32,
                session_id: i32,
                correlation_id: i64,
            ) -> () {
                info!("on new publication {channel} {stream_id} {session_id} {correlation_id}")
            }
        }
        let handler = SharedHandler::new_shared(Test {});
        ctx.set_on_available_counter(Some(handler.clone()))?;
        ctx.set_on_new_publication(Some(handler.clone()))?;

        let client = Aeron::new(&ctx)?;
        client.start()?;
        info!("aeron driver started");
        assert!(Aeron::epoch_clock() > 0);
        assert!(Aeron::nano_clock() > 0);

        let counter_async = client.async_add_counter(2543543, "12312312".as_bytes(), "abcd")?;

        let counter = counter_async.poll_blocking(Duration::from_secs(15))?;
        unsafe {
            counter.addr_atomic().fetch_add(1, Ordering::Relaxed);
        }

        let result = client.async_add_publication(topic, stream_id)?;

        let publication = result.poll_blocking(std::time::Duration::from_secs(15))?;

        info!("publication channel: {:?}", publication.channel());
        info!("publication stream_id: {:?}", publication.stream_id());
        info!("publication status: {:?}", publication.channel_status());

        drop(publication);
        drop(counter);
        drop(client);
        driver.stop_and_join()
    }

    #[test]
    pub fn test_debug() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = AeronDriverContext::new()?;

        println!("{:#?}", ctx);

        // Capture the raw context pointer, NOT a context clone: the handler is
        // owned by `ctx` (set_agent_on_start_function stores it as a dependency),
        // so a clone would form a strong-reference cycle (ctx -> handler -> ctx)
        // that close_resource_deferred_if_shared can never drain, leaking the C
        // context. The raw pointer is sound because the handler cannot outlive
        // the context that owns it.
        struct AgentStartHandler {
            ctx_ptr: *mut aeron_driver_context_t,
        }
        // SAFETY: see comment above. The handler is owned by the context and only
        // dereferenced on the driver agent thread while the context is alive.
        unsafe impl Send for AgentStartHandler {}

        impl AeronAgentStartFuncCallback for AgentStartHandler {
            fn handle_aeron_agent_on_start_func(&mut self, role: &str) -> () {
                unsafe {
                    aeron_set_thread_affinity_on_start(
                        self.ctx_ptr as *mut _,
                        std::ffi::CString::new(role).unwrap().into_raw(),
                    );
                }
            }
        }

        let agent_handler = SharedHandler::new_shared(AgentStartHandler {
            ctx_ptr: ctx.get_inner(),
        });
        ctx.set_agent_on_start_function(Some(agent_handler.clone()))?;

        println!("{:#?}", ctx);

        Ok(())
    }

    /// Cpuset affinity is off by default, so applying it changes nothing.
    #[test]
    fn cgroup_cpuset_affinity_is_a_no_op_when_off() -> Result<(), AeronCError> {
        AeronDriverContext::new()?.apply_cgroup_cpuset_affinity()
    }

    #[test]
    #[cfg(target_os = "linux")]
    #[cfg_attr(feature = "backtrace", ignore = "backtrace allocates on each AeronCError")]
    fn affinity_validation_errors_do_not_allocate_on_the_rust_heap() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_thread_affinity_use_cpuset_offsets(false)?;
        context.set_thread_affinity_fail_on_validation_errors(true)?;
        context.set_threading_mode(aeron_threading_mode_enum::AERON_THREADING_MODE_DEDICATED)?;
        let cpu = cpuset()[0];
        context.set_conductor_cpu_affinity(cpu)?;
        context.set_sender_cpu_affinity(cpu)?;
        context.set_receiver_cpu_affinity(-1)?;
        context.set_native_resource_agent_cpu_affinity(-1)?;
        // Two agents on one CPU fail validation regardless of the host's CPU count.
        // Warm Aeron's per-thread error state before counting Rust allocations.
        assert!(context.apply_cgroup_cpuset_affinity().is_err());
        crate::test_alloc::assert_no_heap_allocation(|| {
            let error = context.apply_cgroup_cpuset_affinity().unwrap_err();
            assert_eq!(error.code, -1);
            assert!(error.native_code().is_some_and(|code| code > 0));
            assert_eq!(error.message(), None);
            error.with_last_err_message(|message| assert_ne!(message, "no error"));
        });
        Ok(())
    }

    #[test]
    fn new_driver_configuration_round_trips() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        for tos in [-1, 0, 128, 255] {
            context.set_socket_tos(tos)?;
            assert_eq!(context.get_socket_tos(), tos);
        }
        for invalid in [-2, 256] {
            assert!(context.set_socket_tos(invalid).is_err());
            assert_eq!(context.get_socket_tos(), 255);
        }
        context.set_receiver_poll_to_slow_work_ratio(11)?;
        assert_eq!(context.get_receiver_poll_to_slow_work_ratio(), 11);
        context.set_udp_channel_transport_poller_iteration_threshold(6)?;
        assert_eq!(context.get_udp_channel_transport_poller_iteration_threshold(), 6);
        context.set_udp_channel_transport_poller_socket_poll_limit(8)?;
        assert_eq!(context.get_udp_channel_transport_poller_socket_poll_limit(), 8);
        context.set_thread_affinity_use_cpuset_offsets(true)?;
        assert!(context.get_thread_affinity_use_cpuset_offsets());
        context.set_thread_affinity_fail_on_validation_errors(true)?;
        assert!(context.get_thread_affinity_fail_on_validation_errors());
        Ok(())
    }

    /// The native validators accept an i32 length. Check nonempty and empty slices.
    #[test]
    fn termination_validator_defaults_take_i32_length_slices() {
        let mut token = *b"token";
        // SAFETY: Both native defaults ignore the state and token arguments.
        unsafe {
            assert!(AeronDriver::termination_validator_default_allow(
                std::ptr::null_mut(),
                &mut token
            ));
            assert!(!AeronDriver::termination_validator_default_deny(
                std::ptr::null_mut(),
                &mut token
            ));
            assert!(AeronDriver::termination_validator_default_allow(
                std::ptr::null_mut(),
                &mut []
            ));
        }
    }

    /// Affinity configuration is a no-op off Linux, including cpuset offsets.
    #[test]
    #[cfg(not(target_os = "linux"))]
    fn cgroup_cpuset_affinity_is_a_no_op_off_linux() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_thread_affinity_use_cpuset_offsets(true)?;
        context.apply_cgroup_cpuset_affinity()?;
        Ok(())
    }

    /// A directory that cannot be created is an error the caller reports, not a panic, and nothing
    /// is left running.
    #[test]
    fn launch_embedded_reports_a_directory_that_cannot_be_created() -> Result<(), Box<dyn std::error::Error>> {
        let file = std::env::temp_dir().join(format!("ergo-aeron-unusable-dir-{}", std::process::id()));
        std::fs::write(&file, "a file, not a directory")?;
        let unusable = || -> Result<AeronDriverContext, AeronCError> {
            let context = AeronDriverContext::new()?;
            context.set_dir(&format!("{}/aeron", file.display()).into_c_string())?;
            Ok(context)
        };
        let launched = AeronDriver::launch_embedded(unusable()?);
        std::fs::remove_file(&file)?;
        let error = launched.err().ok_or("the launch succeeded")?;
        assert!(error.message().is_some_and(|message| !message.is_empty()), "{error:?}");
        Ok(())
    }

    /// `kind` says what went wrong, not that something did
    #[test]
    fn a_failed_call_names_its_cause() -> Result<(), AeronCError> {
        const EINVAL: i32 = 22;
        let context = AeronDriverContext::new()?;
        context.set_client_liveness_timeout_ns(1)?;
        // SAFETY: the context is live.
        let status = unsafe { aeron_driver_validate_unblock_timeout(context.get_inner()) };
        let timeout = AeronCError::check_status(status).unwrap_err();
        assert_eq!(timeout.kind(), AeronErrorType::Native(EINVAL), "{timeout}");
        assert!(timeout.message().is_some_and(|text| !text.is_empty()));

        let invoker = AeronDriverContext::new()?;
        invoker.set_dir(&format!("{}cause-{}", invoker.get_dir_owned(), Aeron::nano_clock()).into_c_string())?;
        invoker.set_dir_delete_on_shutdown(true)?;
        invoker.set_threading_mode(AeronThreadingMode::Invoker)?;
        let started = AeronDriver::new(&invoker)?.start().err().unwrap();
        assert_eq!(started.kind(), AeronErrorType::Native(EINVAL), "{started}");
        Ok(())
    }

    /// Whichever way a driver ends, it has closed by then: its directory can go at once, and a new
    /// driver can start in the same place.
    #[test]
    fn a_driver_directory_is_free_as_soon_as_its_driver_ends() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("ergo-aeron-reused-{}", std::process::id()));
        let context = |mode| -> Result<AeronDriverContext, AeronCError> {
            let context = AeronDriverContext::new()?;
            context.set_dir(&dir.display().to_string().into_c_string())?;
            context.set_threading_mode(mode)?;
            Ok(context)
        };
        // Fails if a driver still runs, or has files open there that it writes again
        let delete = || -> std::io::Result<()> {
            assert!(dir.join("cnc.dat").exists());
            std::fs::remove_dir_all(&dir)?;
            assert!(!dir.exists());
            Ok(())
        };
        for round in 0..2 {
            // INVOKER has no threads for `start` to use
            let failed = AeronDriver::new(&context(AeronThreadingMode::Invoker)?)?.start();
            let error = failed.err().ok_or("INVOKER started on threads")?;
            assert!(
                error.message().is_some_and(|text| text.contains("INVOKER")),
                "{error:?}"
            );
            delete()?;

            let threads = AeronDriver::new(&context(AeronThreadingMode::Shared)?)?.start()?;
            let client = Aeron::connect_dir(&threads.context().get_dir_owned())?;
            drop(client);
            if round == 0 {
                drop(threads)
            } else {
                threads.close()?
            }
            delete()?;

            let manual = AeronDriver::new(&context(AeronThreadingMode::Invoker)?)?.start_manual()?;
            for _ in 0..10 {
                manual.idle(manual.do_work()?);
            }
            if round == 0 {
                drop(manual)
            } else {
                manual.close()?
            }
            delete()?;
        }
        Ok(())
    }

    /// A second driver started by mistake on a live driver's directory fails and leaves that
    /// directory alone, even with delete-on-shutdown set.
    #[test]
    fn a_driver_refused_by_a_live_directory_does_not_delete_it() -> Result<(), Box<dyn std::error::Error>> {
        let context = || -> Result<AeronDriverContext, AeronCError> {
            let context = AeronDriverContext::new()?;
            context.set_dir_delete_on_shutdown(true)?;
            context.set_dir(&format!("{}live-{}", context.get_dir_owned(), std::process::id()).into_c_string())?;
            Ok(context)
        };
        let first = context()?;
        first.set_dir_delete_on_start(true)?;
        let dir = first.get_dir_owned();
        let live = AeronDriver::launch_embedded(first)?;
        let second = context()?;
        // The launcher waits up to twice this before Aeron checks the live driver's heartbeat,
        // which must still be younger than it: about 3 s, longer than the heartbeat interval.
        second.set_driver_timeout_ms(1_500)?;
        assert!(AeronDriver::launch_embedded(second).is_err());
        assert!(Path::new(&dir).join("cnc.dat").exists());
        live.stop_and_join()?;
        Ok(())
    }

    /// Delete-on-shutdown is on in every context here. Only the one whose driver made the directory
    /// deletes it.
    #[test]
    fn a_context_deletes_only_a_directory_that_its_driver_made() -> Result<(), Box<dyn std::error::Error>> {
        let dir = testing::unique_dir(&AeronDriverContext::new()?);
        let context = || -> Result<AeronDriverContext, AeronCError> {
            let context = AeronDriverContext::new()?;
            context.set_dir(&dir.as_str().into_c_string())?;
            context.set_dir_delete_on_shutdown(true)?;
            Ok(context)
        };
        let file = Path::new(&dir).join("cnc.dat");

        let first = context()?;
        let running = AeronDriver::new(&first)?.start()?;
        let second = context()?;
        let refused = AeronDriver::new(&second).err().ok_or("two drivers in one directory")?;
        let refused = refused.capture_errmsg().to_string();
        assert!(refused.contains("Active media driver detected"), "{refused}");
        drop(second);
        assert!(file.exists(), "the refused driver deleted the running one's directory");
        let client = Aeron::connect_dir(&dir)?;
        client.add_publication(AERON_IPC_STREAM, 1, Duration::from_secs(5))?;
        drop(client);
        running.close()?;
        drop(first);
        assert!(!Path::new(&dir).exists(), "the driver's own context left the directory");

        // As after a driver that died
        std::fs::create_dir(&dir)?;
        std::fs::write(&file, "")?;
        drop(context()?);
        assert!(file.exists(), "a context without a driver deleted the directory");

        std::fs::remove_file(&file)?;
        let never_started = context()?;
        drop(AeronDriver::new(&never_started)?);
        assert!(file.exists(), "a driver makes the directory before it starts");
        drop(never_started);
        assert!(
            !Path::new(&dir).exists(),
            "a driver that never started left its directory"
        );
        Ok(())
    }

    /// A driver stopped as soon as it is launched joins without an error, and the directory it
    /// deleted on shutdown is gone.
    #[test]
    fn an_embedded_driver_stopped_right_after_launch_joins_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let context = AeronDriverContext::new()?;
        context.set_dir_delete_on_start(true)?;
        context.set_dir_delete_on_shutdown(true)?;
        context.set_dir(&format!("{}early-{}", context.get_dir_owned(), Aeron::nano_clock()).into_c_string())?;
        let dir = context.get_dir_owned();
        let driver = AeronDriver::launch_embedded(context)?;
        driver.stop_and_join()?;
        assert!(!Path::new(&dir).exists());
        Ok(())
    }

    /// Installing the affinity function again keeps the earlier on-start function as its
    /// delegate, rather than making the affinity function call itself.
    #[test]
    fn thread_affinity_on_start_installs_once() -> Result<(), AeronCError> {
        let context = AeronDriverContext::new()?;
        context.set_thread_affinity_on_start()?;
        context.set_thread_affinity_on_start()?;
        // SAFETY: the context is live and no driver reads it.
        let delegate = unsafe { (*context.get_inner()).agent_on_start_func_delegate }.map(|f| f as *const ());
        assert_ne!(delegate, Some(aeron_set_thread_affinity_on_start as *const ()));
        Ok(())
    }

    /// The CPUs in a kernel list such as `0-3,8`.
    #[cfg(target_os = "linux")]
    fn cpu_list(list: &str) -> Vec<i32> {
        list.trim()
            .split(',')
            .flat_map(|range| {
                let (first, last) = range.split_once('-').unwrap_or((range, range));
                first.parse::<i32>().unwrap()..=last.parse::<i32>().unwrap()
            })
            .collect()
    }

    /// The CPUs in the `Cpus_allowed_list` line of a `/proc/<pid>/task/<tid>/status` file.
    #[cfg(target_os = "linux")]
    fn allowed_cpus(status: &Path) -> Vec<i32> {
        let status = std::fs::read_to_string(status).unwrap();
        let mut lines = status.lines();
        cpu_list(lines.find_map(|line| line.strip_prefix("Cpus_allowed_list:")).unwrap())
    }

    /// The CPUs in this process's cpuset: those of the nearest cgroup that has one.
    #[cfg(target_os = "linux")]
    fn cpuset() -> Vec<i32> {
        let cgroups = std::fs::read_to_string("/proc/self/cgroup").unwrap();
        let path = cgroups.lines().find_map(|line| line.strip_prefix("0::/")).unwrap();
        let cpus = Path::new("/sys/fs/cgroup")
            .join(path)
            .ancestors()
            .find_map(|cgroup| std::fs::read_to_string(cgroup.join("cpuset.cpus.effective")).ok());
        cpu_list(&cpus.unwrap())
    }

    /// The four affinity setters: conductor, sender, receiver, native resource agent.
    const SET_CPU: [fn(&AeronDriverContext, i32) -> Result<i32, AeronCError>; 4] = [
        AeronDriverContext::set_conductor_cpu_affinity,
        AeronDriverContext::set_sender_cpu_affinity,
        AeronDriverContext::set_receiver_cpu_affinity,
        AeronDriverContext::set_native_resource_agent_cpu_affinity,
    ];

    /// Each threading mode and, in `SET_CPU` order, whether a thread uses that setter's CPU.
    const USED: [(aeron_threading_mode_enum, [bool; 4]); 4] = [
        (aeron_threading_mode_enum::AERON_THREADING_MODE_DEDICATED, [true; 4]),
        (
            aeron_threading_mode_enum::AERON_THREADING_MODE_SHARED_NETWORK,
            [true, true, false, true],
        ),
        (
            aeron_threading_mode_enum::AERON_THREADING_MODE_SHARED,
            [true, false, false, false],
        ),
        (
            aeron_threading_mode_enum::AERON_THREADING_MODE_INVOKER,
            [true, false, false, false],
        ),
    ];

    /// The CPUs the agents will be pinned to, in `SET_CPU` order.
    fn resolved_cpus(context: &AeronDriverContext) -> [i32; 4] {
        // SAFETY: the context is live and no driver uses it.
        let context = unsafe { &*context.get_inner() };
        [
            context.conductor_cpu_affinity_resolved,
            context.sender_cpu_affinity_resolved,
            context.receiver_cpu_affinity_resolved,
            context.native_resource_agent_cpu_affinity_resolved,
        ]
    }

    /// A CPU that no thread can be pinned to: one past the host's highest. Off Linux, where
    /// Aeron cannot pin threads, any CPU.
    fn unusable_cpu() -> i32 {
        if cfg!(not(target_os = "linux")) {
            return 0;
        }
        let possible = std::fs::read_to_string("/sys/devices/system/cpu/possible").unwrap();
        let highest = possible.trim().rsplit([',', '-']).next().unwrap();
        highest.parse::<i32>().unwrap() + 1
    }

    /// Each setter pins the thread that the driver guide names for it, in every threading mode. An
    /// unusable CPU for a setter that the mode does not use changes nothing.
    #[test]
    #[cfg(target_os = "linux")]
    fn the_affinity_setters_pin_every_driver_thread() -> Result<(), Box<dyn std::error::Error>> {
        type Tasks = Arc<std::sync::Mutex<Vec<(String, std::path::PathBuf)>>>;
        /// Records each agent's role and its thread's `/proc/<pid>/task/<tid>` directory
        struct Started(Tasks);
        impl AeronAgentStartFuncCallback for Started {
            fn handle_aeron_agent_on_start_func(&mut self, role: &str) {
                let task = Path::new("/proc").join(std::fs::read_link("/proc/thread-self").unwrap());
                self.0.lock().unwrap().push((role.to_owned(), task));
            }
        }

        let usable = cpuset();
        let positions: [usize; 4] = std::array::from_fn(|agent| agent % usable.len());
        let cpus = positions.map(|position| usable[position]);
        let threads: [&[(&str, i32)]; 4] = [
            &[
                ("aeron-md-nra", cpus[3]),
                ("conductor", cpus[0]),
                ("receiver", cpus[2]),
                ("sender", cpus[1]),
            ],
            &[
                ("[sender, receiver]", cpus[1]),
                ("aeron-md-nra", cpus[3]),
                ("conductor", cpus[0]),
            ],
            &[("[conductor, sender, receiver]", cpus[0])],
            &[("[conductor, sender, receiver]", cpus[0])],
        ];
        for (((mode, used), threads), offsets) in USED
            .into_iter()
            .zip(threads)
            .flat_map(|mode| [(mode, false), (mode, true)])
        {
            let context = AeronDriverContext::new()?;
            context.set_thread_affinity_use_cpuset_offsets(offsets)?;
            context.set_dir(&format!("{}pin-{}", context.get_dir_owned(), Aeron::nano_clock()).into_c_string())?;
            context.set_dir_delete_on_start(true)?;
            context.set_dir_delete_on_shutdown(true)?;
            context.set_threading_mode(mode)?;
            // `threads` has the classic names, and AERON_THREAD_NAMING can choose others
            context.set_thread_naming(aeron_thread_naming_t::AERON_THREAD_NAMING_CLASSIC)?;
            let tasks = Tasks::default();
            context.set_agent_on_start_function(Some(Started(Arc::clone(&tasks))))?;
            for agent in 0..4 {
                let cpu = match (used[agent], offsets) {
                    (true, false) => cpus[agent],
                    (true, true) => positions[agent] as i32,
                    (false, _) => unusable_cpu(),
                };
                SET_CPU[agent](&context, cpu)?;
            }
            context.set_thread_affinity_on_start()?;
            let expected: [i32; 4] = std::array::from_fn(|agent| if used[agent] { cpus[agent] } else { -1 });
            assert_eq!(resolved_cpus(&context), expected, "{mode:?}, offsets {offsets}");

            let driver = AeronDriver::launch_embedded(context)?;
            let start = std::time::Instant::now();
            while tasks.lock().unwrap().len() < threads.len() && start.elapsed() < Duration::from_secs(5) {
                sleep(Duration::from_millis(10));
            }
            let mut pinned: Vec<_> = tasks
                .lock()
                .unwrap()
                .iter()
                .map(|(role, task)| {
                    let status = task.join("status");
                    let cpus = allowed_cpus(&status);
                    println!("{mode:?} {role}: {} Cpus_allowed_list {cpus:?}", status.display());
                    (role.clone(), cpus)
                })
                .collect();
            driver.stop_and_join()?;
            pinned.sort();
            let threads: Vec<_> = threads
                .iter()
                .map(|(role, cpu)| ((*role).to_owned(), vec![*cpu]))
                .collect();
            assert_eq!(pinned, threads, "{mode:?}, offsets {offsets}");
        }
        Ok(())
    }

    /// A CPU that a driver thread cannot use is an error before the driver starts, from each of the
    /// calls that apply the CPUs, as a CPU number and as a cpuset offset. The error says which
    /// thread, which CPU and why. One for a setter that the threading mode does not use is not an
    /// error.
    #[test]
    fn a_cpu_a_driver_thread_cannot_use_is_an_error() -> Result<(), AeronCError> {
        let apply: [fn(&AeronDriverContext) -> Result<(), AeronCError>; 3] = [
            AeronDriverContext::set_thread_affinity_on_start,
            AeronDriverContext::apply_cgroup_cpuset_affinity,
            |context| {
                context
                    .aeron_driver_validate_and_apply_affinity_configuration()
                    .map(|_| ())
            },
        ];
        for ((mode, used), apply) in USED.into_iter().flat_map(|mode| apply.map(|apply| (mode, apply))) {
            for (agent, role) in ["conductor", "sender", "receiver", "native resource agent"]
                .into_iter()
                .enumerate()
            {
                for (cpu, offsets) in [(unusable_cpu(), false), (256, false), (unusable_cpu(), true)] {
                    let context = AeronDriverContext::new()?;
                    context.set_threading_mode(mode)?;
                    context.set_thread_affinity_use_cpuset_offsets(offsets)?;
                    SET_CPU[agent](&context, cpu)?;
                    let applied = apply(&context).map_err(AeronCError::capture_errmsg);
                    if !used[agent] {
                        applied?;
                        assert_eq!(resolved_cpus(&context), [-1; 4], "{mode:?}");
                        continue;
                    }
                    let error = applied.unwrap_err();
                    let message = error.message().unwrap();
                    let problem = if cfg!(not(target_os = "linux")) {
                        "only on Linux"
                    } else if offsets {
                        "must be less than cpuset count"
                    } else if cpu > 255 {
                        "only to CPUs 0 to 255"
                    } else {
                        "the host does not have that CPU"
                    };
                    assert!(message.contains(problem), "{mode:?} {role} {cpu}: {message}");
                    if cfg!(not(target_os = "linux")) || !offsets {
                        let thread = format!("driver's {role} thread to CPU {cpu} (set as {cpu})");
                        assert!(message.contains(&thread), "{message}");
                    }
                }
            }
        }
        Ok(())
    }

    /// The context starts with the CPUs from the environment. An agent whose CPU is then unset is
    /// not pinned, with cpuset offsets too.
    #[test]
    fn an_agent_without_a_cpu_is_not_pinned_to_an_earlier_one() -> Result<(), AeronCError> {
        for offsets in [false, true] {
            let context = AeronDriverContext::new()?;
            // SAFETY: the context is live and no driver uses it. Its init does this for a CPU from
            // the environment, which this test cannot set because other tests read it.
            unsafe { (*context.get_inner()).sender_cpu_affinity_resolved = 0 };
            context.set_sender_cpu_affinity(-1)?;
            context.set_thread_affinity_use_cpuset_offsets(offsets)?;
            context.apply_cgroup_cpuset_affinity()?;
            assert_eq!(resolved_cpus(&context), [-1; 4], "offsets {offsets}");
        }
        Ok(())
    }

    /// Aeron's affinity function runs as each agent starts, and still calls the on-start
    /// function set before it.
    #[test]
    fn thread_affinity_on_start_keeps_the_previous_on_start_function() -> Result<(), Box<dyn std::error::Error>> {
        struct Roles(Arc<std::sync::Mutex<Vec<String>>>);
        impl AeronAgentStartFuncCallback for Roles {
            fn handle_aeron_agent_on_start_func(&mut self, role: &str) {
                self.0.lock().unwrap().push(role.to_owned());
            }
        }

        let context = AeronDriverContext::new()?;

        context.set_dir(&format!("{}{}", context.get_dir_owned(), Aeron::nano_clock()).into_c_string())?;
        context.set_dir_delete_on_start(true)?;
        context.set_dir_delete_on_shutdown(true)?;
        context.set_threading_mode(aeron_threading_mode_enum::AERON_THREADING_MODE_DEDICATED)?;
        context.set_thread_naming(aeron_thread_naming_t::AERON_THREAD_NAMING_CLASSIC)?;
        let roles = Arc::new(std::sync::Mutex::new(Vec::new()));
        context.set_agent_on_start_function(Some(Roles(Arc::clone(&roles))))?;
        context.set_thread_affinity_on_start()?;
        let installed = context.get_agent_on_start_function().map(|f| f as *const ());
        assert_eq!(installed, Some(aeron_set_thread_affinity_on_start as *const ()));

        let driver = AeronDriver::launch_embedded(context.clone())?;
        let start = std::time::Instant::now();
        while roles.lock().unwrap().len() < 4 && start.elapsed() < Duration::from_secs(5) {
            sleep(Duration::from_millis(10));
        }
        driver.stop_and_join()?;
        let mut seen = roles.lock().unwrap().clone();
        seen.sort();
        assert_eq!(seen, ["aeron-md-nra", "conductor", "receiver", "sender"]);
        Ok(())
    }
}
