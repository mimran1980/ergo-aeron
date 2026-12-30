mod native_text {
    /// # Safety
    /// A non-null pointer must hold live, immutable NUL-terminated bytes for `'a`.
    pub(super) unsafe fn native_text_from_ptr<'a>(pointer: *const std::ffi::c_char) -> &'a str {
        if pointer.is_null() {
            return "";
        }
        // SAFETY: the caller guarantees the non-null pointer's extent and lifetime.
        unsafe { std::ffi::CStr::from_ptr(pointer) }
            .to_str()
            .unwrap_or_default()
    }

    /// `None` for a null pointer.
    ///
    /// # Safety
    /// As [`native_text_from_ptr`].
    pub(super) unsafe fn native_text_if_any<'a>(pointer: *const std::ffi::c_char) -> Option<&'a str> {
        // SAFETY: the caller guarantees the non-null pointer.
        (!pointer.is_null()).then(|| unsafe { native_text_from_ptr(pointer) })
    }

    /// Text from C that can name a path, such as an error. It is NUL-terminated if there is no `length`.
    /// Invalid UTF-8 is an empty string. On Windows C writes paths in the code page of the computer, so
    /// there such text is converted.
    ///
    /// # Safety
    /// The pointer is null, or its text stays live and unchanged for `'a`.
    pub(super) unsafe fn decoded_text<'a>(
        pointer: *const std::ffi::c_char,
        length: Option<usize>,
    ) -> std::borrow::Cow<'a, str> {
        // SAFETY: the caller's contract.
        let bytes: &'a [u8] = unsafe {
            match length {
                _ if pointer.is_null() => &[],
                Some(length) => std::slice::from_raw_parts(pointer.cast(), length),
                None => std::ffi::CStr::from_ptr(pointer).to_bytes(),
            }
        };
        #[cfg(windows)]
        if std::str::from_utf8(bytes).is_err() {
            return super::from_code_page(bytes).into();
        }
        std::str::from_utf8(bytes).unwrap_or_default().into()
    }

    // The generator emits tokens, which discard comments in `quote!` blocks.
    macro_rules! borrow_native_text {
        ($read:expr) => {{
            // SAFETY: the getter's caller guarantees that the object's native text
            // stays live and unchanged through the borrow.
            unsafe { $read }
        }};
    }

    macro_rules! with_native_text {
        ($read:expr, $f:expr) => {{
            // SAFETY: the handle keeps the data alive. The getter documents which
            // calls the closure must avoid to keep the data unchanged.
            $f(unsafe { $read })
        }};
    }

    pub(super) use {borrow_native_text, with_native_text};
}

use native_text::native_text_from_ptr;

impl<S: ResourceStorage<aeron_t>> Aeron<S> {
    #[inline]
    unsafe fn update_client_handler<H: ResourceHandleExt>(
        &self,
        pair: &H,
        retain: bool,
        name: &str,
        call: unsafe extern "C" fn(*mut aeron_t, *mut H::Native) -> i32,
    ) -> Result<i32, AeronCError>
    where
        SharedResource: AcceptDependency<ResourceRef<ManagedCResource<H::Native>>>,
    {
        if retain {
            let owner = self
                .inner
                .as_owned()
                .ok_or_else(|| AeronCError::with_message(-1, "callback registration requires an owning client"))?;
            // A failed add can still be queued in C. Retain before submitting it.
            owner.add_handle_dependency(pair);
        }
        // SAFETY: the caller passes the matching Aeron C function for `H::Native`. Since Aeron
        // 1.54.4 the command lives on the heap, so a conductor timeout returns an error
        let result = unsafe { call(self.get_inner(), pair.resource().get()) };
        let status = AeronCError::check_status(result);
        #[cfg(feature = "log-c-bindings")]
        log::info!(
            "{name}({:p}, {:p}) -> {result}",
            self.get_inner(),
            pair.resource().get()
        );
        status
    }

    /// Adds a handler for available counters.
    /// The client retains the handler until cleanup, including when C returns an error.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn add_available_counter_handler(&self, pair: &AeronAvailableCounterPair) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe {
            self.update_client_handler(
                pair,
                true,
                stringify!(aeron_add_available_counter_handler),
                aeron_add_available_counter_handler,
            )
        }
    }

    /// Removes a handler for available counters.
    /// Removal keeps Rust's retained handler alive until client cleanup.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn remove_available_counter_handler(
        &self,
        pair: &AeronAvailableCounterPair,
    ) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe {
            self.update_client_handler(
                pair,
                false,
                stringify!(aeron_remove_available_counter_handler),
                aeron_remove_available_counter_handler,
            )
        }
    }

    /// Adds a handler for unavailable counters.
    /// The client retains the handler until cleanup, including when C returns an error.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn add_unavailable_counter_handler(
        &self,
        pair: &AeronUnavailableCounterPair,
    ) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe {
            self.update_client_handler(
                pair,
                true,
                stringify!(aeron_add_unavailable_counter_handler),
                aeron_add_unavailable_counter_handler,
            )
        }
    }

    /// Removes a handler for unavailable counters.
    /// Removal keeps Rust's retained handler alive until client cleanup.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn remove_unavailable_counter_handler(
        &self,
        pair: &AeronUnavailableCounterPair,
    ) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe {
            self.update_client_handler(
                pair,
                false,
                stringify!(aeron_remove_unavailable_counter_handler),
                aeron_remove_unavailable_counter_handler,
            )
        }
    }

    /// Adds a handler for client close.
    /// The client retains the handler until cleanup, including when C returns an error.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn add_close_handler(&self, pair: &AeronCloseClientPair) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe { self.update_client_handler(pair, true, stringify!(aeron_add_close_handler), aeron_add_close_handler) }
    }

    /// Removes a handler for client close.
    /// Removal keeps Rust's retained handler alive until client cleanup.
    ///
    /// Calling this from a client callback (the conductor thread) times out and returns an error
    #[inline]
    pub fn remove_close_handler(&self, pair: &AeronCloseClientPair) -> Result<i32, AeronCError> {
        // SAFETY: `call` is the matching Aeron C function; since Aeron 1.54.4 its command lives on the heap
        unsafe {
            self.update_client_handler(
                pair,
                false,
                stringify!(aeron_remove_close_handler),
                aeron_remove_close_handler,
            )
        }
    }
}

pub static AERON_IPC_STREAM: &std::ffi::CStr = c"aeron:ipc";

impl AeronPublicationErrorValues {
    /// Borrow a publication error frame without taking ownership.
    ///
    /// # Safety
    /// Supply a non-null, aligned frame and keep it and its trailing message live
    /// and unchanged because Aeron reads past the header. Use [`Self::try_to_owned`]
    /// to retain a callback's frame.
    #[inline]
    pub unsafe fn from_ptr(ptr: *mut aeron_publication_error_values_t) -> Self {
        Self {
            inner: unsafe { Borrowed::new_unchecked(ptr) },
        }
    }

    /// Copy an empty-message error frame into inline storage.
    ///
    /// # Safety
    /// Set `value.error_message_length` to zero because Aeron would read past
    /// the inline header. Use [`Self::try_to_owned`] on a frame with a message.
    #[inline]
    pub unsafe fn from_native(
        value: aeron_publication_error_values_t,
    ) -> AeronPublicationErrorValues<Inline<aeron_publication_error_values_t>> {
        AeronPublicationErrorValues::from_resource(Inline::new(value))
    }

    /// The full message as UTF-8, read in place. Invalid UTF-8 returns `"<invalid UTF-8>"`.
    /// Use [`Self::error_message_bytes`] to read the original bytes.
    pub fn error_message(&self) -> &str {
        std::str::from_utf8(self.error_message_bytes()).unwrap_or("<invalid UTF-8>")
    }

    /// The full message bytes, read in place.
    pub fn error_message_bytes(&self) -> &[u8] {
        let ptr = self.get_inner();
        // SAFETY: the message follows the frame and lives as long as it. `error_message` marks its
        // first byte.
        unsafe {
            std::slice::from_raw_parts(
                std::ptr::addr_of!((*ptr).error_message).cast::<u8>(),
                self.error_message_length() as usize,
            )
        }
    }

    /// Copy this error frame and its full message so it can outlive the callback.
    /// Aeron allocates the copy. Reading the borrowed frame does not allocate.
    pub fn try_to_owned(&self) -> Result<AeronPublicationErrorValuesOwned, AeronCError> {
        let ptr = ManagedCResource::initialise(|out| unsafe {
            aeron_publication_error_values_copy(out, self.get_inner())
        })?;
        // The native copy owns the full frame and message.
        Ok(AeronPublicationErrorValuesOwned(unsafe { Self::from_ptr(ptr) }))
    }
}

/// A publication error frame copied by [`AeronPublicationErrorValues::try_to_owned`].
pub struct AeronPublicationErrorValuesOwned(AeronPublicationErrorValuesRef);

impl std::error::Error for AeronPublicationErrorValuesOwned {}

impl std::fmt::Debug for AeronPublicationErrorValuesOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AeronPublicationErrorValuesOwned")
            .field("registration_id", &self.registration_id())
            .field("session_id", &self.session_id())
            .field("stream_id", &self.stream_id())
            .field("error_code", &self.error_code())
            .field("error_message", &self.error_message())
            .finish()
    }
}

impl std::fmt::Display for AeronPublicationErrorValuesOwned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "publication error {} (registration {})",
            self.error_code(),
            self.registration_id()
        )?;
        let message = self.error_message();
        if !message.is_empty() {
            write!(f, ": {message}")?;
        }
        Ok(())
    }
}

impl std::ops::Deref for AeronPublicationErrorValuesOwned {
    type Target = AeronPublicationErrorValuesRef;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// SAFETY: the copy holds immutable values and bytes. Aeron frees it with no thread affinity.
unsafe impl Send for AeronPublicationErrorValuesOwned {}
unsafe impl Sync for AeronPublicationErrorValuesOwned {}

impl Drop for AeronPublicationErrorValuesOwned {
    fn drop(&mut self) {
        unsafe { aeron_publication_error_values_delete(self.0.get_inner()) };
    }
}

// Threading policies and the shared-handle allowlist live in thread_safety.rs.

/// High-level connection state of a publication or subscription.
///
/// [`AeronPublication::status`] / [`AeronSubscription::status`] derive
/// `Disconnected` / `Connected` / `Closed` from the handle's `is_closed` /
/// `is_connected` flags. `BackPressured` is only observable at `offer` /
/// `try_claim` time (via the returned error) and is reported by
/// [`AeronStatus::from_error`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AeronStatus {
    /// No publication/subscription image is currently connected.
    Disconnected,
    /// At least one image/publication is connected and the channel is usable.
    Connected,
    /// The publication is applying back-pressure; retry the offer shortly.
    BackPressured,
    /// The publication/subscription has been closed and is unusable.
    Closed,
}

impl AeronStatus {
    /// Derive a status from an `offer` / `try_claim` error when it corresponds
    /// to a known transition (`BackPressured` / `Closed`). Returns `None` for
    /// errors that are not status-like (e.g. `MaxPositionExceeded`).
    pub const fn from_error(error: &AeronOfferError) -> Option<Self> {
        match error {
            AeronOfferError::BackPressured => Some(Self::BackPressured),
            AeronOfferError::Closed => Some(Self::Closed),
            AeronOfferError::NotConnected => Some(Self::Disconnected),
            _ => None,
        }
    }
}

/// How one of Aeron's own threads waits when it has no work. Choose it when you create the context:
///
/// - for the client's conductor, with [`AeronContext::with_idle_strategy`]
/// - for the media driver's threads, with `AeronDriverContext::with_idle_strategies`
/// - for blocking archive calls, with `AeronArchiveContext::with_idle_strategy`
///
/// A loop in your own code uses a type that implements [`IdleStrategy`] instead, such as
/// [`BackoffIdleStrategy`].
///
/// No strategy pins its thread to a core.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NativeIdleStrategy {
    /// Return at once. The thread uses a whole core.
    NoOp,
    /// Keep spinning without giving up the CPU. The thread uses a whole core. On x86-64 each spin
    /// also runs a pause instruction.
    BusySpin,
    /// Yield the thread, so another one can run on its core.
    Yielding,
    /// Sleep for this long.
    Sleeping(Duration),
    /// Spin `max_spins` times, then yield `max_yields` times, then sleep. The first sleep lasts
    /// `min_park` and each one after it doubles, up to `max_park`. Work starts the spins again.
    Backoff {
        max_spins: u64,
        max_yields: u64,
        min_park: Duration,
        max_park: Duration,
    },
}

impl NativeIdleStrategy {
    /// Aeron's own backoff: 10 spins, 20 yields, then sleeps from 1 µs to 1 ms.
    pub const DEFAULT_BACKOFF: Self = Self::Backoff {
        max_spins: 10,
        max_yields: 20,
        min_park: Duration::from_micros(1),
        max_park: Duration::from_millis(1),
    };

    /// The name and arguments that Aeron's C loader takes. A sleep always has its period, because
    /// C sleeps for 1 ns without one.
    fn native_text(self) -> (&'static std::ffi::CStr, Option<std::ffi::CString>) {
        match self {
            Self::NoOp => (c"noop", None),
            Self::BusySpin => (c"spin", None),
            Self::Yielding => (c"yield", None),
            Self::Sleeping(period) => (c"sleeping", Some(cformat!("{}", duration_to_nanos(period)))),
            Self::Backoff {
                max_spins,
                max_yields,
                min_park,
                max_park,
            } => {
                let (min_park, max_park) = (duration_to_nanos(min_park), duration_to_nanos(max_park));
                (c"backoff", Some(cformat!("{max_spins}-{max_yields}-{min_park}-{max_park}")))
            }
        }
    }

    /// Passes the strategy to a context's two C setters, which copy the text.
    ///
    /// # Safety
    /// `context` is live, and no client or driver uses it.
    pub(crate) unsafe fn set_on<C>(
        self,
        context: *mut C,
        set_arguments: unsafe extern "C" fn(*mut C, *const std::ffi::c_char) -> i32,
        set_strategy: unsafe extern "C" fn(*mut C, *const std::ffi::c_char) -> i32,
    ) -> Result<(), AeronCError> {
        let (name, arguments) = self.native_text();
        let arguments = arguments.as_ref().map_or(std::ptr::null(), |text| text.as_ptr());
        // SAFETY: the caller guarantees the context. C reads the arguments when it sets the strategy.
        unsafe {
            AeronCError::check_status(set_arguments(context, arguments))?;
            AeronCError::check_status(set_strategy(context, name.as_ptr()))?;
        }
        Ok(())
    }

    /// The strategy that a C function and its state run, or `None` when the function is not one of
    /// Aeron's five.
    ///
    /// # Safety
    /// `state` is the live state that belongs to `idle`.
    pub(crate) unsafe fn from_native(
        idle: aeron_idle_strategy_func_t,
        state: *const std::ffi::c_void,
    ) -> Option<Self> {
        let idle = idle?;
        let is = |native: unsafe extern "C" fn(*mut std::ffi::c_void, i32)| std::ptr::fn_addr_eq(idle, native);
        if is(aeron_idle_strategy_noop_idle) {
            Some(Self::NoOp)
        } else if is(aeron_idle_strategy_busy_spinning_idle) {
            Some(Self::BusySpin)
        } else if is(aeron_idle_strategy_yielding_idle) {
            Some(Self::Yielding)
        } else if is(aeron_idle_strategy_sleeping_idle) {
            // SAFETY: the state of this function is its period, which never changes.
            Some(Self::Sleeping(Duration::from_nanos(unsafe { *state.cast::<u64>() })))
        } else if is(aeron_idle_strategy_backoff_idle) {
            // SAFETY: the state of this function starts with these settings, which never change.
            let settings = unsafe { state.cast::<BackoffSettings>().read() };
            Some(Self::Backoff {
                max_spins: settings.max_spins,
                max_yields: settings.max_yields,
                min_park: Duration::from_nanos(settings.min_park_period_ns),
                max_park: Duration::from_nanos(settings.max_park_period_ns),
            })
        } else {
            None
        }
    }
}

/// The start of C's `aeron_idle_strategy_backoff_state_t`, which no Aeron header declares. The
/// tests compare it with the state that C creates.
#[repr(C)]
struct BackoffSettings {
    pre_pad: [u8; AERON_CACHE_LINE_LENGTH - std::mem::size_of::<u64>()],
    max_spins: u64,
    max_yields: u64,
    min_park_period_ns: u64,
    max_park_period_ns: u64,
}

/// One of Aeron's idle strategies with the state that C allocated for it.
struct LoadedIdleStrategy {
    idle: unsafe extern "C" fn(*mut std::ffi::c_void, i32),
    state: *mut std::ffi::c_void,
}

impl LoadedIdleStrategy {
    /// # Safety
    /// `name` and `arguments` are null or NUL-terminated.
    unsafe fn load(name: *const std::ffi::c_char, arguments: *const std::ffi::c_char) -> Result<Self, AeronCError> {
        let mut state = std::ptr::null_mut();
        // SAFETY: the caller guarantees the text, and C fills in `state`.
        match unsafe { aeron_idle_strategy_load(name, &mut state, std::ptr::null(), arguments) } {
            Some(idle) => Ok(Self { idle, state }),
            None => Err(AeronCError::from_status(-1)),
        }
    }
}

impl Drop for LoadedIdleStrategy {
    fn drop(&mut self) {
        // SAFETY: C allocated the state, or left it null, and only this value uses it.
        unsafe { aeron_free(self.state) };
    }
}

// The conductor (or its invoker) is the only writer. A reader may race a second
// notification, including the final one that follows a missed heartbeat.
struct LatestError {
    generation: std::sync::atomic::AtomicU64,
    code: std::sync::atomic::AtomicI32,
    length: std::sync::atomic::AtomicUsize,
    message: [std::sync::atomic::AtomicU8; 1024],
}

impl LatestError {
    fn new() -> Self {
        Self {
            generation: 0.into(),
            code: 0.into(),
            length: 0.into(),
            message: [const { std::sync::atomic::AtomicU8::new(0) }; 1024],
        }
    }

    fn record(&self, code: i32, message: &str) {
        use std::sync::atomic::Ordering::{Relaxed, Release};
        let generation = self.generation.load(Relaxed);
        self.generation.store(generation + 1, Relaxed);
        // A reader that sees any new field must also see the odd generation.
        self.code.store(code, Release);
        let length = message.floor_char_boundary(self.message.len());
        self.length.store(length, Release);
        for (dest, byte) in self.message.iter().zip(message.bytes().take(length)) {
            dest.store(byte, Release);
        }
        self.generation.store(generation + 2, Release);
    }

    fn count(&self) -> u64 {
        // `record` adds one before it writes and one after
        self.generation.load(std::sync::atomic::Ordering::Acquire) / 2
    }

    fn read(&self) -> Option<AeronCError> {
        use std::sync::atomic::Ordering::Acquire;
        loop {
            let generation = self.generation.load(Acquire);
            if generation == 0 {
                return None;
            }
            if generation & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let code = self.code.load(Acquire);
            let mut message = [0; 1024];
            let bytes = &mut message[..self.length.load(Acquire)];
            for (dest, src) in bytes.iter_mut().zip(&self.message) {
                *dest = src.load(Acquire);
            }
            if self.generation.load(Acquire) == generation {
                return Some(AeronCError::native(code, code, String::from_utf8_lossy(bytes).into_owned()));
            }
        }
    }
}

struct ClientErrorHandler<F> {
    latest: ResourceRef<LatestError>,
    user: Option<SharedHandler<F>>,
}

impl<T: NativeResource> ManagedCResource<T> {
    /// For a client, whether it has closed. `None` for any other dependency.
    fn closed_if_client(dependency: &dyn std::any::Any) -> Option<bool> {
        let client = dependency.downcast_ref::<ResourceRef<ManagedCResource<aeron_t>>>()?;
        // SAFETY: the dependency keeps the client allocated.
        Some(unsafe { aeron_is_closed(client.get()) })
    }
}

impl<F: AeronErrorHandlerCallback> ClientErrorHandler<F> {
    fn report(&self, code: i32, message: &str) {
        // C reports a lost driver and a late conductor twice. The first report has code 0 and does
        // not say which it is. The second follows at once and names the cause.
        let unnamed = AeronErrorType::ClientErrorClientIllegalState.code();
        self.latest.record(if code == 0 { unnamed } else { code }, message);
        if let Some(handler) = &self.user {
            // Close joins the conductor. It cannot wait for an application lock.
            let Some(mut user) = SharedCallback::try_lock::<F>(&handler.inner) else {
                return;
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                user.on_client_error(code, message);
            }));
        }
    }
}

/// The error handler that C calls. `clientd` is the recorder that the context retains.
unsafe extern "C" fn aeron_error_handler_t_callback_shared<F: AeronErrorHandlerCallback>(
    clientd: *mut std::ffi::c_void,
    errcode: std::ffi::c_int,
    message: *const std::ffi::c_char,
) {
    // SAFETY: the context retains the recorder through `aeron_close`, and nothing borrows it mutably.
    let recorder = unsafe { &*clientd.cast::<ClientErrorHandler<F>>() };
    // SAFETY: C keeps the message live for this call.
    recorder.report(errcode, &unsafe { native_text::decoded_text(message, None) });
}

impl AeronContext {
    /// Create a `AeronContext` struct and initialize with default values.
    #[doc(alias = "aeron_context_init")]
    #[inline]
    pub fn new() -> Result<Self, AeronCError> {
        crate::log_build();
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_context_init()");
        let resource = ManagedCResource::<aeron_context_t>::new(
            // SAFETY: C writes the new context to the pointer.
            |context| unsafe { aeron_context_init(context) },
            // SAFETY: this runs once, for a live context.
            Some(Box::new(|context| unsafe { aeron_context_close(*context) })),
            false,
        )?;
        let context = Self { inner: CResource::new(ResourceRef::new(resource)) };
        // Its client shares this record, for `Aeron::last_error`
        context.inner.add_dependency(ResourceRef::new(LatestError::new()));
        context.set_error_handler::<NoHandler>(None)?;
        Ok(context)
    }

    /// Call this before `Aeron::new`, which copies the handler. That client
    /// never calls a handler set later. If a later handler captures a clone of
    /// that client, neither is ever freed.
    ///
    /// The client records the error first. None restores the recorder alone.
    /// The conductor skips user dispatch if the returned handler is locked.
    /// Keep callbacks nonblocking and free of allocations and logging.
    /// This handle keeps the callback alive until C cleanup finishes. Borrowed handles cannot, so
    /// they do not have this method.
    /// Dropping the handler does not unregister the callback.
    /// Returns the [`SharedHandler`] so you can access its state. You can pass a closure with a
    /// matching signature.
    #[inline]
    pub fn set_error_handler<AeronErrorHandlerHandlerImpl: AeronErrorHandlerCallback + Send + 'static>(
        &self,
        handler: Option<AeronErrorHandlerHandlerImpl>,
    ) -> Result<Option<SharedHandler<AeronErrorHandlerHandlerImpl>>, AeronCError> {
        let owner = self.inner.owner();
        let latest = owner
            .get_dependency::<ResourceRef<LatestError>>()
            .ok_or_else(|| AeronCError::with_message(-1, "missing client error storage"))?;
        let handler = handler.map(SharedHandler::new_shared);
        let recorder = ResourceRef::new(ClientErrorHandler { latest, user: handler.clone() });
        // SAFETY: the context is live and keeps the recorder, whose type matches the callback.
        let result = unsafe {
            aeron_context_set_error_handler(
                self.get_inner(),
                Some(aeron_error_handler_t_callback_shared::<AeronErrorHandlerHandlerImpl>),
                ResourceRef::as_ptr(&recorder).cast_mut().cast(),
            )
        };
        // Read C's error before a logger can call C and replace it
        let outcome = AeronCError::check_status(result);
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_context_set_error_handler() -> {result}");
        outcome?;
        // A client copies the handler when it is created, so a later call must not free the one it uses
        owner.add_dependency(recorder);
        Ok(handler)
    }

    /// End the process on a client error, as Aeron's own handler does: it prints
    /// `ERROR: (<code>): <message>` to stderr and exits with status 1. Replaces any handler of yours.
    pub fn exit_on_error(&self) -> Result<(), AeronCError> {
        self.set_error_handler(Some(|code: i32, message: &str| -> () {
            // Best effort: a closed stderr must not stop the exit.
            let _ = std::io::Write::write_fmt(&mut std::io::stderr(), format_args!("ERROR: ({code}): {message}\n"));
            std::process::exit(1)
        }))?;
        Ok(())
    }

    /// Handle the error frames about your publications, which a subscriber sends when, for example, it
    /// rejects one. Aeron's own handler does nothing. This takes a handler, not an `Option`, because
    /// Aeron calls it without a check.
    ///
    /// Call this before `Aeron::new`, which copies the handler. It runs on the client conductor, so do
    /// not block in it.
    /// This handle keeps the callback alive until C cleanup finishes. Borrowed handles cannot, so
    /// they do not have this method.
    /// Dropping the handler does not unregister the callback.
    /// Returns the [`SharedHandler`] so you can access its state. You can pass a closure with a
    /// matching signature.
    #[inline]
    pub fn set_publication_error_frame_handler<
        AeronPublicationErrorFrameHandlerHandlerImpl: AeronPublicationErrorFrameHandlerCallback + Send + 'static,
    >(
        &self,
        handler: AeronPublicationErrorFrameHandlerHandlerImpl,
    ) -> Result<SharedHandler<AeronPublicationErrorFrameHandlerHandlerImpl>, AeronCError> {
        let handler = SharedHandler::new_shared(handler);
        // SAFETY: the context is live and keeps the handler, whose type matches the callback.
        let result = unsafe {
            aeron_context_set_publication_error_frame_handler(
                self.get_inner(),
                Some(
                    aeron_publication_error_frame_handler_t_callback::<
                        AeronPublicationErrorFrameHandlerHandlerImpl,
                        SharedCallback,
                    >,
                ),
                handler.as_raw(),
            )
        };
        // Read C's error before a logger can call C and replace it
        let outcome = AeronCError::check_status(result);
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_context_set_publication_error_frame_handler() -> {result}");
        outcome?;
        // A client copies the handler when it is created, so a later call must not free the one it uses
        self.inner.owner().add_dependency(handler.clone());
        Ok(handler)
    }
}

impl Aeron {
    /// Ask the driver for an available session ID before publishing on this stream.
    /// Call [`AeronAsyncGetNextAvailableSessionId::poll`] until it returns an ID or an error.
    /// In invoker mode call [`Self::main_do_work`] between polls.
    /// Cost: allocates a request. C keeps an unfinished request until the client closes.
    pub fn async_next_session_id(&self, stream_id: i32) -> Result<AeronAsyncGetNextAvailableSessionId, AeronCError> {
        let request = ManagedCResource::new(
            // SAFETY: C fills the output slot and the request retains this client.
            |out| unsafe { aeron_async_next_session_id(out, self.get_inner(), stream_id) },
            None,
            false,
        )?;
        request.add_handle_dependency(self);
        Ok(AeronAsyncGetNextAvailableSessionId {
            inner: CResource::new(ResourceRef::new(request)),
        })
    }

    /// Create or reopen a static counter. It outlives the client that created it
    /// and lasts until the driver stops. Find it again with
    /// [`AeronCountersReader::find_by_type_id_and_registration_id`] using the same type ID and registration ID.
    ///
    /// Call `cancel()` or drop the pending request to cancel it.
    /// The driver may still have created the counter.
    /// Cost: allocates a request and copies the key and label.
    pub fn async_add_static_counter(
        &self,
        type_id: i32,
        key: &[u8],
        label: &str,
        registration_id: i64,
    ) -> Result<AeronAsyncAddCounter, AeronCError> {
        let request = ManagedCResource::new(
            // SAFETY: C copies both buffers on submission and the request retains this client.
            |out| unsafe {
                aeron_async_add_static_counter(
                    out,
                    self.get_inner(),
                    type_id,
                    key.as_ptr(),
                    key.len(),
                    label.as_ptr().cast(),
                    label.len(),
                    registration_id,
                )
            },
            Some(AeronAsyncAddCounter::cancel_cleanup(self)),
            false,
        )?;
        request.add_handle_dependency(self);
        Ok(AeronAsyncAddCounter {
            inner: CResource::new(ResourceRef::new(request)),
        })
    }

    /// Wait up to `timeout` for [`Self::async_add_static_counter`]. A timeout cancels
    /// the request. The driver may still have created the counter.
    /// Use the same type ID and registration ID to reopen it.
    /// Cost: allocates and waits with exponential backoff.
    pub fn add_static_counter(
        &self,
        type_id: i32,
        key: &[u8],
        label: &str,
        registration_id: i64,
        timeout: Duration,
    ) -> Result<AeronCounter, AeronCError> {
        let mut idle = BackoffIdleStrategy::new();
        RegistrationWait::new(timeout, &mut idle).register(
            self,
            || self.async_add_static_counter(type_id, key, label, registration_id),
            AeronAsyncAddCounter::poll,
        )
    }

    /// Latest conductor error, including errors delivered to a custom handler.
    /// Reading leaves it in place. The message is capped at 1024 UTF-8 bytes.
    /// A new connection starts with no error.
    ///
    /// Cost: every call takes a mutex. After an error, it also copies the message into a new
    /// `String`. In a poll loop call [`Self::check_open`]. The error it returns already carries
    /// this one.
    pub fn last_error(&self) -> Option<AeronCError> {
        self.inner.get_dependency::<ResourceRef<LatestError>>()?.read()
    }

    /// How many errors the conductor has reported, including those delivered to a custom handler.
    ///
    /// A loop that remembers the count sees new errors without a handler of its own:
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// fn report_errors(client: &Aeron, seen: &mut u64) {
    ///     let count = client.error_count();
    ///     if count != *seen {
    ///         let latest = client.last_error().map(|error| error.to_string());
    ///         eprintln!("{} new Aeron errors, the latest: {latest:?}", count - *seen);
    ///         *seen = count;
    ///     }
    /// }
    /// ```
    ///
    /// Only the latest text is kept, so the count also says how many you missed. Aeron reports some
    /// faults twice, such as a driver that was killed, and both reports count.
    ///
    /// Cost: every call takes a mutex. Call it now and then, not on each pass of a busy loop.
    pub fn error_count(&self) -> u64 {
        self.inner
            .get_dependency::<ResourceRef<LatestError>>()
            .map_or(0, |latest| latest.count())
    }

    /// Check for client loss on an idle cycle. C marks the client closed just
    /// before delivering the final error, so a racing read can see closure first.
    /// [`AeronErrorType::ClientErrorClientIllegalState`] means that C has not named the cause yet:
    /// check again to get it.
    #[inline]
    pub fn check_open(&self) -> Result<(), AeronCError> {
        if self.is_closed() { Err(self.why_closed()) } else { Ok(()) }
    }

    /// Runs the conductor of a client in agent-invoker mode, and returns how much work it did. For a
    /// client with a conductor thread, it only does what [`Self::check_open`] does.
    ///
    /// Call it on each pass of a loop that is given a client and does not know its mode:
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn on_message(_message: &[u8], _header: &AeronHeader) {}
    /// # fn pass(client: &Aeron, subscription: &AeronSubscription) -> Result<i32, AeronCError> {
    /// let fragments = subscription.poll_fragments(on_message, 10)?;
    /// Ok(fragments + client.do_work()?)
    /// # }
    /// ```
    ///
    /// In agent-invoker mode, call it only from the thread that makes every other call on this client.
    ///
    /// Cost: two short calls into C more than [`Self::main_do_work`], which is for a loop that knows that
    /// its client is in agent-invoker mode.
    ///
    /// # Errors
    ///
    /// The client has closed. The error names the cause, as for [`Self::check_open`].
    #[inline]
    pub fn do_work(&self) -> Result<i32, AeronCError> {
        // SAFETY: this handle keeps the client open, and the client its context.
        if !unsafe { aeron_context_get_use_conductor_agent_invoker(aeron_context(self.get_inner())) } {
            return if self.is_closed() { Err(self.why_closed()) } else { Ok(0) };
        }
        self.main_do_work().map_err(|error| self.why_no_work(error))
    }

    // Out of line, so that the compiler still inlines `do_work` into the loop around it
    #[cold]
    #[inline(never)]
    fn why_no_work(&self, error: AeronCError) -> AeronCError {
        self.check_open().err().unwrap_or(error)
    }

    #[cold]
    #[inline(never)]
    fn why_closed(&self) -> AeronCError {
        self.last_error().unwrap_or_else(|| {
            AeronCError::with_message(AeronErrorType::ClientErrorClientIllegalState.code(), "Aeron client closed")
        })
    }

    /// Whether a media driver runs in `aeron_dir`: it wrote its heartbeat at most `timeout` ago. It looks
    /// once, never waits, and needs no client.
    ///
    /// Creating a client with [`Self::new`] or [`Self::connect_dir`] blocks while no driver runs. In a
    /// loop that must not wait, call this on each pass, and create the client once it returns `true`:
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # use std::time::Duration;
    /// # fn pass(client: &mut Option<Aeron>) -> Result<(), AeronCError> {
    /// if client.is_none() && Aeron::is_driver_active(c"/dev/shm/aeron-app", Duration::from_secs(3)) {
    ///     *client = Some(Aeron::connect_dir("/dev/shm/aeron-app")?);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// A driver writes its heartbeat about once a second, so a `timeout` of 3 seconds is enough. After a
    /// crash, this returns `true` until the `timeout` has passed. After a clean stop it returns `false`
    /// at once.
    ///
    /// `false` can also mean that this process may not read the driver's files, or that the driver is an
    /// incompatible version. [`Self::check_driver`] returns the reason.
    ///
    /// Cost: it maps the driver's `cnc.dat` and closes it again.
    pub fn is_driver_active(aeron_dir: &std::ffi::CStr, timeout: std::time::Duration) -> bool {
        Self::check_driver(aeron_dir, timeout).is_ok()
    }

    /// [`Self::is_driver_active`] that says why no driver runs in `aeron_dir`. It looks once, never waits,
    /// and needs no client.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # use std::time::Duration;
    /// # fn pass(client: &mut Option<Aeron>) -> Result<(), AeronCError> {
    /// if client.is_none() {
    ///     match Aeron::check_driver(c"/dev/shm/aeron-app", Duration::from_secs(3)) {
    ///         Ok(()) => *client = Some(Aeron::connect_dir("/dev/shm/aeron-app")?),
    ///         // Look again on the next pass
    ///         Err(error) if error.kind() == AeronErrorType::ClientErrorDriverTimeout => {}
    ///         Err(error) => return Err(error),
    ///     }
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// A client must also be able to write to the driver's files. This does not check that, because a
    /// monitor only reads.
    ///
    /// # Errors
    ///
    /// The message names the file or the age of the heartbeat.
    ///
    /// - [`AeronErrorType::ClientErrorDriverTimeout`]: no driver has started there, it is still starting, it
    ///   has stopped, or its last heartbeat is older than `timeout`. Look again later.
    /// - Any other: waiting does not help. This process may not read the driver's files, or the driver is
    ///   an incompatible version.
    pub fn check_driver(aeron_dir: &std::ffi::CStr, timeout: std::time::Duration) -> Result<(), AeronCError> {
        // C's `aeron_is_driver_active` waits for a driver that is starting, and needs to write to the file
        let mut heartbeat = None;
        AeronCnc::read(aeron_dir, |cnc| heartbeat = cnc.driver_heartbeat_ms()).map_err(|error| {
            if error.kind() == AeronErrorType::ClientErrorDriverTimeout { Self::why_no_cnc(aeron_dir) } else { error }
        })?;
        let reason = match heartbeat.map(|heartbeat| Self::epoch_clock() - heartbeat) {
            Some(age) if age <= duration_to_millis(timeout) as i64 => return Ok(()),
            Some(age) => format!("the last heartbeat of the media driver is {age} ms old"),
            None => "the media driver has stopped".into(),
        };
        Err(AeronCError::with_message(AeronErrorType::ClientErrorDriverTimeout.code(), reason))
    }

    /// Why C finds no complete `cnc.dat`. It takes a file that it may not read for a missing one.
    #[cold]
    fn why_no_cnc(aeron_dir: &std::ffi::CStr) -> AeronCError {
        let file = std::path::Path::new(&*aeron_dir.to_string_lossy()).join("cnc.dat");
        let reason = match std::fs::File::open(&file) {
            Ok(_) => "a media driver is starting, and has not finished",
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => "no media driver has made",
            Err(error) => {
                let cause = error.raw_os_error().unwrap_or_default();
                return AeronCError::native(-1, cause, format!("cannot read {}: {error}", file.display()));
            }
        };
        let message = format!("{reason} {}", file.display());
        AeronCError::with_message(AeronErrorType::ClientErrorDriverTimeout.code(), message)
    }

    /// Create a `Aeron` client struct and initialize from the `AeronContext` struct.
    ///
    /// Blocks the thread while no media driver runs, at most for the driver timeout, 10 seconds by
    /// default. In a loop, call [`Self::is_driver_active`] on each pass first, and connect once it
    /// returns `true`.
    ///
    /// The given `AeronContext` struct will be used exclusively by the client. Do not reuse between clients.
    ///
    /// # Parameters
    ///
    /// - `context` to use for initialization.
    ///
    /// Set every option on the context first. A later change has no reliable effect: the client
    /// copies most settings here, and reads the invoker setting again while it runs.
    #[doc(alias = "aeron_init")]
    #[inline]
    pub fn new(context: &AeronContext) -> Result<Self, AeronCError> {
        let context_use = context
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "client requires an owned context"))?
            .reserve_context()?;
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_init()");
        let native_context = context.get_inner();
        let resource = ManagedCResource::<aeron_t>::new(
            // SAFETY: the context is live, and reserved for this client.
            move |client| unsafe { crate::init_client(client, native_context) },
            // SAFETY: this runs once, for a live client.
            Some(Box::new(|client| unsafe { aeron_close(*client) })),
            false,
        )?;
        context_use.commit();
        let client = Self { inner: CResource::new(ResourceRef::new(resource)).into() };
        // `last_error` reads the record here, without going through the context
        if let Some(latest) = context.inner.get_dependency::<ResourceRef<LatestError>>() {
            client.inner.add_dependency(latest);
        }
        client.inner.add_handle_dependency(context);
        Ok(client)
    }

    /// Connect to the media driver in Aeron's default directory, with default settings. See
    /// [`Self::connect_dir`].
    ///
    /// Blocks the thread while no media driver runs, at most for the driver timeout, 10 seconds by
    /// default. In a loop, call [`Self::is_driver_active`] on each pass first, and connect once it
    /// returns `true`.
    pub fn connect_default() -> Result<Aeron, AeronCError> {
        Self::connect_with(&AeronContext::new()?)
    }

    /// Connect to the media driver in `dir` in one call: context, client and conductor start.
    ///
    /// Blocks the thread while no media driver runs, at most for the driver timeout, 10 seconds by
    /// default. In a loop, call [`Self::is_driver_active`] on each pass first, and connect once it
    /// returns `true`.
    ///
    /// To set an error handler, the driver timeout or an idle strategy, build the
    /// [`AeronContext`] yourself and use [`Aeron::new`].
    /// The conductor records faults for [`Self::last_error`] and leaves recovery to the caller.
    pub fn connect_dir(dir: &str) -> Result<Aeron, AeronCError> {
        let context = AeronContext::new()?;
        context.set_dir(&std::ffi::CString::new(dir).map_err(|_| nul_in_text())?)?;
        Self::connect_with(&context)
    }

    fn connect_with(context: &AeronContext) -> Result<Aeron, AeronCError> {
        let aeron = Aeron::new(context)?;
        aeron.start()?;
        Ok(aeron)
    }
}

/// The longest duration passed to C, about 146 years. C adds a timeout to its signed nanosecond
/// clock, so `i64::MAX` would overflow and expire at once
const MAX_DURATION_NANOS: i64 = i64::MAX / 2;

fn duration_to_nanos(value: std::time::Duration) -> i64 {
    value.as_nanos().min(MAX_DURATION_NANOS as u128) as i64
}

fn duration_to_millis(value: std::time::Duration) -> u64 {
    let millis = value.as_nanos().div_ceil(1_000_000);
    millis.min((MAX_DURATION_NANOS / 1_000_000) as u128) as u64
}

impl AeronContext {
    /// Create a context whose client conductor waits with `strategy`. The strategy cannot change
    /// later, because the conductor's thread uses it.
    ///
    /// [`Self::new`] keeps Aeron's default, a 16 ms sleep. The environment variable
    /// `AERON_CLIENT_IDLE_SLEEP_DURATION` changes how long that sleep is. `set_idle_sleep_duration`
    /// does not: it changes only how often the conductor checks its timeouts.
    ///
    /// ```
    /// #![forbid(unsafe_code)]
    /// use ergo_aeron::{AeronContext, NativeIdleStrategy};
    ///
    /// let context = AeronContext::with_idle_strategy(NativeIdleStrategy::BusySpin)?;
    /// assert_eq!(context.get_idle_strategy(), Some(NativeIdleStrategy::BusySpin));
    /// # Ok::<(), ergo_aeron::AeronCError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// C could not create the context, or a [`NativeIdleStrategy::Backoff`] setting has more than
    /// 16 digits. C holds a sleep in nanoseconds.
    pub fn with_idle_strategy(strategy: NativeIdleStrategy) -> Result<Self, AeronCError> {
        let context = Self::new()?;
        // SAFETY: the context is new, so no client uses it.
        unsafe {
            strategy.set_on(
                context.get_inner(),
                aeron_context_set_idle_strategy_init_args,
                aeron_context_set_idle_strategy,
            )?;
        }
        Ok(context)
    }
}

impl<S: ResourceStorage<aeron_context_t>> AeronContext<S> {
    /// The strategy that the client's conductor waits with. `None` only when C code gave the
    /// context a strategy that is not one of Aeron's own.
    ///
    /// Cost: this allocates.
    #[must_use]
    pub fn get_idle_strategy(&self) -> Option<NativeIdleStrategy> {
        let context = self.get_inner();
        // SAFETY: the context is live, and its strategy's text does not change after creation. C
        // resolves the name, so both of Aeron's names for a sleep read back as one strategy.
        unsafe {
            let loaded = LoadedIdleStrategy::load(
                aeron_context_get_idle_strategy(context),
                aeron_context_get_idle_strategy_init_args(context),
            )
            .ok()?;
            NativeIdleStrategy::from_native(Some(loaded.idle), loaded.state)
        }
    }
}

/// **Counters and Control (CnC) file** is the shared-memory interface between the
/// media driver and its clients.
///
/// The CnC file contains:
/// - **Counters**: stream positions, recording positions, liveness indicators,
///   and application-defined counters.
/// - **Error log**: distinct driver errors with observation counts and timestamps.
/// - **To-driver / to-clients** command buffers.
///
/// `AeronCnc` is a read-only view of the CnC file. Use it to inspect driver
/// state, dump counters, or read the error log. Loss reports are in the separate
/// `loss-report.dat` file, read with `loss_reporter_read`
///
/// # Trusted files
///
/// As in Aeron, the directory's `cnc.dat` and `loss-report.dat` are trusted to be files a
/// media driver wrote: their headers and lengths are not re-checked. Only point it at a
/// directory a driver of this Aeron version owns; a truncated or corrupt file can make C read
/// out of bounds
///
/// # Two access patterns
///
/// [`Self::read`] opens the CnC file, runs a closure, then closes it. Use it for
/// one-shot queries
///
/// [`Self::open`] returns an owning handle that keeps the file mapped until drop.
/// Use it for repeated queries
impl AeronCnc {
    /// Open the CnC file, run `handler`, then close it. Accepts `&CStr` so `c""`
    /// literals work directly. The handle is lent as `&`, so it cannot leave the call, even by
    /// swapping it with another read's handle
    #[inline]
    pub fn read(aeron_dir: &std::ffi::CStr, mut handler: impl FnMut(&AeronCncRef)) -> Result<(), AeronCError> {
        let cnc = ManagedCResource::initialise(move |cnc| unsafe { aeron_cnc_init(cnc, aeron_dir.as_ptr(), 0) })?;
        // Close on unwind too, so a panicking handler does not leak the mapped file
        struct CloseOnDrop(*mut aeron_cnc_t);
        impl Drop for CloseOnDrop {
            fn drop(&mut self) {
                unsafe { aeron_cnc_close(self.0) };
            }
        }
        let _close = CloseOnDrop(cnc);
        let cnc = unsafe { AeronCnc::from_ptr(cnc) };
        handler(&cnc);
        Ok(())
    }

    /// Open the CnC file and return an **owned handle** you can store and poll
    /// repeatedly (e.g. a monitoring loop). Allocates the resource wrapper on
    /// the heap; closed on drop. Accepts `&CStr` so `c""` literals work.
    #[inline]
    pub fn open(aeron_dir: &std::ffi::CStr) -> Result<AeronCnc, AeronCError> {
        let resource = ManagedCResource::<aeron_cnc_t>::new(
            move |cnc| unsafe { aeron_cnc_init(cnc, aeron_dir.as_ptr(), 0) },
            Some(Box::new(move |cnc| unsafe {
                aeron_cnc_close(*cnc);
                0
            })),
            false,
        )?;
        Ok(Self {
            inner: CResource::new(ResourceRef::new(resource)),
        })
    }
}
impl<S: ResourceStorage<aeron_cnc_t>> AeronCnc<S> {
    /// When the media driver last wrote its heartbeat, in epoch milliseconds, or `None` after the
    /// driver has shut down. A live driver writes it about once a second, so an old time means that
    /// the driver was killed or is stuck. Compare it with [`Aeron::epoch_clock`].
    // The C name says that a client sends the heartbeat. The driver writes it
    #[doc(alias = "aeron_cnc_to_driver_heartbeat")]
    #[inline]
    #[must_use]
    pub fn driver_heartbeat_ms(&self) -> Option<i64> {
        // SAFETY: the handle keeps the file mapped.
        let timestamp = unsafe { aeron_cnc_to_driver_heartbeat(self.get_inner()) };
        (timestamp != AERON_NULL_VALUE).then_some(timestamp)
    }

    /// How long the driver keeps a client that sends no keepalive.
    #[inline]
    pub fn client_liveness_timeout(&self) -> Result<std::time::Duration, AeronCError> {
        Ok(self.get_constants()?.client_liveness_timeout())
    }

    /// [`Self::client_liveness_timeout`] in nanoseconds.
    #[inline]
    pub fn client_liveness_timeout_ns(&self) -> Result<i64, AeronCError> {
        Ok(self.get_constants()?.client_liveness_timeout_ns())
    }
}

impl<S: ResourceStorage<aeron_cnc_constants_t>> AeronCncConstants<S> {
    /// How long the driver keeps a client that sends no keepalive.
    #[inline]
    #[must_use]
    pub fn client_liveness_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.client_liveness_timeout_ns() as u64)
    }

    /// [`Self::client_liveness_timeout`] in nanoseconds.
    #[inline]
    #[must_use]
    pub fn client_liveness_timeout_ns(&self) -> i64 {
        self.get_inner_ref().client_liveness_timeout
    }
}

impl<S: ResourceStorage<aeron_cnc_metadata_t>> AeronCncMetadata<S> {
    /// How long the driver keeps a client that sends no keepalive.
    #[inline]
    #[must_use]
    pub fn client_liveness_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_nanos(self.client_liveness_timeout_ns() as u64)
    }

    /// [`Self::client_liveness_timeout`] in nanoseconds.
    #[inline]
    #[must_use]
    pub fn client_liveness_timeout_ns(&self) -> i64 {
        self.get_inner_ref().client_liveness_timeout
    }
}

#[cfg(feature = "internals")]
impl<S: ResourceStorage<aeron_uri_params_t>> AeronUriParams<S> {
    /// A parameter that holds a time, such as `5s`, or `None` when the URI does not have it.
    ///
    /// # Errors
    ///
    /// The value is not a time.
    pub fn aeron_uri_get_timeout(
        &self,
        param_name: &std::ffi::CStr,
    ) -> Result<Option<std::time::Duration>, AeronCError> {
        Ok(self.aeron_uri_get_timeout_ns(param_name)?.map(std::time::Duration::from_nanos))
    }
}

impl AeronHeader {
    /// Borrow a native pointer without taking ownership.
    /// # Safety
    /// Supply the header that Aeron passed to a fragment handler, and use it only until that
    /// handler returns. The getters read its frame without a check.
    #[inline]
    pub unsafe fn from_ptr(ptr: *mut aeron_header_t) -> AeronHeader<Borrowed<aeron_header_t>> {
        // SAFETY: the caller's contract.
        AeronHeader { inner: unsafe { Borrowed::new_unchecked(ptr) } }
    }
}

impl<S: ResourceStorage<aeron_header_t>> AeronHeader<S> {
    /// The image for this header, borrowed for the header's lifetime.
    pub fn image(&self) -> Option<Ref<'_, AeronImage>> {
        let ptr = self.context();
        if ptr.is_null() {
            None
        } else {
            // SAFETY: image polls set the context to the image (aeron_image.c) and the fragment
            // assembler copies it (aeron_fragment_assembler.h), so non-null is always an image
            Some(Ref::new(unsafe { AeronImage::from_ptr(ptr as *mut aeron_image_t) }))
        }
    }

    /// The fragment's data frame, read in place.
    #[inline]
    fn frame_values(&self) -> &aeron_data_header_t {
        // SAFETY: `aeron_header_t` (aeron_image.h) starts with its `aeron_data_header_t *frame`.
        // Aeron sets it before every handler call and keeps it valid until the handler returns.
        // ergo-aeron's `aeron_claim_commit_roundtrip_is_received` test catches a layout change.
        unsafe { &**self.get_inner().cast::<*const aeron_data_header_t>() }
    }

    /// Session id of this fragment.
    #[inline]
    pub fn session_id(&self) -> i32 {
        self.frame_values().session_id
    }

    /// Stream id of this fragment.
    #[inline]
    pub fn stream_id(&self) -> i32 {
        self.frame_values().stream_id
    }

    /// Reserved value of this fragment. The sender can set it, for example to a send time (see
    /// [`AeronClaim::set_reserved_value`]) so the receiver can measure latency. A channel with
    /// [`TimestampOffset::Reserved`] makes the media driver write a timestamp here instead. `0`
    /// when neither did.
    #[inline]
    pub fn reserved_value(&self) -> i64 {
        self.frame_values().reserved_value
    }

    /// Term id of this fragment.
    #[inline]
    pub fn term_id(&self) -> i32 {
        self.frame_values().term_id
    }

    /// Term offset of this fragment.
    #[inline]
    pub fn term_offset(&self) -> i32 {
        self.frame_values().term_offset
    }

    /// Flags of this fragment. [`bindings::AERON_DATA_HEADER_BEGIN_FLAG`] marks the first fragment of a
    /// message, and [`bindings::AERON_DATA_HEADER_END_FLAG`] the last. A message in one fragment, or from
    /// an assembler, has both.
    #[inline]
    pub fn flags(&self) -> u8 {
        self.frame_values().frame_header.flags
    }

    /// Where this fragment starts in the stream. [`Self::position`] is where it ends. From an
    /// assembler, both are of the whole message.
    ///
    /// Store this position to read the message again, for example with a replay that starts here.
    #[inline]
    pub fn start_position(&self) -> i64 {
        self.position() - i64::from(self.next_term_offset() - self.term_offset())
    }
}

impl AeronCncMetadata {
    /// Map the driver's CnC file read-only until the last handle drops. `None` while the driver is
    /// starting: the file does not exist yet or is not complete, so try again later. A process that
    /// may not read the file gets `None` too, so put a limit on the wait.
    ///
    /// Cost: allocates a handle and maps the file.
    ///
    /// # Errors
    ///
    /// The file cannot be mapped, or an Aeron version with another file format wrote it.
    pub fn load_from_file(aeron_dir: &std::ffi::CStr) -> Result<Option<Self>, AeronCError> {
        let Some((metadata, mapping)) = MappedCnc::load(aeron_dir)? else {
            return Ok(None);
        };
        let mut mapping = Some(mapping);
        let resource = ManagedCResource::<aeron_cnc_metadata_t>::new(
            |out| {
                // SAFETY: `out` is the slot that the resource passes in.
                unsafe { *out = metadata };
                0
            },
            // Keep the file mapped until the final cleanup
            Some(Box::new(move |_| {
                drop(mapping.take());
                0
            })),
            false,
        )?;
        Ok(Some(Self {
            inner: CResource::new(ResourceRef::new(resource)),
        }))
    }

    /// Read driver metadata once and return what `f` returns. `None`, without calling `f`, while
    /// the driver is starting, as for [`Self::load_from_file`].
    ///
    /// Cost: maps the CnC file read-only for the closure.
    ///
    /// # Errors
    ///
    /// As [`Self::load_from_file`].
    pub fn read_from_file<R>(
        aeron_dir: &std::ffi::CStr,
        f: impl FnOnce(&AeronCncMetadataRef) -> R,
    ) -> Result<Option<R>, AeronCError> {
        let Some((metadata, _mapping)) = MappedCnc::load(aeron_dir)? else {
            return Ok(None);
        };
        // SAFETY: `_mapping` keeps the file mapped until this returns or `f` panics
        Ok(Some(f(&unsafe { AeronCncMetadata::from_ptr(metadata) })))
    }
}

/// A CnC file mapped read-only, unmapped on drop.
struct MappedCnc(aeron_mapped_file_t);

impl MappedCnc {
    /// The metadata at the start of the file, or `None` while the driver has not written it all.
    fn load(aeron_dir: &std::ffi::CStr) -> Result<Option<(*mut aeron_cnc_metadata_t, Self)>, AeronCError> {
        let mut file = aeron_mapped_file_t { addr: std::ptr::null_mut(), length: 0 };
        let mut metadata = std::ptr::null_mut();
        // SAFETY: both outputs live through the call. C leaves the file mapped only on success.
        let result =
            unsafe { aeron_cnc_map_readonly_file_and_load_metadata(aeron_dir.as_ptr(), &mut file, &mut metadata) };
        use aeron_cnc_load_result_t::*;
        match result {
            AERON_CNC_LOAD_SUCCESS => Ok(Some((metadata, Self(file)))),
            AERON_CNC_LOAD_AWAIT_FILE
            | AERON_CNC_LOAD_AWAIT_MMAP
            | AERON_CNC_LOAD_AWAIT_VERSION
            | AERON_CNC_LOAD_AWAIT_CNC_DATA => Ok(None),
            AERON_CNC_LOAD_FAILED => Err(AeronCError::from_status(-1)),
        }
    }
}

impl Drop for MappedCnc {
    fn drop(&mut self) {
        // SAFETY: C mapped this file, and nothing else unmaps it
        unsafe { aeron_unmap(&mut self.0) };
    }
}

unsafe extern "C" fn ergo_aeron_image_visitor<F: FnMut(&AeronImageRef)>(
    image: *mut aeron_image_t,
    clientd: *mut ::std::os::raw::c_void,
) {
    let f = &mut *(clientd as *mut F);
    let image = unsafe { AeronImage::from_ptr(image) };
    // caught so C can release the image list refcount, then raised by for_each_image
    catch_panic((), || f(&image));
}

// Start before submission. Tracking elapsed time also supports durations too
// large to add to this platform's Instant.
struct RegistrationWait<'a> {
    start: std::time::Instant,
    timeout: Duration,
    idle: &'a mut dyn IdleStrategy,
}

impl<'a> RegistrationWait<'a> {
    fn new(timeout: Duration, idle: &'a mut dyn IdleStrategy) -> Self {
        let start = std::time::Instant::now();
        idle.reset();
        Self { start, timeout, idle }
    }

    /// Checks the time before every attempt but the first, so a zero timeout still tries once
    fn wait<T>(
        &mut self,
        client: Option<&Aeron>,
        mut attempt: impl FnMut() -> Result<Option<T>, AeronCError>,
    ) -> Result<T, AeronCError> {
        loop {
            if let Some(value) = attempt()? {
                return Ok(value);
            }
            let work = client.map_or(Ok(0), Aeron::do_work)?;
            self.idle.idle(work);
            if self.start.elapsed() >= self.timeout {
                return Err(AeronErrorType::TimedOut.into());
            }
        }
    }

    /// Sends a request and waits for its answer. With no time left it sends nothing
    fn register<P, T>(
        &mut self,
        client: &Aeron,
        mut submit: impl FnMut() -> Result<P, AeronCError>,
        mut poll: impl FnMut(&P) -> Result<Option<T>, AeronCError>,
    ) -> Result<T, AeronCError> {
        if self.start.elapsed() >= self.timeout {
            return Err(AeronErrorType::TimedOut.into());
        }
        let mut pending = None;
        self.wait(Some(client), || {
            let result = match &pending {
                None => submit().map(|request| {
                    pending = Some(request);
                    None
                }),
                Some(request) => poll(request),
            };
            match result {
                // A failed poll consumed the request, so this sends a new one
                Err(error) if error.is_retryable() => {
                    pending = None;
                    Ok(None)
                }
                other => other,
            }
        })
    }
}

impl AeronAsyncDestination {
    /// Check once whether the driver has made the change: `Some(())` when it has, or `None` while
    /// it is pending. Stop polling every clone after `Some(())` or an error, because C frees the
    /// operation then.
    ///
    /// In agent invoker mode call [`Aeron::main_do_work`] between polls.
    ///
    /// # Errors
    ///
    /// The driver refused the change, or did not answer in time.
    pub fn poll(&self) -> Result<Option<()>, AeronCError> {
        let owner = self.inner.owner();
        if owner.is_resource_released() {
            return Ok(None);
        }
        // SAFETY: the operation is live until its first terminal result, and each kind of
        // destination has the same poll in C.
        let result = unsafe { aeron_publication_async_destination_poll(self.get_inner()) };
        if result == 0 {
            return Ok(None);
        }
        let outcome = AeronCError::check_status(result);
        owner.mark_resource_released();
        outcome.map(|_| Some(()))
    }
}

impl AeronSubscription {
    /// A retained image handle for `index`, or `None` when no such image exists.
    ///
    /// The returned [`AeronImage`] releases the image when it drops. Until then the image
    /// stays valid even once it becomes unavailable: [`AeronImage::is_closed`] turns true,
    /// polling reads nothing more, and its log buffer stays mapped. The image keeps the
    /// native subscription open, so [`Self::close`] waits for the image to drop
    ///
    /// Each call returns a new handle, and every handle to the same image shares one position
    /// with the subscription, which the borrow checker cannot see. Do not poll one handle
    /// inside a poll of another handle to the same image or of its subscription: that
    /// delivers fragments twice. Aeron Java and C++ do not check for this either
    ///
    /// The image is one publisher session: a publisher that reconnects with a new session
    /// is a new image, so poll the subscription, or fetch the new image, to follow it. To
    /// keep an image passed to an image callback, whose arguments are valid only during the
    /// call, retain it here (or with [`Self::image_by_session_id`]) on your own subscription.
    ///
    /// Warning: the image is not `Send`, but the `Send` subscription can move to another
    /// thread while the image lives. Polling the image on one thread while another thread
    /// polls the subscription (or another handle to that image) races the subscriber
    /// position, which delivers fragments twice or skips them. Keep both on one thread
    ///
    /// Cost: each handle returned makes two heap allocations and updates two atomic reference
    /// counts, and dropping it undoes all of that. Get the handle once and poll it many times.
    pub fn image_at_index(&self, index: usize) -> Option<AeronImage> {
        let image = unsafe { aeron_subscription_image_at_index(self.get_inner(), index) };
        self.wrap_retained_image(image)
    }

    /// A retained image handle for `session_id`, or `None` when no such image exists.
    /// Same automatic-release semantics as [`Self::image_at_index`].
    /// The same threading warning applies as for [`Self::image_at_index`]
    ///
    /// Cost: a scan of the image list, then on a match the same as [`Self::image_at_index`]. Use
    /// [`Self::with_image_by_session_id`] for a single look at the image.
    pub fn image_by_session_id(&self, session_id: i32) -> Option<AeronImage> {
        let image = unsafe { aeron_subscription_image_by_session_id(self.get_inner(), session_id) };
        self.wrap_retained_image(image)
    }

    /// Pass the image of `session_id` to `f` and return what `f` returns, or `None` when no such
    /// image exists. The image is valid only inside the closure. Use
    /// [`Self::image_by_session_id`] for a handle that outlives it.
    /// The same threading warning applies as for [`Self::image_at_index`]
    ///
    /// ```no_run
    /// # fn position(subscription: &ergo_aeron::AeronSubscription, session_id: i32) -> Option<i64> {
    /// subscription.with_image_by_session_id(session_id, |image| image.position())
    /// # }
    /// ```
    ///
    /// Cost: a scan of the image list, then on a match two atomic updates of that image's
    /// reference count. It does not allocate.
    pub fn with_image_by_session_id<R>(&self, session_id: i32, f: impl FnOnce(&AeronImageRef) -> R) -> Option<R> {
        struct ReleaseOnDrop(*mut aeron_image_t);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                // SAFETY: the lookup below retained this image once, and this releases it once,
                // also when `f` panics
                unsafe { aeron_image_release(self.0) };
            }
        }
        // SAFETY: the handle keeps the subscription open
        let image = unsafe { aeron_subscription_image_by_session_id(self.get_inner(), session_id) };
        if image.is_null() {
            return None;
        }
        let retained = ReleaseOnDrop(image);
        // SAFETY: the reference taken above keeps the image alive until `retained` drops
        let image = unsafe { AeronImage::from_ptr(retained.0) };
        Some(f(&image))
    }

    fn wrap_retained_image(&self, image: *mut aeron_image_t) -> Option<AeronImage> {
        if image.is_null() {
            return None;
        }
        let subscription = self.inner.owner().clone();
        let resource = ManagedCResource::<aeron_image_t>::new(
            move |ctx| {
                unsafe { *ctx = image };
                0
            },
            Some(Box::new(move |ctx| {
                // Capturing the owner keeps the native subscription open until this release
                let _ = &subscription;
                unsafe { aeron_image_release(*ctx) }
            })),
            false,
        )
        .ok()?;
        Some(AeronImage {
            inner: CResource::new(ResourceRef::new(resource)).into(),
        })
    }

    /// Call `f` with each current image. The image is valid only inside the closure. Use
    /// [`Self::image_at_index`] or [`Self::image_by_session_id`] for a handle that outlives it.
    /// Like the polls, it must not run on the conductor thread: it moves the image list on
    ///
    /// Cost: Aeron retains each image during your closure and releases it afterwards, which is two
    /// atomic updates of a reference count per image. It does not allocate.
    pub fn for_each_image<F: FnMut(&AeronImageRef)>(&self, mut f: F) {
        unsafe {
            aeron_subscription_for_each_image(
                self.get_inner(),
                Some(ergo_aeron_image_visitor::<F>),
                &mut f as *mut _ as *mut ::std::os::raw::c_void,
            )
        }
        resume_caught_panic();
    }
}

#[cfg(feature = "internals")]
impl AeronUri<CResource<aeron_uri_t>> {
    /// Parse the first `uri_length` bytes of a channel URI.
    ///
    /// Use `AeronUri::new_zeroed_on_heap()`. C stores pointers into the record's
    /// own text, so the record must stay at a stable address when the handle moves.
    /// Parsing again invalidates the previous parameters on every clone.
    /// Cost: locks the cleanup slot. C allocates space for extra parameters. The last clone frees it.
    #[inline]
    pub fn parse(&self, uri_length: usize, uri: &std::ffi::CStr) -> Result<i32, AeronCError> {
        if uri_length > uri.to_bytes().len() {
            return Err(AeronCError::with_message(-1, "URI length exceeds the supplied string"));
        }
        // Only a parse on this allocation owns its array. A shallow clone_struct
        // starts without cleanup. A failed parse can also leave an array behind.
        let mut cleanup = self.inner.0.cleanup.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(close) = cleanup.as_mut() {
            let mut ptr = self.get_inner();
            close(&mut ptr);
        } else {
            *cleanup = Some(Box::new(|ptr| {
                // SAFETY: the owner calls this before reparse or before freeing the box.
                unsafe { aeron_uri_close(*ptr) };
                0
            }));
        }
        // SAFETY: the input is bounded and the heap allocation keeps mutable_uri
        // at the same address for the lifetime of the parsed fields.
        AeronCError::check_status(unsafe { aeron_uri_parse(uri_length, uri.as_ptr(), self.get_inner()) })
    }
}

/// A name that Aeron C defines, as text.
const fn native_name(constant: &'static [u8]) -> &'static std::ffi::CStr {
    match std::ffi::CStr::from_bytes_until_nul(constant) {
        Ok(name) => name,
        Err(_) => panic!("Aeron's names end in a NUL"),
    }
}

/// How a publication waits for its receivers, for [`AeronUriStringBuilder::fc`].
///
/// A setting that you leave out keeps the media driver's default. For an option without a name
/// here, such as `rrwm`, set the whole parameter: `builder.put_str(c"fc", "max,rrwm:8")`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChannelFlowControl {
    /// Follow the fastest receiver. A slower one can lose data.
    Max,
    /// Follow the slowest receiver.
    Min {
        /// How many receivers must be present before the publication counts as connected
        group_min_size: Option<i32>,
        /// How long to wait for a silent receiver before going on without it
        timeout: Option<Duration>,
    },
    /// Follow the slowest receiver that sends this group tag, and ignore the others.
    Tagged {
        /// The tag. Receivers set theirs with [`AeronUriStringBuilder::gtag`]
        group_tag: Option<i64>,
        /// How many tagged receivers must be present before the publication counts as connected
        group_min_size: Option<i32>,
        /// How long to wait for a silent receiver before going on without it
        timeout: Option<Duration>,
    },
}

/// The value of the `fc` parameter, such as `min,g:/2,t:5000000000ns`.
impl std::fmt::Display for ChannelFlowControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, group_tag, group_min_size, timeout) = match *self {
            Self::Max => (AERON_MAX_FLOW_CONTROL_STRATEGY_NAME.as_slice(), None, None, None),
            Self::Min { group_min_size, timeout } => {
                (AERON_MIN_FLOW_CONTROL_STRATEGY_NAME.as_slice(), None, group_min_size, timeout)
            }
            Self::Tagged { group_tag, group_min_size, timeout } => {
                (AERON_TAGGED_FLOW_CONTROL_STRATEGY_NAME.as_slice(), group_tag, group_min_size, timeout)
            }
        };
        f.write_str(&native_name(name).to_string_lossy())?;
        if group_tag.is_some() || group_min_size.is_some() {
            f.write_str(",g:")?;
        }
        if let Some(tag) = group_tag {
            write!(f, "{tag}")?;
        }
        if let Some(size) = group_min_size {
            write!(f, "/{size}")?;
        }
        if let Some(timeout) = timeout {
            write!(f, ",t:{}ns", duration_to_nanos(timeout))?;
        }
        Ok(())
    }
}

/// How a receiver sizes the window it offers, for [`AeronUriStringBuilder::cc`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelCongestionControl {
    /// A window of fixed size
    Static,
    /// CUBIC, which shrinks the window after loss
    Cubic,
}

impl ChannelCongestionControl {
    /// The value of the `cc` parameter.
    pub const fn as_c_str(&self) -> &'static std::ffi::CStr {
        match self {
            Self::Static => native_name(AERON_STATICWINDOWCONGESTIONCONTROL_CC_PARAM_VALUE),
            Self::Cubic => native_name(AERON_CUBICCONGESTIONCONTROL_CC_PARAM_VALUE),
        }
    }
}

/// Where the media driver writes a timestamp in each message, for
/// [`AeronUriStringBuilder::media_rcv_timestamp_offset`] and the two channel offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TimestampOffset {
    /// In the reserved value of the frame header. Read it with [`AeronHeader::reserved_value`].
    Reserved,
    /// In the payload, this many bytes from its start. The timestamp takes 8 bytes.
    Bytes(i32),
}

/// The value of the URI parameter.
impl std::fmt::Display for TimestampOffset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Reserved => f.write_str(&native_name(AERON_URI_TIMESTAMP_OFFSET_RESERVED).to_string_lossy()),
            Self::Bytes(offset) => write!(f, "{offset}"),
        }
    }
}

/// The state of a publication's or subscription's channel in the media driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ChannelStatus {
    /// The driver is still opening the channel
    Initialising,
    /// The channel is open
    Active,
    /// The driver is closing the channel
    Closing,
    /// The channel has no status. That is normal for IPC and for spies: use `is_connected()` on the
    /// publication or subscription there. For UDP, the driver could not open the channel, or this
    /// handle is closed
    NoStatus,
    /// A status that this version does not name
    Unknown(i64),
}

impl ChannelStatus {
    /// The status for Aeron's number.
    #[inline]
    pub const fn from_code(code: i64) -> Self {
        match code {
            AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_INITIALIZING => Self::Initialising,
            AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_ACTIVE => Self::Active,
            AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_CLOSING => Self::Closing,
            AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_ERRORED => Self::NoStatus,
            code => Self::Unknown(code),
        }
    }

    /// Aeron's number for this status.
    #[inline]
    pub const fn code(self) -> i64 {
        match self {
            Self::Initialising => AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_INITIALIZING,
            Self::Active => AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_ACTIVE,
            Self::Closing => AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_CLOSING,
            Self::NoStatus => AERON_COUNTER_CHANNEL_ENDPOINT_STATUS_ERRORED,
            Self::Unknown(code) => code,
        }
    }
}

impl From<i64> for ChannelStatus {
    #[inline]
    fn from(code: i64) -> Self {
        Self::from_code(code)
    }
}

impl From<ChannelStatus> for i64 {
    #[inline]
    fn from(status: ChannelStatus) -> Self {
        status.code()
    }
}

/// A system counter id that this version of Aeron does not name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UnknownSystemCounterId(pub i32);

impl std::fmt::Display for UnknownSystemCounterId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unknown system counter id {}", self.0)
    }
}

impl std::error::Error for UnknownSystemCounterId {}

/// The session of a channel, for [`AeronUriStringBuilder::session_id`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionId {
    /// This session id
    Id(i32),
    /// The session id of the publication that has this tag
    Tag(i64),
}

/// The value of the `session-id` parameter, such as `42` or `tag:42`.
impl std::fmt::Display for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Id(id) => write!(f, "{id}"),
            Self::Tag(tag) => write!(f, "{TAG_PREFIX}{tag}"),
        }
    }
}

impl std::str::FromStr for AeronUriStringBuilder {
    type Err = AeronCError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let builder = AeronUriStringBuilder::default();
        let s = std::ffi::CString::new(s)
            .map_err(|_| AeronCError::with_message(-1, "string contains a NUL byte"))?;
        builder.init_on_string(&s)?;
        Ok(builder)
    }
}

// C's init functions for this type fill a struct of the caller's, so the generator sees no constructor
// and would not close it
impl Default for AeronUriStringBuilder {
    /// An empty builder, ready for `put`
    ///
    /// # Panics
    /// If the allocator cannot provide the builder's parameter map
    fn default() -> Self {
        let r_constructor = ManagedCResource::<aeron_uri_string_builder_t>::new(
            move |ctx_field| {
                // SAFETY: a zeroed builder is plain data that `init_new` overwrites
                let inst: aeron_uri_string_builder_t = unsafe { std::mem::zeroed() };
                let inner_ptr: *mut aeron_uri_string_builder_t = Box::into_raw(Box::new(inst));
                // SAFETY: `ctx_field` is the slot `ManagedCResource` passes in, and `inner_ptr`
                // is the live heap builder just allocated
                unsafe {
                    *ctx_field = inner_ptr;
                    aeron_uri_string_builder_init_new(inner_ptr);
                    // `init_new` returns 0 even when it could not allocate the map
                    if (*inner_ptr).params.keys.is_null() || (*inner_ptr).params.values.is_null() {
                        -1
                    } else {
                        0
                    }
                }
            },
            Some(Box::new(move |ctx_field| unsafe {
                aeron_uri_string_builder_close(*ctx_field)
            })),
            true,
        )
        .expect("allocate the URI builder's parameter map");
        Self {
            inner: CResource::new(ResourceRef::new(r_constructor)),
        }
    }
}

impl AeronCError {
    #[inline]
    fn check_status(status: i32) -> Result<i32, Self> {
        if status < 0 { Err(Self::from_status(status)) } else { Ok(status) }
    }

    /// `status`, with the native error that this thread's failed call left behind
    #[inline]
    pub(crate) fn from_status(status: i32) -> Self {
        let (code, detail) = ErrorDetail::of_status(status);
        Self { code, detail: StoredDetail::new(DetailStorage::Captured(detail)) }
    }

    /// As [`Self::from_status`], but it leaves the message with the thread, so it does not allocate.
    /// [`Self::with_last_err_message`] reads the message and [`Self::capture_errmsg`] copies it.
    #[cfg(any(feature = "archive", feature = "media-driver"))]
    #[cold]
    pub(crate) fn cause_of(status: i32) -> Self {
        // Also logs the backtrace, with that feature
        let mut error = Self::from_code(status);
        if status == -1 {
            // SAFETY: this reads the calling thread's error code.
            let origin = ErrorOrigin::Native(unsafe { aeron_errcode() });
            error.detail = StoredDetail::new(DetailStorage::Inline(ErrorDetail { origin, msg: None }));
        }
        error
    }

    #[inline]
    fn capture_native(status: i32) -> Self {
        Self { code: status, detail: StoredDetail::new(DetailStorage::Captured(ErrorDetail::of_thread())) }
    }

    /// Copy the message into an owned string. This allocates for nonempty text. An error without a
    /// message gives this thread's current one, so call it straight after the failure.
    pub fn get_last_err_message_owned(&self) -> String {
        self.message().map(str::to_owned).unwrap_or_else(Aeron::errmsg_owned)
    }

    /// Read the message without a heap allocation. Native text is copied to the
    /// stack before the callback, so the callback can make other Aeron calls. An error without a
    /// message gives this thread's current one, so call it straight after the failure.
    pub fn with_last_err_message<R>(&self, callback: impl FnOnce(&str) -> R) -> R {
        match self.message() {
            Some(message) => callback(message),
            None => Aeron::with_errmsg(callback),
        }
    }

    /// For raw status codes, attach this thread's current text. Client failures
    /// already own their diagnostics and keep them even after a thread handoff.
    #[cold]
    pub fn capture_errmsg(mut self) -> Self {
        if self.message().is_none() {
            let origin = self.detail().origin;
            let msg = Some(Aeron::errmsg_owned().into());
            self.detail = StoredDetail::new(DetailStorage::Inline(ErrorDetail { origin, msg }));
        }
        self
    }
}

impl ErrorDetail {
    /// Hands `status` back, so that a call which succeeds need not keep it across this one
    #[cold]
    #[inline(never)]
    fn of_status(status: i32) -> (i32, Box<Self>) {
        // Only -1 means that C set this thread's error
        let detail = if status == -1 { Self::of_thread() } else { AeronCError::from_code(status).detail().clone().into() };
        (status, detail)
    }

    #[cold]
    #[inline(never)]
    fn of_thread() -> Box<Self> {
        Aeron::with_native_error(|code, message| {
            Self { origin: ErrorOrigin::Native(code), msg: Some(message.to_owned().into()) }.into()
        })
    }
}

// Formatting shows only the text the error owns. The thread's current text can belong to a later
// failure, or to another thread's.
impl std::fmt::Debug for AeronCError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AeronCError")
            .field("code", &self.code)
            .field("native_code", &self.native_code())
            .field("kind", &self.kind())
            .field("message", &self.message())
            .finish()
    }
}

impl std::fmt::Display for AeronCError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Aeron error {}: {:?}", self.native_code().unwrap_or(self.code), self.kind())?;
        match self.message() {
            Some(message) => write!(f, ": {message}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for AeronCError {}

impl std::error::Error for AeronOfferError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Error(error) => Some(&**error),
            _ => None,
        }
    }
}

impl Aeron {
    /// Read this thread's native error message without a heap allocation. On Windows, a message that
    /// names a path with letters that are not ASCII allocates.
    /// The stack copy stays valid if the callback changes the native error buffer.
    #[cold]
    #[inline(never)]
    pub fn with_errmsg<R>(callback: impl FnOnce(&str) -> R) -> R {
        Self::with_native_error(|_, message| callback(message))
    }

    /// Return the current aeron error message for calling thread.
    ///
    /// Copies native text into a String. Nonempty text allocates.
    // The message can name a path, which Windows does not write as UTF-8
    #[doc(alias = "aeron_errmsg")]
    #[inline]
    pub fn errmsg_owned() -> String {
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_errmsg()");
        // SAFETY: C returns this thread's live error buffer, and no native call comes before the copy.
        unsafe { native_text::decoded_text(aeron_errmsg(), None) }.into_owned()
    }

    #[cold]
    #[inline(never)]
    fn with_native_error<R>(callback: impl FnOnce(i32, &str) -> R) -> R {
        let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); AERON_ERROR_MAX_TOTAL_LENGTH];
        // SAFETY: aeron_errmsg returns this thread's live error buffer. No native
        // call or user callback occurs between reading and copying its bytes.
        let (code, length) = unsafe {
            let code = aeron_errcode();
            let pointer = aeron_errmsg();
            let length = if pointer.is_null() {
                0
            } else {
                let bytes = std::ffi::CStr::from_ptr(pointer).to_bytes();
                let length = bytes.len().min(buffer.len());
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.as_mut_ptr().cast::<u8>(), length);
                length
            };
            (code, length)
        };
        // SAFETY: the first length bytes were initialized above. The callback
        // only borrows this local copy, not native memory.
        let text = unsafe { native_text::decoded_text(buffer.as_ptr().cast(), Some(length)) };
        callback(code, &text)
    }
}

#[cfg(feature = "internals")]
impl Aeron {
    /// Returns a new temporary directory as a Rust `String`, which Rust frees; the caller removes
    /// the directory. It is empty when the directory could not be created or its path is not UTF-8.
    ///
    /// # Parameters
    ///
    /// - `dir_template` to be used to create the temporary directory.
    ///
    /// # Return
    /// the new temporary path.
    /// Copies native text into a String. Nonempty text allocates.
    #[inline]
    pub fn temp_dir(dir_template: &std::ffi::CStr) -> String {
        // SAFETY: C allocates the text for its caller, and `aeron_free` takes null too.
        unsafe {
            let path = aeron_temp_dir(dir_template.as_ptr());
            #[cfg(feature = "log-c-bindings")]
            log::info!("aeron_temp_dir({dir_template:?}) -> {path:?}");
            let text = native_text_from_ptr(path).to_owned();
            aeron_free(path.cast_mut().cast());
            text
        }
    }

    /// Copies native text into a String. Nonempty text allocates.
    #[inline]
    pub fn realpath(path: &std::ffi::CStr, resolved_path: &mut [u8]) -> Result<String, AeronCError> {
        if resolved_path.len() < 4096 {
            return Err(AeronCError::with_message(
                -1,
                "resolved_path must hold at least AERON_MAX_PATH (4096) bytes, as C writes up to PATH_MAX",
            ));
        }
        // SAFETY: the buffer holds every path that C writes, and stays borrowed until the text is copied.
        let text = unsafe {
            let text = aeron_realpath(path.as_ptr(), resolved_path.as_mut_ptr().cast(), resolved_path.len());
            if text.is_null() {
                // C sets no error of its own. On Windows, windows_paths.rs does. Elsewhere, read `errno`
                // before anything else can change it
                #[cfg(windows)]
                return Err(AeronCError::from_status(-1));
                #[cfg(not(windows))]
                return Err(AeronCError::with_message(-1, std::io::Error::last_os_error().to_string()));
            }
            std::ffi::CStr::from_ptr(text)
        };
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_realpath({path:?}) -> {text:?}");
        text.to_str()
            .map(str::to_owned)
            .map_err(|_| AeronCError::with_message(-1, "the path is not valid UTF-8"))
    }
}

impl AeronCounter {
    #[inline]
    pub fn addr_atomic(&self) -> &std::sync::atomic::AtomicI64 {
        // SAFETY: the counter keeps its aligned 8-byte value mapped.
        unsafe { std::sync::atomic::AtomicI64::from_ptr(self.addr()) }
    }
}

#[cold]
fn nul_in_text() -> AeronCError {
    AeronCError::with_message(-1, "the text has a NUL byte inside it")
}

impl<S: ResourceStorage<aeron_uri_string_builder_t>> AeronUriStringBuilder<S> {
    /// The bytes [`Self::sprint`] needs for the whole URI, including the trailing NUL
    fn sprint_len(&self) -> Result<usize, AeronCError> {
        let builder = self.get_inner();
        // SAFETY: the handle keeps the builder alive. An open builder owns `capacity` key and
        // value slots, an empty slot has a null value, and every key and value is NUL-terminated
        unsafe {
            let params = &(*builder).params;
            // `init_new` leaves the slots null when it cannot allocate them
            if (*builder).closed || params.keys.is_null() || params.values.is_null() {
                return Err(AeronCError::with_message(-1, "URI builder is closed or was never initialised"));
            }
            let mut needed = 1;
            for slot in 0..params.capacity {
                if (*params.values.add(slot)).is_null() {
                    continue;
                }
                let key = &*params.keys.add(slot);
                let value = aeron_uri_string_builder_get(builder, key.str_);
                let value_len = if value.is_null() { 0 } else { std::ffi::CStr::from_ptr(value).count_bytes() };
                // Same layout as aeron_uri_string_builder_sprint: `prefix:`, `aeron:media`, `?key=value`
                needed += match std::slice::from_raw_parts(key.str_.cast::<u8>(), key.str_length) {
                    b"__prefix" => value_len + 1,
                    b"__media" => value_len + 6,
                    _ => key.str_length + value_len + 2,
                };
            }
            Ok(needed)
        }
    }

    /// Print the URI into `buffer` with a trailing NUL
    ///
    /// Returns an error, and writes nothing, if `buffer` cannot hold the whole URI. Aeron C
    /// checks no bounds after the first truncated entry and writes past the end of the buffer.
    /// [`Self::build`] and [`Self::build_into`] size the buffer for you
    #[inline]
    pub fn sprint(&self, buffer: &mut [u8]) -> Result<i32, AeronCError> {
        if self.sprint_len()? > buffer.len() {
            return Err(AeronCError::with_message(-1, "buffer is too small for the URI"));
        }
        // SAFETY: the check above keeps every write C makes inside `buffer`
        AeronCError::check_status(unsafe {
            aeron_uri_string_builder_sprint(self.get_inner(), buffer.as_mut_ptr().cast(), buffer.len())
        })
    }

    /// The URI as a C string sized to fit it, ready to pass to `add_publication`,
    /// `add_subscription` and the other registration calls. Use [`Self::build_into`] to reuse
    /// a buffer across calls
    ///
    /// # Errors
    /// The builder is closed, has no media, or the URI holds an interior NUL
    pub fn build(&self) -> Result<std::ffi::CString, AeronCError> {
        let mut bytes = vec![0; self.sprint_len()?];
        self.sprint(&mut bytes)?;
        // C wrote the URI and a NUL. Keep what precedes the first NUL, so the `CString` reuses the buffer
        let length = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        bytes.truncate(length);
        std::ffi::CString::new(bytes).map_err(|_| AeronCError::with_message(-1, "the URI holds a NUL byte"))
    }

    /// Replace `dst` with the URI. `dst` grows when the URI does not fit its capacity, and
    /// keeps its allocation otherwise, so one `String` serves any number of builds
    ///
    /// # Errors
    /// The builder is closed or has no media, or the URI is not UTF-8. `dst` is then empty
    #[inline]
    pub fn build_into(&self, dst: &mut String) -> Result<(), AeronCError> {
        let mut bytes = std::mem::take(dst).into_bytes();
        bytes.clear();
        bytes.resize(self.sprint_len()?, 0);
        self.sprint(&mut bytes)?;
        let length = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        bytes.truncate(length);
        *dst = String::from_utf8(bytes).map_err(|_| AeronCError::with_message(-1, "the URI is not valid UTF-8"))?;
        Ok(())
    }
}

impl AeronUriStringBuilder {
    /// Fresh builder for an `aeron:ipc` channel.
    pub fn ipc() -> Result<Self, AeronCError> {
        let builder = AeronUriStringBuilder::default();
        builder.media(Media::Ipc)?;
        Ok(builder)
    }

    /// Fresh builder for an `aeron:udp` channel with the given `endpoint` (`host:port`).
    pub fn udp(endpoint: &str) -> Result<Self, AeronCError> {
        let builder = AeronUriStringBuilder::default();
        builder.media(Media::Udp)?.endpoint(endpoint)?;
        Ok(builder)
    }

    /// Fresh builder for an `aeron:udp` multi-destination channel with the given
    /// `control` endpoint and [`ControlMode`] (`Dynamic` for MDC publications,
    /// `Manual` for MDS subscriptions/publications, `Response` for response channels).
    pub fn udp_control(control: &str, mode: ControlMode) -> Result<Self, AeronCError> {
        let builder = AeronUriStringBuilder::default();
        builder.media(Media::Udp)?.control(control)?.control_mode(mode)?;
        Ok(builder)
    }

    /// Close previous builder state and run a re-init function.
    ///
    /// Closes the previous C builder state directly (reserving the cleanup
    /// closure for the final Drop), runs `f`, and re-arms the cleanup gate on
    /// success so ManagedCResource::Drop calls `aeron_uri_string_builder_close`
    /// on the new state.
    #[inline]
    fn reinit_run<F>(&self, log_msg: &str, f: F) -> Result<i32, AeronCError>
    where
        F: FnOnce(*mut aeron_uri_string_builder_t) -> i32,
    {
        let owner = self.inner.owner();
        if !owner.close_already_called.load(std::sync::atomic::Ordering::SeqCst) {
            unsafe { aeron_uri_string_builder_close(owner.get()) };
            owner.close_already_called.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        #[cfg(feature = "log-c-bindings")]
        log::info!("{}", log_msg);
        let result = AeronCError::check_status(f(self.get_inner()))?;
        owner.close_already_called.store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(result)
    }

    #[inline]
    #[doc = "Initialize a new AeronUriStringBuilder. If already initialized, it will close the previous builder to prevent memory leaks."]
    pub fn init_new(&self) -> Result<i32, AeronCError> {
        self.reinit_run("aeron_uri_string_builder_init_new(self.get_inner())", |ptr| unsafe {
            aeron_uri_string_builder_init_new(ptr)
        })
    }

    #[inline]
    #[doc = "Initialize AeronUriStringBuilder with an existing URI string. If already initialized, it will close the previous builder."]
    pub fn init_on_string(&self, uri: &std::ffi::CStr) -> Result<i32, AeronCError> {
        self.reinit_run(
            "aeron_uri_string_builder_init_on_string(self.get_inner(), uri)",
            |ptr| unsafe { aeron_uri_string_builder_init_on_string(ptr, uri.as_ptr()) },
        )
    }

    pub fn put_str(&self, key: &std::ffi::CStr, value: &str) -> Result<&Self, AeronCError> {
        let value = std::ffi::CString::new(value).map_err(|_| nul_in_text())?;
        self.put(key, &value)?;
        Ok(self)
    }

    /// Remove a key from the URI builder by setting it to null.
    ///
    /// # Example
    /// ```
    /// use ergo_aeron::AeronUriStringBuilder;
    /// # fn main() -> Result<(), ergo_aeron::AeronCError> {
    /// let builder: AeronUriStringBuilder = "aeron:udp?endpoint=localhost:20121|tags=1,2".parse()?;
    /// builder.remove(c"tags")?;
    /// assert_eq!(builder.param_owned(c"tags"), None);
    /// # Ok(()) }
    /// ```
    #[inline]
    pub fn remove(&self, key: &std::ffi::CStr) -> Result<i32, AeronCError> {
        AeronCError::check_status(unsafe {
            aeron_uri_string_builder_put(self.get_inner(), key.as_ptr(), std::ptr::null())
        })
    }

    /// Remove a key from the URI builder by string slice.
    ///
    /// # Example
    /// ```
    /// use ergo_aeron::AeronUriStringBuilder;
    /// # fn main() -> Result<(), ergo_aeron::AeronCError> {
    /// let builder: AeronUriStringBuilder = "aeron:udp?endpoint=localhost:20121|tags=1,2".parse()?;
    /// builder.remove_str("tags")?;
    /// assert_eq!(builder.param_owned(c"tags"), None);
    /// # Ok(()) }
    /// ```
    #[inline]
    pub fn remove_str(&self, key: &str) -> Result<i32, AeronCError> {
        let key = std::ffi::CString::new(key).map_err(|_| nul_in_text())?;
        self.remove(&key)
    }
}

impl AeronCountersReader {
    /// A counter key has 112 bytes, as in Java's `CountersReader.MAX_KEY_LENGTH`.
    pub const MAX_KEY_LENGTH: usize = unsafe { std::mem::zeroed::<aeron_counter_metadata_descriptor_t>() }
        .key
        .len();
}

impl<S: ResourceStorage<aeron_counters_reader_t>> AeronCountersReader<S> {
    /// Atomic access to a counter value. The reader keeps its backing mapping alive.
    #[inline]
    pub fn addr_atomic(&self, counter_id: i32) -> &std::sync::atomic::AtomicI64 {
        assert!(
            counter_id >= 0 && counter_id <= self.max_counter_id(),
            "invalid counter id"
        );
        // SAFETY: Aeron aligns counter values to cache lines. The bounds check
        // keeps the pointer in the mapped values buffer.
        unsafe { std::sync::atomic::AtomicI64::from_ptr(self.addr(counter_id)) }
    }

    /// Find the first counter of `type_id` whose key matches `predicate`.
    ///
    /// The type ids are the bindgen'd `AERON_COUNTER_*_TYPE_ID` constants; the key layout
    /// is type-specific (see `aeron_counters.h`). Mirrors Java's `CountersReader` lookups.
    pub fn find_by_type_id<F: FnMut(&[u8]) -> bool>(&self, type_id: i32, predicate: F) -> Option<i32> {
        struct Search<F> {
            type_id: i32,
            predicate: F,
            found: Option<i32>,
        }
        unsafe extern "C" fn visit<F: FnMut(&[u8]) -> bool>(
            _value: i64,
            id: i32,
            type_id: i32,
            key: *const u8,
            key_length: usize,
            _label: *const std::os::raw::c_char,
            _label_length: usize,
            clientd: *mut std::os::raw::c_void,
        ) {
            // SAFETY: the synchronous native scan borrows the search and each key.
            let search = unsafe { &mut *clientd.cast::<Search<F>>() };
            if search.found.is_none() && search.type_id == type_id {
                catch_panic((), || {
                    let key = if key.is_null() {
                        &[]
                    } else {
                        unsafe { std::slice::from_raw_parts(key, key_length) }
                    };
                    if (search.predicate)(key) {
                        search.found = Some(id);
                    }
                });
            }
        }
        let mut search = Search {
            type_id,
            predicate,
            found: None,
        };
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_counters_reader_foreach_counter()");
        // SAFETY: C retains neither the callback state nor its key slices.
        unsafe {
            aeron_counters_reader_foreach_counter(self.get_inner(), Some(visit::<F>), (&raw mut search).cast());
        }
        resume_caught_panic();
        search.found
    }

    /// Find a counter that Aeron keeps for one stream, such as a publisher's limit or a
    /// subscriber's position. `registration_id` is that of the publication or subscription, which
    /// starts the counter's key.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn limit(aeron: &Aeron, publication: &AeronPublication) -> Result<Option<i32>, AeronCError> {
    /// let registration_id = publication.get_constants()?.original_registration_id();
    /// let limit_counter = aeron
    ///     .counters_reader()
    ///     .find_by_counter_type_and_stream_registration_id(AeronCounterTypeId::PublisherLimit, registration_id);
    /// # Ok(limit_counter) }
    /// ```
    ///
    /// A publication's key has the original ID, which publications that share one stream share too.
    /// Its own limit counter needs no search: `get_constants()?.publication_limit_counter_id()`.
    ///
    /// For a counter that your application added, use
    /// [`Self::find_by_type_id_and_registration_id`], which reads the counter's own registration
    /// ID.
    pub fn find_by_stream_registration_id(&self, type_id: i32, registration_id: i64) -> Option<i32> {
        self.find_by_type_id(type_id, |key| {
            key.len() >= 8 && i64::from_le_bytes(key[..8].try_into().unwrap()) == registration_id
        })
    }

    /// [`Self::find_by_type_id`] with a typed counter type
    #[inline]
    pub fn find_by_counter_type(
        &self,
        counter_type: AeronCounterTypeId,
        predicate: impl FnMut(&[u8]) -> bool,
    ) -> Option<i32> {
        self.find_by_type_id(counter_type.code(), predicate)
    }

    /// [`Self::find_by_stream_registration_id`] with a typed counter type
    #[inline]
    pub fn find_by_counter_type_and_stream_registration_id(
        &self,
        counter_type: AeronCounterTypeId,
        registration_id: i64,
    ) -> Option<i32> {
        self.find_by_stream_registration_id(counter_type.code(), registration_id)
    }

    /// [`Self::counter_type_id`] as an [`AeronCounterTypeId`]. Application-defined
    /// types come back as [`AeronCounterTypeId::Unknown`]
    #[inline]
    pub fn counter_type(&self, counter_id: i32) -> Result<AeronCounterTypeId, AeronCError> {
        self.counter_type_id(counter_id).map(AeronCounterTypeId::from_code)
    }

    /// [`Self::counter_state`] as an [`AeronCounterState`]
    #[inline]
    pub fn counter_record_state(&self, counter_id: i32) -> Result<AeronCounterState, AeronCError> {
        self.counter_state(counter_id).map(AeronCounterState::from_code)
    }

    /// [`Self::foreach_counter_fn`] with the type id converted to an [`AeronCounterTypeId`].
    /// The callback receives `(value, counter_id, counter_type, key, label)`
    #[inline]
    pub fn foreach_typed_counter_fn(&self, mut func: impl FnMut(i64, i32, AeronCounterTypeId, &[u8], &str)) {
        self.foreach_counter_fn(|value, id, type_id, key, label| {
            func(value, id, AeronCounterTypeId::from_code(type_id), key, label)
        });
    }

    #[inline]
    #[doc = "Get the label for a counter."]
    #[doc = ""]
    #[doc = " \n**param** counters_reader that contains the counter"]
    #[doc = " \n**param** counter_id to find"]
    #[doc = " \n**param** buffer to store the counter in."]
    #[doc = " \n**param** buffer_length length of the output buffer"]
    #[doc = " \n**return** -1 on failure, number of characters copied to buffer on success."]
    ///
    /// Returns a `String`, so it allocates. A `max_length` above 380 (`AERON_COUNTER_MAX_LABEL_LENGTH`,
    /// the longest label) is treated as 380. A partial or invalid UTF-8 character ends the text.
    pub fn get_counter_label_owned(&self, counter_id: i32, max_length: usize) -> Result<String, AeronCError> {
        self.with_counter_label(counter_id, max_length, str::to_owned)
    }

    /// Replace `dst` with a counter's whole label. `dst` grows when the label does not fit its
    /// capacity, and keeps its allocation otherwise, so one `String` serves any number of reads.
    /// Invalid UTF-8 ends the text.
    #[inline]
    pub fn get_counter_label_into(&self, counter_id: i32, dst: &mut String) -> Result<(), AeronCError> {
        dst.clear();
        self.with_counter_label(counter_id, AERON_COUNTER_MAX_LABEL_LENGTH, |label| dst.push_str(label))
    }

    /// Read up to `max_length` label bytes without allocating. The text is valid
    /// only inside the closure. A partial or invalid UTF-8 character ends the text.
    /// A `max_length` above 380 (`AERON_COUNTER_MAX_LABEL_LENGTH`, the longest label) is treated as 380.
    pub fn with_counter_label<R>(
        &self,
        counter_id: i32,
        max_length: usize,
        f: impl FnOnce(&str) -> R,
    ) -> Result<R, AeronCError> {
        let mut buffer = [0; AERON_COUNTER_MAX_LABEL_LENGTH];
        let capacity = max_length.min(buffer.len());
        // SAFETY: the reader is live and the native copy writes at most capacity bytes.
        let written = unsafe {
            aeron_counters_reader_counter_label(self.get_inner(), counter_id, buffer.as_mut_ptr().cast(), capacity)
        };
        if written < 0 {
            return Err(counter_id_out_of_range(counter_id));
        }
        Ok(f(counter_label_utf8_prefix(&buffer[..written as usize])))
    }

    /// Borrow up to `max_length` label bytes without allocating. A partial or invalid UTF-8
    /// character ends the text. A `max_length` above 380 (`AERON_COUNTER_MAX_LABEL_LENGTH`,
    /// the longest label) is treated as 380.
    ///
    /// # Safety
    /// Keep the counter allocated and its label unchanged for the entire borrow.
    /// The driver can reuse a freed slot or update the label through another handle.
    pub unsafe fn get_counter_label(&self, counter_id: i32, max_length: usize) -> Result<&str, AeronCError> {
        let key = self.counter_key_ptr(counter_id)?;
        let label_offset = std::mem::offset_of!(aeron_counter_metadata_descriptor_t, label_length)
            - std::mem::offset_of!(aeron_counter_metadata_descriptor_t, key);
        // SAFETY: both fields follow the key in this mapped counter record. The caller
        // keeps the record and label unchanged, and Aeron aligns its 32-bit length.
        let bytes = unsafe {
            let length = key.add(label_offset).cast::<i32>();
            let len = std::sync::atomic::AtomicI32::from_ptr(length).load(std::sync::atomic::Ordering::Acquire);
            let len = usize::try_from(len).unwrap_or_default().min(max_length).min(AERON_COUNTER_MAX_LABEL_LENGTH);
            std::slice::from_raw_parts(length.add(1).cast::<u8>(), len)
        };
        Ok(counter_label_utf8_prefix(bytes))
    }

    /// Get all [`AeronCountersReader::MAX_KEY_LENGTH`] bytes of a counter's key, zero padded.
    ///
    /// This also succeeds for a freed counter. To check a counter is live, also check
    /// [`Self::counter_state`] and [`Self::counter_type_id`].
    #[inline]
    pub fn get_counter_key(&self, counter_id: i32) -> Result<Vec<u8>, AeronCError> {
        let mut dst = Vec::with_capacity(AeronCountersReader::MAX_KEY_LENGTH);
        self.get_counter_key_into(counter_id, &mut dst)?;
        Ok(dst)
    }

    /// Replace `dst` with the counter's key. See [`Self::get_counter_key`].
    #[inline]
    pub fn get_counter_key_into(&self, counter_id: i32, dst: &mut Vec<u8>) -> Result<(), AeronCError> {
        dst.clear();
        self.with_counter_key(counter_id, |key| dst.extend_from_slice(key))
    }

    /// Read a stack copy of the whole key, including zero padding, without allocating.
    pub fn with_counter_key<R>(&self, counter_id: i32, f: impl FnOnce(&[u8]) -> R) -> Result<R, AeronCError> {
        let mut key = [0; AeronCountersReader::MAX_KEY_LENGTH];
        let source = self.counter_key_ptr(counter_id)?;
        // SAFETY: the reader keeps the key slot mapped for the copy. The closure
        // only sees the stack copy, so reuse of the slot cannot invalidate it.
        unsafe { std::ptr::copy_nonoverlapping(source, key.as_mut_ptr(), key.len()) };
        Ok(f(&key))
    }

    /// Copy the bytes up to the first zero, or all of them if there is none, into a `String`.
    /// Use this for keys set from a string. Binary keys need [`Self::get_counter_key`].
    pub fn get_counter_key_str_owned(&self, counter_id: i32) -> Result<String, AeronCError> {
        self.with_counter_key_str(counter_id, str::to_owned)
    }

    /// Read a text key without allocating. The closure sees a stack copy up to
    /// the first NUL byte. Invalid UTF-8 returns an error before calling the closure.
    pub fn with_counter_key_str<R>(&self, counter_id: i32, f: impl FnOnce(&str) -> R) -> Result<R, AeronCError> {
        self.with_counter_key(counter_id, |key| counter_key_text(key).map(f))?
    }

    /// Borrow a text key up to the first NUL byte. Invalid UTF-8 returns an error.
    ///
    /// # Safety
    /// Keep the counter allocated and its key unchanged for the entire borrow.
    pub unsafe fn get_counter_key_str(&self, counter_id: i32) -> Result<&str, AeronCError> {
        // SAFETY: the caller keeps the slot live and its bytes unchanged.
        counter_key_text(unsafe { self.counter_key_bytes(counter_id)? })
    }

    /// Borrow all [`AeronCountersReader::MAX_KEY_LENGTH`] bytes of a counter's key without a copy.
    ///
    /// # Safety
    /// Keep the counter allocated for the entire borrow because the driver can
    /// reuse a freed slot and overwrite the key. Use [`Self::get_counter_key`] for a copy.
    pub unsafe fn counter_key_bytes(&self, counter_id: i32) -> Result<&[u8], AeronCError> {
        let key = self.counter_key_ptr(counter_id)?;
        // SAFETY: the caller keeps the slot live and its bytes unchanged.
        Ok(unsafe { std::slice::from_raw_parts(key, AeronCountersReader::MAX_KEY_LENGTH) })
    }

    fn counter_key_ptr(&self, counter_id: i32) -> Result<*mut u8, AeronCError> {
        let mut key_ptr: *mut u8 = std::ptr::null_mut();
        // SAFETY: the reader is live and C checks the counter index before writing the pointer.
        let result = unsafe { bindings::aeron_counters_reader_metadata_key(self.get_inner(), counter_id, &mut key_ptr) };
        if result < 0 || key_ptr.is_null() {
            return Err(counter_id_out_of_range(counter_id));
        }
        Ok(key_ptr)
    }
}

/// C sets no error for such an ID
#[cold]
fn counter_id_out_of_range(counter_id: i32) -> AeronCError {
    AeronCError::with_message(-1, format!("counter ID {counter_id} is out of range"))
}

fn counter_label_utf8_prefix(bytes: &[u8]) -> &str {
    bytes.utf8_chunks().next().map_or("", |chunk| chunk.valid())
}

fn counter_key_text(key: &[u8]) -> Result<&str, AeronCError> {
    let text = std::ffi::CStr::from_bytes_until_nul(key).map_or(key, std::ffi::CStr::to_bytes);
    std::str::from_utf8(text).map_err(|_| AeronCError::with_message(-1, "the counter key is not UTF-8 text"))
}

impl AeronOfferError {
    // Only a real -6 sets TLS. Decoding a saved position must never consult it. Offers and claims
    // use `sent` instead, which knows what their -6 means.
    #[inline]
    fn from_native_position(position: i64) -> Result<i64, Self> {
        if position >= 0 { Ok(position) } else { Self::refused(position) }
    }

    #[cold]
    #[inline(never)]
    fn refused(position: i64) -> Result<i64, Self> {
        if position == -6 {
            return Err(AeronCError::capture_native(-6).into());
        }
        Self::from_position(position)
    }
}

impl<S: ResourceStorage<aeron_buffer_claim_t>> AeronBufferClaim<S> {
    /// The claimed bytes, to write into. Empty before a successful `try_claim_raw`
    ///
    /// # Safety
    /// Borrow non-empty data exclusively while the claim is unfinished and its publication
    /// and client are open, since finishing or unblocking lets Aeron reuse the bytes.
    /// Use [`AeronClaim`] from `try_claim` to tie the slice to the claim.
    #[inline]
    pub unsafe fn data(&mut self) -> &mut [u8] {
        let claim = self.get_inner_ref();
        if claim.data.is_null() {
            return &mut [];
        }
        unsafe { std::slice::from_raw_parts_mut(claim.data, claim.length) }
    }

    /// The frame header of the claim, or `None` if the claim holds no buffer. Valid for as long
    /// as [`Self::data`]
    ///
    /// # Safety
    /// Borrow the header exclusively while the claim, publication and client are live,
    /// since Aeron can reuse a finished frame. Use [`AeronClaim::set_reserved_value`]
    /// to write the reserved value safely.
    #[inline]
    pub unsafe fn frame_header_mut(&mut self) -> Option<&mut aeron_header_values_frame_t> {
        unsafe { self.get_inner_ref().frame_header.cast::<aeron_header_values_frame_t>().as_mut() }
    }
}

/// Zero-copy claim on a publication's term buffer with a RAII commit-or-abort
/// lifecycle.
///
/// A `AeronClaim` that is dropped without being explicitly committed or aborted
/// is **aborted** in [`Drop`], releasing the term-buffer slot immediately.
/// [`AeronClaim::commit`] / [`AeronClaim::abort`] consume `self`, encoding
/// Aeron's one-shot claim contract in the type system.
///
/// Construct via [`AeronPublication::try_claim`] or
/// [`AeronExclusivePublication::try_claim`]; the claim is returned only on
/// a successful claim, so its inner buffer is always a claimed
/// slot (never a null zero-default). [`AeronPublication::try_claim_with`] runs a closure
/// on the claim and commits or aborts it for you.
///
/// The claim borrows the publication handle used to create it until it is
/// committed, aborted, or dropped. Other aliases of that publication must not
/// close the underlying C resource while the claim is live
///
/// A claim cannot set the frame's flags. To set them, publish with
/// [`AeronPublication::offer_with_supplier`], whose closure gets the whole frame with its header.
///
/// On an [`AeronExclusivePublication`] the media driver never takes a claim back. The stream
/// stands still until you finish the claim or the publication closes.
///
/// On an [`AeronPublication`], the media driver's publication unblock timeout
/// (`AERON_PUBLICATION_UNBLOCK_TIMEOUT` or `publication_unblock_timeout_ns`, 15 s
/// by default) is not enforced. A claim held across a pause longer than that, such as a
/// stopped thread or a debugger, can be reclaimed by the driver as abandoned: it rewrites
/// the frame header as padding, racing any header write, such as
/// [`Self::set_reserved_value`] or the commit, that comes later. A pause is not needed: a
/// claim kept for more than the timeout while the same thread keeps publishing can be padded by
/// the driver, and once the log wraps a later `try_claim` can cover the same bytes, so
/// two live `&mut [u8]` from safe code alias one another, and the stale commit writes a header
/// into a newer frame. This is a documented limit, not an `unsafe` contract: the caller must
/// commit or abort promptly, well inside the timeout
pub struct AeronClaim<'a> {
    // As C filled it in. Only successful native claims become guards, so both pointers are non-null.
    native: aeron_buffer_claim_t,
    position: i64,
    _publication: std::marker::PhantomData<&'a ()>,
}

impl std::fmt::Debug for AeronClaim<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AeronClaim")
            .field("length", &self.native.length)
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

/// Why [`AeronPublication::try_claim_with`] published nothing: the publication refused the
/// claim, or your closure returned an error and the claim was aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AeronClaimError<E> {
    /// The publication could not claim the space. Retry when [`AeronOfferError::is_retryable`].
    Publication(AeronOfferError),
    /// The closure failed, so the claim was aborted and subscribers see padding.
    Encode(E),
}

impl<E: std::fmt::Display> std::fmt::Display for AeronClaimError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Publication(error) => write!(f, "claim refused: {error}"),
            Self::Encode(error) => write!(f, "claim aborted: {error}"),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for AeronClaimError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Publication(error) => Some(error),
            Self::Encode(error) => Some(error),
        }
    }
}

impl AeronClaim<'_> {
    /// The writable claimed slice (zero-copy into the publication term buffer).
    #[inline]
    pub fn data(&mut self) -> &mut [u8] {
        // SAFETY: only a successful native try_claim constructs a guard. Its
        // data pointer is non-null even for an empty payload, and finalisation
        // consumes the guard. The mutable borrow prevents overlapping slices
        unsafe { std::slice::from_raw_parts_mut(self.native.data, self.native.length) }
    }

    /// Length of the claimed slice in bytes.
    #[inline]
    pub fn len(&self) -> usize {
        self.native.length
    }

    /// Whether the claimed slice is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.native.length == 0
    }

    /// Stream position Aeron assigned to this claim.
    #[inline]
    pub const fn position(&self) -> i64 {
        self.position
    }

    /// Stamp the frame's reserved value, e.g. a send timestamp, which subscribers
    /// read with [`AeronHeader::reserved_value`]. Call before [`Self::commit`].
    #[inline]
    pub fn set_reserved_value(&mut self, value: i64) {
        // SAFETY: a successful claim provides a valid frame header until
        // commit/abort. This field uses Aeron's packed header layout
        unsafe {
            (*self.native.frame_header.cast::<aeron_header_values_frame_t>()).reserved_value = value;
        }
    }

    /// Commit the claimed bytes, publishing them to subscribers, and return the stream
    /// position. Consumes `self`. It cannot fail: Aeron's commit only stores the frame length.
    #[inline]
    pub fn commit(self) -> i64 {
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_buffer_claim_commit(buffer_claim: *mut aeron_buffer_claim_t)");
        // The one store that `aeron_buffer_claim_commit` makes. Passing C the claim's address would
        // force the claim into memory and copy it there twice.
        // SAFETY: only a successful native claim creates this guard, so the frame header is live, and
        // this guard alone finishes the frame. The header starts with its aligned `frame_length`
        unsafe { std::sync::atomic::AtomicI32::from_ptr(self.native.frame_header.cast()) }.store(
            (self.native.length + AERON_DATA_HEADER_LENGTH) as i32,
            std::sync::atomic::Ordering::Release,
        );
        let position = self.position;
        // The frame is finished. Disable Drop before logging, which can panic.
        std::mem::forget(self);
        #[cfg(feature = "log-c-bindings")]
        log::info!("  -> 0");
        position
    }

    /// Abort the claim, discarding the slot as padding for subscribers.
    /// Consumes `self`. Dropping the claim does the same.
    #[inline]
    pub fn abort(self) {
        drop(self);
    }
}

impl Drop for AeronClaim<'_> {
    #[inline]
    fn drop(&mut self) {
        // An unfinished guard releases its slot before the unblock timeout.
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_buffer_claim_abort(buffer_claim: *mut aeron_buffer_claim_t)");
        // A copy, so that the claim itself never needs an address
        let mut native = self.native;
        // SAFETY: as in `commit`. C always returns 0
        unsafe { aeron_buffer_claim_abort(&mut native) };
        #[cfg(feature = "log-c-bindings")]
        log::info!("  -> 0");
    }
}

/// Reserved-value supplier for [`AeronPublication::offer_reserved`]: `clientd` is the caller's `i64`.
unsafe extern "C" fn constant_reserved_value(
    clientd: *mut std::os::raw::c_void,
    _buffer: *mut u8,
    _frame_length: usize,
) -> i64 {
    // SAFETY: `offer_reserved` passes a live `&i64` that outlives the offer
    unsafe { *clientd.cast::<i64>() }
}

macro_rules! impl_publication_methods {
    ($ty:ident, $native:ty, $offer:ident, $offerv:ident, $try_claim:ident) => {
        impl<S: ResourceStorage<$native>> $ty<S> {
            /// The result of an offer or claim. Give `length` as a `move` closure: a borrowed length
            /// must be in memory, which costs a successful call a store.
            #[inline]
            fn sent(
                &self,
                position: i64,
                length: impl FnOnce() -> usize,
                limit: impl FnOnce(&aeron_publication_constants_t) -> usize,
            ) -> Result<i64, AeronOfferError> {
                if position >= 0 { Ok(position) } else { Self::refused(position, self, length, limit) }
            }

            // Out of line, because a loop that counts its refusals otherwise pays for the count on
            // every successful call too. `position` comes first, where C returned it. As a later
            // argument, every successful call would move it there.
            #[cold]
            #[inline(never)]
            fn refused(
                position: i64,
                publication: &Self,
                length: impl FnOnce() -> usize,
                limit: impl FnOnce(&aeron_publication_constants_t) -> usize,
            ) -> Result<i64, AeronOfferError> {
                // Back pressure and the like are ordinary on a busy stream. The rest is a call of its
                // own, so these three need no stack frame
                if position >= AERON_PUBLICATION_ADMIN_ACTION {
                    AeronOfferError::from_position(position)
                } else {
                    Self::failed(position, publication, length, limit)
                }
            }

            #[cold]
            #[inline(never)]
            fn failed(
                position: i64,
                publication: &Self,
                length: impl FnOnce() -> usize,
                limit: impl FnOnce(&aeron_publication_constants_t) -> usize,
            ) -> Result<i64, AeronOfferError> {
                // C returns this for a null argument too, which no Rust call passes, so from an
                // offer or claim it always means "too long"
                if position == AERON_PUBLICATION_ERROR {
                    let max_length = limit(publication.get_constants()?.get_inner_ref());
                    return Err(AeronOfferError::MessageTooLong(MessageTooLong::new(length(), max_length)));
                }
                AeronOfferError::from_position(position)
            }

            /// [`Self::offer`] without the conversion to a Rust result. It returns the new stream
            /// position, or Aeron's negative status code (see [`AeronOfferError::from_position`]).
            #[inline]
            pub fn offer_raw(&self, buffer: &[u8]) -> i64 {
                // SAFETY: the publication is live, and C reads `buffer` only during this call
                unsafe {
                    $offer(
                        self.get_inner(),
                        buffer.as_ptr() as *mut _,
                        buffer.len(),
                        None,
                        std::ptr::null_mut(),
                    )
                }
            }

            /// Raw, branch-free variant of [`Self::try_claim`]: position or negative sentinel.
            #[inline]
            pub fn try_claim_raw(
                &self,
                length: usize,
                buffer_claim: &AeronBufferClaim<impl ResourceStorage<aeron_buffer_claim_t>>,
            ) -> i64 {
                unsafe { $try_claim(self.get_inner(), length, buffer_claim.get_inner()) }
            }

            /// [`Self::offer`] with a reserved value from `supplier`, which Aeron calls once per
            /// fragment written, with the whole frame including its header. Use
            /// [`Self::offer_reserved`] when every fragment gets the same value.
            ///
            /// The closure stays on your stack, so the call allocates nothing and takes no lock.
            /// A panic in it is passed to you once the call returns, and the frame is written with
            /// a reserved value of 0.
            #[inline]
            pub fn offer_with_supplier<F: FnMut(&mut [u8]) -> i64>(
                &self,
                buffer: &[u8],
                mut supplier: F,
            ) -> Result<i64, AeronOfferError> {
                // SAFETY: the publication is live, and C reads `buffer` and calls `supplier`
                // only during this call, which borrows both
                let position = unsafe {
                    $offer(
                        self.get_inner(),
                        buffer.as_ptr() as *mut _,
                        buffer.len(),
                        Some(aeron_reserved_value_supplier_t_callback_for_once_closure_catch::<F>),
                        (&mut supplier as *mut F).cast(),
                    )
                };
                resume_caught_panic();
                self.sent(position, move || buffer.len(), |constants| constants.max_message_length)
            }

            /// [`Self::offer`] with `reserved_value` in every fragment's reserved value field.
            /// Needs no closure, handler or allocation.
            #[inline]
            pub fn offer_reserved(&self, buffer: &[u8], reserved_value: i64) -> Result<i64, AeronOfferError> {
                // SAFETY: the publication is live, and C reads `buffer` and `reserved_value`
                // only during this call, which borrows both
                let position = unsafe {
                    $offer(
                        self.get_inner(),
                        buffer.as_ptr() as *mut _,
                        buffer.len(),
                        Some(constant_reserved_value),
                        (&reserved_value as *const i64).cast_mut().cast(),
                    )
                };
                self.sent(position, move || buffer.len(), |constants| constants.max_message_length)
            }

            /// Claim `length` bytes of the log, write them in place, then publish them with one
            /// call that runs `fill` on the claimed bytes. The claim commits when `fill` returns
            /// `Ok` and aborts, leaving padding for subscribers, when it returns `Err` or
            /// unwinds. Returns the stream position.
            ///
            /// `Err(AeronClaimError::Publication(_))` is the publication refusing the claim, so
            /// retry it when [`AeronOfferError::is_retryable`]. `Err(AeronClaimError::Encode(_))`
            /// is your own error from `fill`.
            ///
            /// ```no_run
            /// # use ergo_aeron::*;
            /// # fn send(publication: &AeronPublication, payload: &[u8]) -> Result<i64, AeronClaimError<&'static str>> {
            /// publication.try_claim_with(payload.len(), |buffer| {
            ///     buffer.copy_from_slice(payload);
            ///     Ok::<(), &'static str>(())
            /// })
            /// # }
            /// ```
            ///
            /// Keep `fill` short: [`AeronClaim`] explains what the media driver's publication
            /// unblock timeout does to a claim held too long.
            #[inline]
            pub fn try_claim_with<E>(
                &self,
                length: usize,
                fill: impl FnOnce(&mut [u8]) -> Result<(), E>,
            ) -> Result<i64, AeronClaimError<E>> {
                let mut claim = self.claim_frame(length).map_err(AeronClaimError::Publication)?;
                match fill(claim.data()) {
                    Ok(()) => Ok(claim.commit()),
                    // Dropping the claim aborts it, as it does when `fill` unwinds
                    Err(error) => Err(AeronClaimError::Encode(error)),
                }
            }

            /// The claim behind [`Self::try_claim`] and [`Self::try_claim_with`]
            #[inline]
            fn claim_frame(&self, length: usize) -> Result<AeronClaim<'_>, AeronOfferError> {
                let mut claim = std::mem::MaybeUninit::<aeron_buffer_claim_t>::uninit();
                // SAFETY: the publication is live and the output pointer is writable
                let position = unsafe { $try_claim(self.get_inner(), length, claim.as_mut_ptr()) };
                let position = self.sent(position, move || length, |constants| constants.max_payload_length)?;
                Ok(AeronClaim {
                    // SAFETY: on success both native publications set all three fields and point
                    // two of them into the live term buffer, also for a length of zero. A failed
                    // claim returned above, so nothing reads the output or aborts an unclaimed slot
                    native: unsafe { claim.assume_init() },
                    position,
                    _publication: std::marker::PhantomData,
                })
            }

            /// Gathering (vectored) publish: offer up to [`MAX_OFFER_PARTS`] buffers as ONE
            /// message without concatenating them first: no allocation, and the parts are
            /// copied straight into the term buffer, as `offer` copies its one buffer.
            ///
            /// This is the header+payload send: instead of building a `Vec` per message
            /// (`vec.extend(header); vec.extend(payload); offer(&vec)`), pass the parts:
            ///
            /// ```no_run
            /// # fn send(publication: &ergo_aeron::AeronPublication, payload: &[u8]) -> Result<(), ergo_aeron::AeronOfferError> {
            /// let header_bytes = payload.len().to_le_bytes();
            /// publication.offer_parts(&[&header_bytes, payload])?;
            /// # Ok(()) }
            /// ```
            ///
            /// The `aeron_iovec_t` array is built on the stack. Same typed-error semantics
            /// as [`Self::offer`]. Returns [`AeronOfferError::TooManyParts`] if more than
            /// [`MAX_OFFER_PARTS`] parts are passed. [`Self::offerv`] takes any number, from an
            /// array that you fill yourself.
            #[inline]
            pub fn offer_parts(&self, parts: &[&[u8]]) -> Result<i64, AeronOfferError> {
                self.offer_gathered(parts, None, std::ptr::null_mut())
            }

            /// [`Self::offer_parts`] with a reserved value from `supplier`, which Aeron calls once
            /// per fragment written, with the whole frame including its header. The rules are those
            /// of [`Self::offer_with_supplier`].
            ///
            /// ```no_run
            /// # fn send(publication: &ergo_aeron::AeronPublication, header: &[u8], payload: &[u8], now: i64) -> Result<(), ergo_aeron::AeronOfferError> {
            /// publication.offer_parts_with_supplier(&[header, payload], |_frame| now)?;
            /// # Ok(()) }
            /// ```
            #[inline]
            pub fn offer_parts_with_supplier<F: FnMut(&mut [u8]) -> i64>(
                &self,
                parts: &[&[u8]],
                mut supplier: F,
            ) -> Result<i64, AeronOfferError> {
                let outcome = self.offer_gathered(
                    parts,
                    Some(aeron_reserved_value_supplier_t_callback_for_once_closure_catch::<F>),
                    (&mut supplier as *mut F).cast(),
                );
                resume_caught_panic();
                outcome
            }

            /// The call behind [`Self::offer_parts`] and [`Self::offer_parts_with_supplier`].
            /// `clientd` is the state of `supplier`, live for this call.
            #[inline]
            fn offer_gathered(
                &self,
                parts: &[&[u8]],
                supplier: aeron_reserved_value_supplier_t,
                clientd: *mut std::os::raw::c_void,
            ) -> Result<i64, AeronOfferError> {
                // The slots without a part stay uninitialised
                let mut iov = [const { std::mem::MaybeUninit::<aeron_iovec_t>::uninit() }; MAX_OFFER_PARTS];
                if parts.len() > iov.len() {
                    return Err(AeronOfferError::TooManyParts);
                }
                for (slot, part) in iov.iter_mut().zip(parts) {
                    slot.write(aeron_iovec_t { iov_base: part.as_ptr().cast_mut(), iov_len: part.len() });
                }
                // SAFETY: the publication is live. C reads the first `parts.len()` slots, written
                // above, and their buffers, and calls the supplier, only during this call
                let position = unsafe {
                    $offerv(self.get_inner(), iov.as_mut_ptr().cast(), parts.len(), supplier, clientd)
                };
                // Reads the slots and not `parts`, which would otherwise have to be in memory too
                let used = &iov[..parts.len()];
                self.sent(
                    position,
                    // SAFETY: these slots were written above
                    move || used.iter().map(|slot| unsafe { slot.assume_init_ref() }.iov_len).sum(),
                    |constants| constants.max_message_length,
                )
            }

            /// High-level connection state derived from the publication handle.
            #[inline]
            pub fn status(&self) -> AeronStatus {
                if self.is_closed() {
                    AeronStatus::Closed
                } else if self.is_connected() {
                    AeronStatus::Connected
                } else {
                    AeronStatus::Disconnected
                }
            }
        }
    };
}

impl_publication_methods!(
    AeronPublication,
    aeron_publication_t,
    aeron_publication_offer,
    aeron_publication_offerv,
    aeron_publication_try_claim
);
impl_publication_methods!(
    AeronExclusivePublication,
    aeron_exclusive_publication_t,
    aeron_exclusive_publication_offer,
    aeron_exclusive_publication_offerv,
    aeron_exclusive_publication_try_claim
);

impl<S: ResourceStorage<aeron_publication_t>> AeronPublication<S> {
    /// Non-blocking publish of `buffer`, returning the new stream position.
    ///
    /// Typed-error wrapper over [`Self::offer_raw`]; see
    /// [`AeronOfferError::is_retryable`] for retry-loop guidance.
    ///
    /// Cost: an offer or claim takes its space in the log with an atomic add, so that threads can
    /// share the publication. Use [`AeronExclusivePublication`] when one thread publishes.
    #[inline]
    pub fn offer(&self, buffer: &[u8]) -> Result<i64, AeronOfferError> {
        self.sent(self.offer_raw(buffer), move || buffer.len(), |constants| constants.max_message_length)
    }

    /// Claim `length` bytes of the log to write in place, returning a guard that publishes
    /// them with [`AeronClaim::commit`] and aborts them when dropped or on
    /// [`AeronClaim::abort`]. Both take `self`, so a claim finishes once and is gone.
    ///
    /// A claim cannot span packets: `length` is at most [`Self::max_payload_length`]. Offer a
    /// longer message instead.
    ///
    /// Commit or abort the claim promptly: [`AeronClaim`] explains what the media driver's
    /// publication unblock timeout does to a claim held too long. [`Self::try_claim_with`]
    /// keeps the claim inside a closure. The `unsafe` fast route is the raw
    /// [`AeronBufferClaim`] with `try_claim_raw`, whose `data`, `commit`, `abort` and
    /// `frame_header_mut` leave every check to you.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn send(publication: &AeronPublication, payload: &[u8]) -> Result<i64, AeronOfferError> {
    /// let mut claim = publication.try_claim(payload.len())?;
    /// claim.data().copy_from_slice(payload);
    /// Ok(claim.commit())
    /// # }
    /// ```
    #[inline]
    pub fn try_claim(&self, length: usize) -> Result<AeronClaim<'_>, AeronOfferError> {
        self.claim_frame(length)
    }
}

impl AeronExclusivePublication {
    /// Close the publication without waiting for subscribers to read the rest of the stream. They can
    /// lose what they have not read, so use it when they have everything or no longer need it.
    ///
    /// `on_close_complete` runs once the publication has closed, as in [`Self::close_with_handler`].
    /// Wait for it before you close the client.
    ///
    /// # Errors
    ///
    /// Another clone of this publication is alive. Nothing is revoked then.
    pub fn revoke_with_handler<AeronNotificationHandlerImpl: AeronNotificationCallback + Send + 'static>(
        self,
        on_close_complete: Option<&SharedHandler<AeronNotificationHandlerImpl>>,
    ) -> Result<(), AeronCError> {
        // Check before setting the flag, or a refused close would still revoke on the last close
        if self.inner.as_owned().is_some_and(|owner| ResourceRef::strong_count(owner) > 1) {
            return Err(AeronCError::with_message(-1, "revoke_with_handler requires the last owning handle"));
        }
        self.revoke_on_close();
        self.close_with_handler(on_close_complete)
    }
}

impl<S: ResourceStorage<aeron_exclusive_publication_t>> AeronExclusivePublication<S> {
    /// The session ID of this publication.
    ///
    /// Cost: copies all the constants. Read it once, not for each message.
    #[inline]
    #[must_use]
    pub fn session_id(&self) -> i32 {
        // C fails only for a null argument, and a live handle is never null
        self.get_constants().expect("a live publication has constants").session_id()
    }

    /// The stream ID of this publication.
    ///
    /// Cost: copies all the constants. Read it once, not for each message.
    #[inline]
    #[must_use]
    pub fn stream_id(&self) -> i32 {
        self.get_constants().expect("a live publication has constants").stream_id()
    }

    /// Non-blocking publish of `buffer`, returning the new stream position. See
    /// [`AeronPublication::offer`].
    #[inline]
    pub fn offer(&self, buffer: &[u8]) -> Result<i64, AeronOfferError> {
        self.sent(self.offer_raw(buffer), move || buffer.len(), |constants| constants.max_message_length)
    }

    /// Claim `length` bytes of the log to write in place. See [`AeronPublication::try_claim`].
    #[inline]
    pub fn try_claim(&self, length: usize) -> Result<AeronClaim<'_>, AeronOfferError> {
        self.claim_frame(length)
    }
}

impl<S: OwnerThread<aeron_image_t>> AeronImage<S> {
    /// Asks the media driver to end this image. The publisher gets `reason` in its publication error
    /// frame handler.
    ///
    /// # Errors
    ///
    /// - The stream has ended, so [`Self::is_closed`] is true.
    /// - The client has closed, or its command buffer to the driver is full.
    pub fn reject(&self, reason: &std::ffi::CStr) -> Result<i32, AeronCError> {
        unsafe extern "C" {
            // `aeron_image_reject` reads the subscription from the image, which the conductor sets to null
            // when the stream has ended, and does not check it
            fn aeron_subscription_reject_image(
                subscription: *mut aeron_subscription_t,
                image_correlation_id: i64,
                position: i64,
                reason: *const std::os::raw::c_char,
            ) -> std::os::raw::c_int;
        }
        // A copy with one read of the subscription, so the conductor cannot clear it between the check
        // and the use. It is null if the image is closed
        let constants = self.get_constants()?;
        let subscription = constants.get_inner_ref().subscription;
        if subscription.is_null() {
            return Err(AeronCError::with_message(-1, "the image has ended"));
        }
        // SAFETY: this image keeps its subscription open, and C copies the text during the call.
        AeronCError::check_status(unsafe {
            aeron_subscription_reject_image(
                subscription,
                constants.correlation_id(),
                aeron_image_position(self.get_inner()),
                reason.as_ptr(),
            )
        })
    }
}

impl<S: OwnerThread<aeron_subscription_t>> AeronSubscription<S> {
    /// High-level connection state derived from the subscription handle. Like
    /// `is_connected`, it must not run on the conductor thread
    #[inline]
    pub fn status(&self) -> AeronStatus {
        if self.is_closed() {
            AeronStatus::Closed
        } else if self.is_connected() {
            AeronStatus::Connected
        } else {
            AeronStatus::Disconnected
        }
    }
}

impl<S: ResourceStorage<aeron_subscription_t>> AeronSubscription<S> {
    /// The channel the subscription was added with, as a new `String`. Use
    /// [`Self::with_channel`] to read it without allocating.
    #[inline]
    pub fn channel_owned(&self) -> Result<String, AeronCError> {
        self.with_channel(str::to_owned)
    }

    /// Read the channel without allocating. The borrow is valid only inside the closure.
    #[inline]
    pub fn with_channel<R>(&self, f: impl FnOnce(&str) -> R) -> Result<R, AeronCError> {
        self.get_constants().map(|constants| f(constants.channel()))
    }

    /// Borrow the channel without allocating.
    ///
    /// # Safety
    /// The `&str` is valid until the subscription closes.
    #[inline]
    pub unsafe fn channel(&self) -> Result<&str, AeronCError> {
        let constants = self.get_constants()?;
        // SAFETY: the text belongs to the native subscription, which the caller keeps open
        Ok(unsafe { native_text_from_ptr(constants.get_inner_ref().channel) })
    }

    /// The first local endpoint, such as `127.0.0.1:40123`, or `None` while the subscription
    /// has none (IPC, or a UDP channel whose socket is not open yet)
    ///
    /// Aeron cuts a long address silently, so a result that fills the buffer is read again
    /// into a larger one.
    pub fn resolved_endpoint_owned(&self) -> Result<Option<String>, AeronCError> {
        let mut capacity = AERON_CLIENT_MAX_LOCAL_ADDRESS_STR_LEN;
        loop {
            let mut buffer = vec![0; capacity];
            if self.resolved_endpoint(&mut buffer)? == 0 {
                return Ok(None);
            }
            let length = buffer.iter().position(|&byte| byte == 0).unwrap_or(capacity);
            if length + 1 < capacity {
                buffer.truncate(length);
                return String::from_utf8(buffer)
                    .map(Some)
                    .map_err(|_| AeronCError::with_message(-1, "the endpoint is not valid UTF-8"));
            }
            capacity *= 2;
        }
    }

    /// The channel URI with any wildcard port (`:0`) replaced by the bound one, or `None` while
    /// the port is still unresolved. Any other channel comes back unchanged. Grows its buffer
    /// when Aeron reports a longer URI, so nothing is cut.
    pub fn resolved_channel_owned(&self) -> Result<Option<String>, AeronCError> {
        // Aeron's resolver rejects the spy prefix; a spy binds no port of its own
        let channel = self.channel_owned()?;
        if channel.starts_with("aeron-spy:") || !channel.contains(":0") {
            return Ok(Some(channel));
        }
        let mut capacity = 256;
        loop {
            let mut buffer = vec![0; capacity];
            let length = self.try_resolve_channel_endpoint_port(&mut buffer)? as usize;
            if length >= capacity {
                // Aeron reports the length it needed or reached: the next try holds at least that
                capacity = (length + 1).max(capacity * 2);
                continue;
            }
            if buffer[0] == 0 {
                return Ok(None);
            }
            buffer.truncate(buffer.iter().position(|&byte| byte == 0).unwrap_or(length));
            return String::from_utf8(buffer)
                .map(Some)
                .map_err(|_| AeronCError::with_message(-1, "the channel is not valid UTF-8"));
        }
    }

    /// Like [`Self::resolved_endpoint_owned`], but it does not allocate. The closure gets the
    /// endpoint from a 64-byte stack buffer, and is not called while there is no endpoint.
    /// An address that fills the buffer is an error: use `resolved_endpoint_owned` for it.
    pub fn with_resolved_endpoint<R>(&self, f: impl FnOnce(&str) -> R) -> Result<Option<R>, AeronCError> {
        let mut buffer = [0; AERON_CLIENT_MAX_LOCAL_ADDRESS_STR_LEN];
        if self.resolved_endpoint(&mut buffer)? == 0 {
            return Ok(None);
        }
        let length = buffer.iter().position(|&byte| byte == 0).unwrap_or(buffer.len());
        if length + 1 >= buffer.len() {
            return Err(AeronCError::with_message(-1, "the endpoint does not fit the stack buffer"));
        }
        std::str::from_utf8(&buffer[..length])
            .map(|endpoint| Some(f(endpoint)))
            .map_err(|_| AeronCError::with_message(-1, "the endpoint is not valid UTF-8"))
    }

    /// Read the channel inside the closure. Aeron skips the closure while the port is unresolved.
    /// Spy channels and channels without `:0` borrow the original URI.
    /// Other channels use a 256-byte stack buffer. Use [`Self::resolved_channel_owned`] if the URI fills it.
    ///
    /// Cost: C may allocate while it parses the URI.
    pub fn with_resolved_channel<R>(&self, f: impl FnOnce(&str) -> R) -> Result<Option<R>, AeronCError> {
        let constants = self.get_constants()?;
        let channel = constants.channel();
        // Only a UDP endpoint ending in `:0` can change. A spy binds no port.
        if channel.starts_with("aeron-spy:") || !channel.contains(":0") {
            return Ok(Some(f(channel)));
        }
        let mut buffer = [0; 256];
        let length = self.try_resolve_channel_endpoint_port(&mut buffer)? as usize;
        if length >= buffer.len() {
            return Err(AeronCError::with_message(-1, "the channel does not fit the stack buffer"));
        }
        if buffer[0] == 0 {
            return Ok(None);
        }
        let length = buffer.iter().position(|&byte| byte == 0).unwrap_or(length);
        std::str::from_utf8(&buffer[..length])
            .map(|channel| Some(f(channel)))
            .map_err(|_| AeronCError::with_message(-1, "the channel is not valid UTF-8"))
    }
}

/// Every address that `find` reports. C returns how many there are and fills as many as fit, so a
/// short list is read again.
fn find_local_addresses(
    find: impl Fn(*mut aeron_iovec_t, usize) -> i32,
) -> Result<Vec<std::net::SocketAddr>, AeronCError> {
    const TEXT: usize = AERON_CLIENT_MAX_LOCAL_ADDRESS_STR_LEN;
    // One address is the usual case
    let mut slots = 1;
    loop {
        let mut text = vec![[0u8; TEXT]; slots];
        let mut iovecs: Vec<aeron_iovec_t> = text
            .iter_mut()
            .map(|slot| aeron_iovec_t {
                iov_base: slot.as_mut_ptr(),
                iov_len: TEXT,
            })
            .collect();
        let found = AeronCError::check_status(find(iovecs.as_mut_ptr(), slots))? as usize;
        if found <= slots {
            return text[..found].iter().map(|slot| parse_local_address(slot)).collect();
        }
        slots = found;
    }
}

/// The address in a slot that C filled, such as `127.0.0.1:40123` or `[::1]:40123`
fn parse_local_address(slot: &[u8]) -> Result<std::net::SocketAddr, AeronCError> {
    std::ffi::CStr::from_bytes_until_nul(slot)
        .ok()
        .and_then(|address| address.to_str().ok()?.parse().ok())
        .ok_or_else(|| {
            let text = String::from_utf8_lossy(slot.split(|&byte| byte == 0).next().unwrap_or(slot));
            AeronCError::with_message(-1, format!("Aeron reported a local address that does not parse: {text}"))
        })
}

impl<S: ResourceStorage<aeron_publication_t>> AeronPublication<S> {
    /// The local addresses of this publication's sockets, such as `127.0.0.1:40123`. Call it to
    /// find the port that the system chose for port 0. Empty for IPC.
    ///
    /// Cost: allocates, and scans the driver's counters.
    pub fn local_addresses(&self) -> Result<Vec<std::net::SocketAddr>, AeronCError> {
        // SAFETY: the handle keeps the publication alive, and each iovec names its own buffer
        find_local_addresses(|iovecs, count| unsafe { aeron_publication_local_sockaddrs(self.get_inner(), iovecs, count) })
    }
}

impl<S: ResourceStorage<aeron_exclusive_publication_t>> AeronExclusivePublication<S> {
    /// The local addresses of this publication's sockets. See
    /// [`AeronPublication::local_addresses`].
    pub fn local_addresses(&self) -> Result<Vec<std::net::SocketAddr>, AeronCError> {
        // SAFETY: the handle keeps the publication alive, and each iovec names its own buffer
        find_local_addresses(|iovecs, count| unsafe {
            aeron_exclusive_publication_local_sockaddrs(self.get_inner(), iovecs, count)
        })
    }
}

impl<S: ResourceStorage<aeron_subscription_t>> AeronSubscription<S> {
    /// The local addresses of this subscription's sockets, such as `127.0.0.1:40123`, one for
    /// each destination of a multi-destination subscription. Call it to find the ports that the
    /// system chose for port 0. A new socket shows up once the driver has opened it. Empty for IPC.
    ///
    /// Cost: allocates, and scans the driver's counters.
    pub fn local_addresses(&self) -> Result<Vec<std::net::SocketAddr>, AeronCError> {
        // SAFETY: the handle keeps the subscription alive, and each iovec names its own buffer
        find_local_addresses(|iovecs, count| unsafe { aeron_subscription_local_sockaddrs(self.get_inner(), iovecs, count) })
    }
}

/// Synchronous diagnostic logger. Keep logging off the conductor by reading
/// [`Aeron::last_error`] and logging from the application thread instead.
///
/// Writes to the `log` crate at `error` level, as [`AeronErrorHandlerLogger`] does, in a shorter form.
pub struct AeronErrorLogger;
impl AeronErrorHandlerCallback for AeronErrorLogger {
    #[cold]
    fn handle_aeron_error_handler(&mut self, error_code: std::ffi::c_int, msg: &str) {
        log::error!("aeron error {}: {}", error_code, msg);
    }
}

/// Status transition tracker that emits only when the observed [`AeronStatus`]
/// differs from the previously recorded state.
///
/// Use it to drive reconnect logic or UI indicators from connection changes.
///
/// # Example
/// ```
/// use ergo_aeron::{AeronStatus::{Connected, Disconnected}, AeronStatusTracker};
/// let mut tracker = AeronStatusTracker::new();
/// assert_eq!(tracker.observe(Disconnected), Some(Disconnected));
/// assert_eq!(tracker.observe(Connected), Some(Connected));
/// assert_eq!(tracker.observe(Connected), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AeronStatusTracker {
    last_status: Option<AeronStatus>,
}

impl AeronStatusTracker {
    /// Create a new tracker with no initial state.
    #[must_use]
    pub const fn new() -> Self {
        Self { last_status: None }
    }

    /// Observe a status, returning `Some(status)` if this is a transition from
    /// the previous state (or the first observation), `None` if the status is
    /// unchanged.
    pub fn observe(&mut self, status: AeronStatus) -> Option<AeronStatus> {
        if self.last_status != Some(status) {
            self.last_status = Some(status);
            Some(status)
        } else {
            None
        }
    }

    /// Reset the tracker, causing the next call to [`observe`](Self::observe)
    /// to emit even if the status matches the previously-observed value.
    pub const fn reset(&mut self) {
        self.last_status = None;
    }

    /// The most recent status observed, if any.
    #[must_use]
    pub const fn last_status(&self) -> Option<AeronStatus> {
        self.last_status
    }
}

impl Default for AeronStatusTracker {
    fn default() -> Self {
        Self::new()
    }
}

/// Validate a UDP channel URI endpoint (host:port) for use with Aeron.
///
/// This validates the shape and character set of endpoint strings passed to
/// [`AeronUriStringBuilder::endpoint`] or used directly in channel URIs like
/// `aeron:udp?endpoint=localhost:40123`. Aeron does not validate input upfront;
/// this function rejects malformed endpoints before they reach the C layer, with
/// clearer errors than the C parse failures.
///
/// # Accepted forms
/// - `hostname:port` with host alphanumeric plus `-` and `.`, port 0-65535
/// - `IPv4:port` with dotted decimal host, port 0-65535
/// - `[IPv6]:port` with bracketed IPv6 literal host, port required
///
/// # Errors
/// Returns `Err(AeronCError)` with code `-1` for any validation failure:
/// - empty string or missing port separator
/// - port not `0..=65535` or not a decimal integer
/// - host contains characters outside the safe allowlist (alphanumeric,
///   `-`, `.`, `:` for IPv4, `[]` for IPv6 bracketing)
/// - URI separator characters (`?`, `=`, `/`) appear in the endpoint
///
/// # Example
/// ```
/// use ergo_aeron::validate_endpoint_for_aeron_udp;
/// assert!(validate_endpoint_for_aeron_udp("localhost:40123").is_ok());
/// assert!(validate_endpoint_for_aeron_udp("[::1]:40123").is_ok());
/// assert!(validate_endpoint_for_aeron_udp("localhost:99999").is_err());
/// assert!(validate_endpoint_for_aeron_udp("localhost?foo:8080").is_err());
/// ```
pub fn validate_endpoint_for_aeron_udp(endpoint: &str) -> Result<(), AeronCError> {
    let invalid = || AeronCError::with_message(-1, "invalid UDP endpoint, expected host:port or [IPv6]:port");
    // The last colon separates the port, so an IPv6 host must be bracketed
    let (host, port) = endpoint.rsplit_once(':').ok_or_else(invalid)?;
    // `u16::from_str` alone would accept a leading `+`
    if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
        return Err(invalid());
    }
    let valid_host = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(ipv6) => ipv6.parse::<std::net::Ipv6Addr>().is_ok(),
        // Hostname or IPv4. Anything else, such as `?`, `=` or `/`, would break channel parsing
        None => !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.')),
    };
    if valid_host { Ok(()) } else { Err(invalid()) }
}

#[cfg(test)]
mod aeron_custom_tests {
    use super::*;

    #[test]
    fn context_duration_helpers_preserve_units_and_saturate() -> Result<(), AeronCError> {
        use std::time::Duration;
        let context = AeronContext::new()?;
        let interval = Duration::from_nanos(1_234_567);
        context.set_keepalive_interval(interval)?;
        context.set_resource_linger_duration(interval)?;
        context.set_idle_sleep_duration(interval)?;
        assert_eq!(context.get_keepalive_interval_ns(), 1_234_567);
        assert_eq!(context.get_keepalive_interval(), interval);
        assert_eq!(context.get_resource_linger_duration(), interval);
        assert_eq!(context.get_idle_sleep_duration(), interval);

        for (timeout, expected_ms) in [
            (Duration::ZERO, 0),
            (Duration::from_nanos(1), 1),
            (interval, 2),
            (Duration::from_millis(2), 2),
        ] {
            context.set_driver_timeout(timeout)?;
            assert_eq!(context.get_driver_timeout_ms(), expected_ms);
            assert_eq!(context.get_driver_timeout(), Duration::from_millis(expected_ms));
        }
        context.set_driver_timeout(Duration::MAX)?;
        context.set_keepalive_interval(Duration::MAX)?;
        context.set_resource_linger_duration(Duration::MAX)?;
        context.set_idle_sleep_duration(Duration::MAX)?;
        let longest = (i64::MAX / 2) as u64;
        assert_eq!(context.get_driver_timeout_ms(), longest / 1_000_000);
        assert_eq!(context.get_keepalive_interval_ns(), longest);
        assert_eq!(context.get_resource_linger_duration_ns(), longest);
        assert_eq!(context.get_idle_sleep_duration_ns(), longest);
        Ok(())
    }

    #[test]
    fn duration_conversion_saturates_where_c_can_still_add_its_clock() {
        use std::time::Duration;
        let longest = i64::MAX / 2;
        let limit = Duration::from_nanos(longest as u64);
        assert_eq!(duration_to_nanos(limit - Duration::from_nanos(1)), longest - 1);
        assert_eq!(duration_to_nanos(limit), longest);
        assert_eq!(duration_to_nanos(limit + Duration::from_nanos(1)), longest);
        assert_eq!(duration_to_nanos(Duration::MAX), longest);
        let millis_limit = longest as u64 / 1_000_000;
        assert_eq!(duration_to_millis(Duration::from_millis(millis_limit)), millis_limit);
        assert_eq!(duration_to_millis(Duration::MAX), millis_limit);
    }

    #[test]
    fn uri_duration_helpers_write_nanoseconds_and_saturate() -> Result<(), AeronCError> {
        use std::time::Duration;
        let builder = AeronUriStringBuilder::udp("127.0.0.1:40123")?;
        builder.linger_timeout(Duration::from_millis(2))?;
        builder.nak_delay(Duration::from_micros(3))?;
        builder.untethered_window_limit_timeout(Duration::from_secs(4))?;
        builder.untethered_resting_timeout(Duration::from_nanos(5))?;
        builder.untethered_linger_timeout(Duration::ZERO)?;
        let channel = builder.build()?.to_string_lossy().into_owned();
        for parameter in [
            "linger=2000000",
            "nak-delay=3000",
            "untethered-window-limit-timeout=4000000000",
            "untethered-resting-timeout=5",
            "untethered-linger-timeout=0",
        ] {
            assert!(channel.split(['?', '|']).any(|part| part == parameter), "{channel}");
        }
        builder.linger_timeout(Duration::MAX)?;
        builder.nak_delay(Duration::MAX)?;
        builder.untethered_window_limit_timeout(Duration::MAX)?;
        builder.untethered_resting_timeout(Duration::MAX)?;
        builder.untethered_linger_timeout(Duration::MAX)?;
        let channel = builder.build()?.to_string_lossy().into_owned();
        for parameter in [
            "linger",
            "nak-delay",
            "untethered-window-limit-timeout",
            "untethered-resting-timeout",
            "untethered-linger-timeout",
        ] {
            let longest = format!("{parameter}={}", i64::MAX / 2);
            assert!(channel.split(['?', '|']).any(|part| part == longest), "{channel}");
        }
        Ok(())
    }

    // Parks like a caller's strategy and counts the zero-work idles
    struct CountingPark {
        parks: u32,
        park: SleepingIdleStrategy,
    }

    impl IdleStrategy for CountingPark {
        fn idle(&mut self, work_count: i32) {
            if work_count == 0 {
                self.parks += 1;
            }
            self.park.idle(work_count);
        }
    }

    #[test]
    fn registration_wait_parks_at_most_once_past_its_budget() {
        use std::time::{Duration, Instant};
        // The park is longer than the budget, so the wait ends after one park. A wait that
        // kept looping would park several times, which a timing bound could not tell apart
        // from a stalled host
        let budget = Duration::from_millis(40);
        let mut idle = CountingPark {
            parks: 0,
            park: SleepingIdleStrategy::new(Duration::from_millis(100)),
        };
        let start = Instant::now();
        let mut attempts = 0;
        let result: Result<(), AeronCError> = RegistrationWait::new(budget, &mut idle).wait(None, || {
            attempts += 1;
            Ok(None)
        });
        let elapsed = start.elapsed();
        assert!(matches!(result, Err(e) if e.kind() == AeronErrorType::TimedOut));
        // The park ends after the deadline, so nothing is tried after it
        assert_eq!(attempts, 1, "{elapsed:?}");
        assert!(elapsed >= budget, "{elapsed:?}");
        // No park at all when a stall used up the budget before the first idle
        assert!(idle.parks <= 1, "{} parks in {elapsed:?}", idle.parks);
        // Only a hang guard, not a speed check
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    /// An address with a named scope does not parse in Rust, so the error says which it was
    #[test]
    fn a_local_address_is_parsed_or_named_in_the_error() {
        let parsed = parse_local_address(b"[::1]:40123\0").unwrap();
        assert!(parsed.is_ipv6() && parsed.port() == 40123, "{parsed}");
        let error = parse_local_address(b"[fe80::1%eth0]:40123\0").unwrap_err();
        assert!(error.to_string().contains("[fe80::1%eth0]:40123"), "{error}");
    }

    /// `poll_blocking` waits through this. Calls that send a request check the time first
    #[test]
    fn registration_wait_tries_once_with_no_time_left() {
        let mut idle = BackoffIdleStrategy::new();
        let mut attempts = 0;
        let ready = RegistrationWait::new(std::time::Duration::ZERO, &mut idle).wait(None, || {
            attempts += 1;
            Ok(Some(7))
        });
        assert!(matches!(ready, Ok(7)), "{ready:?}");
        let pending: Result<(), AeronCError> =
            RegistrationWait::new(std::time::Duration::ZERO, &mut idle).wait(None, || {
                attempts += 1;
                Ok(None)
            });
        assert!(matches!(pending, Err(e) if e.kind() == AeronErrorType::TimedOut));
        assert_eq!(attempts, 2);
    }

    #[test]
    fn from_position_positive_is_ok_position() {
        assert_eq!(AeronOfferError::from_position(0), Ok(0));
        assert_eq!(AeronOfferError::from_position(12_345), Ok(12_345));
    }

    #[test]
    fn from_position_maps_every_sentinel_distinctly() {
        for (code, expected) in [
            (AERON_PUBLICATION_NOT_CONNECTED, AeronOfferError::NotConnected),
            (AERON_PUBLICATION_BACK_PRESSURED, AeronOfferError::BackPressured),
            (AERON_PUBLICATION_ADMIN_ACTION, AeronOfferError::AdminAction),
            (AERON_PUBLICATION_CLOSED, AeronOfferError::Closed),
            (AERON_PUBLICATION_MAX_POSITION_EXCEEDED, AeronOfferError::MaxPositionExceeded),
            (
                AERON_PUBLICATION_ERROR,
                AeronCError::from_code(AERON_PUBLICATION_ERROR as i32).into(),
            ),
        ] {
            assert_eq!(AeronOfferError::from_position(code), Err(expected));
        }
    }

    // A larger one makes every successful claim dearer
    #[test]
    fn an_offer_result_fits_in_16_bytes() {
        assert_eq!(std::mem::size_of::<Result<i64, AeronOfferError>>(), 16);
    }

    #[test]
    fn retryable_vs_fatal_classification() {
        assert!(AeronOfferError::NotConnected.is_retryable());
        assert!(AeronOfferError::BackPressured.is_retryable());
        assert!(AeronOfferError::AdminAction.is_retryable());
        assert!(AeronOfferError::Closed.is_fatal());
        assert!(AeronOfferError::MaxPositionExceeded.is_fatal());
        assert!(AeronOfferError::from(AeronCError::from_code(-99)).is_fatal());
    }

    #[test]
    fn from_position_unknown_negative_preserves_code() {
        match AeronOfferError::from_position(-99) {
            Err(AeronOfferError::Error(e)) => assert_eq!(e.code, -99),
            other => panic!("expected Error variant, got {other:?}"),
        }
    }

    #[test]
    fn status_from_error_maps_back_pressure_and_closed() {
        assert_eq!(
            AeronStatus::from_error(&AeronOfferError::BackPressured),
            Some(AeronStatus::BackPressured)
        );
        assert_eq!(
            AeronStatus::from_error(&AeronOfferError::Closed),
            Some(AeronStatus::Closed)
        );
    }

    #[test]
    fn status_from_error_returns_none_for_non_status_errors() {
        // PublicationMaxPositionExceeded (-5) is not a status-like transition.
        assert_eq!(AeronStatus::from_error(&AeronOfferError::MaxPositionExceeded), None);
    }

    // A local frame exercises the native commit/abort writes without a driver.
    // The returned guard borrows both allocations until it is finalised
    fn local_claim<'a>(frame: &'a mut aeron_header_values_frame_t, payload: &'a mut [u8]) -> AeronClaim<'a> {
        frame.type_ = AERON_HDR_TYPE_DATA;
        frame.frame_length = -(payload.len() as i32 + 32);
        AeronClaim {
            native: aeron_buffer_claim_t {
                frame_header: (frame as *mut aeron_header_values_frame_t).cast(),
                data: payload.as_mut_ptr(),
                length: payload.len(),
            },
            position: 64,
            _publication: std::marker::PhantomData,
        }
    }

    #[test]
    fn owned_claim_commit_preserves_data_and_does_not_abort() {
        for length in [0, 7] {
            let mut frame = aeron_header_values_frame_t::default();
            let mut payload = vec![0; length];
            let mut claim = local_claim(&mut frame, &mut payload);
            assert_eq!(claim.len(), length);
            assert_eq!(claim.is_empty(), length == 0);
            claim.data().fill(19);
            claim.set_reserved_value(123);
            assert_eq!(claim.commit(), 64);
            let (frame_length, frame_type, reserved) = (frame.frame_length, frame.type_, frame.reserved_value);
            assert_eq!(frame_length, length as i32 + 32);
            assert_eq!(frame_type, AERON_HDR_TYPE_DATA);
            assert_eq!(reserved, 123);
            assert_eq!(payload, vec![19; length]);
        }
    }

    #[test]
    fn owned_claim_explicit_abort_marks_padding() {
        let mut frame = aeron_header_values_frame_t::default();
        let mut payload = [0; 7];
        local_claim(&mut frame, &mut payload).abort();
        let (length, frame_type) = (frame.frame_length, frame.type_);
        assert_eq!(length, 39);
        assert_eq!(frame_type, AERON_HDR_TYPE_PAD);
    }

    #[test]
    fn owned_claim_aborts_during_unwind() {
        let mut frame = aeron_header_values_frame_t::default();
        let mut payload = [0; 7];
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut claim = local_claim(&mut frame, &mut payload);
            claim.data().fill(19);
            panic!("abandon active claim");
        }));
        assert!(outcome.is_err());
        let (length, frame_type) = (frame.frame_length, frame.type_);
        assert_eq!(length, 39);
        assert_eq!(frame_type, AERON_HDR_TYPE_PAD);
    }

    // --- AeronStatusTracker tests ---

    #[test]
    fn status_tracker_emits_on_first_observation() {
        let mut tracker = AeronStatusTracker::new();
        assert_eq!(
            tracker.observe(AeronStatus::Disconnected),
            Some(AeronStatus::Disconnected)
        );
    }

    #[test]
    fn status_tracker_emits_on_transition() {
        let mut tracker = AeronStatusTracker::new();
        tracker.observe(AeronStatus::Disconnected);
        assert_eq!(tracker.observe(AeronStatus::Connected), Some(AeronStatus::Connected));
    }

    #[test]
    fn status_tracker_does_not_emit_on_same_status() {
        let mut tracker = AeronStatusTracker::new();
        tracker.observe(AeronStatus::Connected);
        assert_eq!(tracker.observe(AeronStatus::Connected), None);
        assert_eq!(tracker.observe(AeronStatus::Connected), None);
    }

    #[test]
    fn status_tracker_emits_again_after_reset() {
        let mut tracker = AeronStatusTracker::new();
        tracker.observe(AeronStatus::Connected);
        assert_eq!(tracker.observe(AeronStatus::Connected), None);

        tracker.reset();
        assert_eq!(tracker.observe(AeronStatus::Connected), Some(AeronStatus::Connected));
    }

    #[test]
    fn status_tracker_records_closed_transition() {
        let mut tracker = AeronStatusTracker::new();
        tracker.observe(AeronStatus::Connected);
        assert_eq!(tracker.observe(AeronStatus::Closed), Some(AeronStatus::Closed));
        // No further transitions from Closed.
        assert_eq!(tracker.observe(AeronStatus::Closed), None);
    }

    #[test]
    fn status_tracker_tracks_all_states() {
        let mut tracker = AeronStatusTracker::new();

        // Full lifecycle: Disconnected -> Connected -> BackPressured -> Connected -> Closed
        assert_eq!(
            tracker.observe(AeronStatus::Disconnected),
            Some(AeronStatus::Disconnected)
        );
        assert_eq!(tracker.observe(AeronStatus::Connected), Some(AeronStatus::Connected));
        assert_eq!(
            tracker.observe(AeronStatus::BackPressured),
            Some(AeronStatus::BackPressured)
        );
        assert_eq!(tracker.observe(AeronStatus::Connected), Some(AeronStatus::Connected));
        assert_eq!(tracker.observe(AeronStatus::Closed), Some(AeronStatus::Closed));
    }

    // --- validate_endpoint_for_aeron_udp tests ---

    #[test]
    fn validate_endpoint_accepts_hostname_with_port() {
        assert!(validate_endpoint_for_aeron_udp("localhost:40123").is_ok());
        assert!(validate_endpoint_for_aeron_udp("localhost:0").is_ok());
        assert!(validate_endpoint_for_aeron_udp("my-host.example.com:65535").is_ok());
    }

    #[test]
    fn validate_endpoint_accepts_ipv4_with_port() {
        assert!(validate_endpoint_for_aeron_udp("127.0.0.1:8080").is_ok());
        assert!(validate_endpoint_for_aeron_udp("192.168.1.1:0").is_ok());
        assert!(validate_endpoint_for_aeron_udp("10.0.0.1:65535").is_ok());
    }

    #[test]
    fn validate_endpoint_accepts_ipv6_bracketed_with_port() {
        assert!(validate_endpoint_for_aeron_udp("[::1]:8080").is_ok());
        assert!(validate_endpoint_for_aeron_udp("[fe80::1]:9000").is_ok());
        assert!(validate_endpoint_for_aeron_udp("[2001:db8::1]:0").is_ok());
        assert!(validate_endpoint_for_aeron_udp("[2001:db8::1]:65535").is_ok());
    }

    #[test]
    fn validate_endpoint_rejects_empty() {
        assert!(validate_endpoint_for_aeron_udp("").is_err());
    }

    #[test]
    fn validate_endpoint_rejects_missing_port() {
        assert!(validate_endpoint_for_aeron_udp("localhost").is_err());
        assert!(validate_endpoint_for_aeron_udp("127.0.0.1").is_err());
        assert!(validate_endpoint_for_aeron_udp("[::1]").is_err());
        assert!(validate_endpoint_for_aeron_udp("[::1]:").is_err());
        assert!(validate_endpoint_for_aeron_udp(":8080").is_err()); // empty host
    }

    #[test]
    fn validate_endpoint_rejects_port_out_of_range() {
        assert!(validate_endpoint_for_aeron_udp("localhost:65536").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost:99999").is_err());
        assert!(validate_endpoint_for_aeron_udp("[::1]:65536").is_err());
    }

    #[test]
    fn validate_endpoint_rejects_non_digit_port() {
        assert!(validate_endpoint_for_aeron_udp("localhost:abc").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost:80a0").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost:-1").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost:+8080").is_err());
    }

    #[test]
    fn validate_endpoint_rejects_unsafe_characters() {
        // URI separator characters.
        assert!(validate_endpoint_for_aeron_udp("localhost?foo:8080").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost=bar:8080").is_err());
        assert!(validate_endpoint_for_aeron_udp("localhost/path:8080").is_err());

        // Characters outside the safe allowlist.
        assert!(validate_endpoint_for_aeron_udp("local_host:8080").is_err()); // underscore
        assert!(validate_endpoint_for_aeron_udp("local host:8080").is_err()); // space
        assert!(validate_endpoint_for_aeron_udp("local$host:8080").is_err()); // $
    }

    #[test]
    fn validate_endpoint_rejects_malformed_ipv6() {
        // Missing closing bracket.
        assert!(validate_endpoint_for_aeron_udp("[::1:8080").is_err());

        // Empty brackets.
        assert!(validate_endpoint_for_aeron_udp("[]:8080").is_err());

        // Port missing after bracket.
        assert!(validate_endpoint_for_aeron_udp("[::1]").is_err());

        // Host after bracket (port must immediately follow `]`).
        assert!(validate_endpoint_for_aeron_udp("[::1]x:8080").is_err());

        // Bracket without colon in the right place.
        assert!(validate_endpoint_for_aeron_udp("[::1]8080").is_err());
    }

    #[test]
    fn validate_endpoint_rejects_invalid_hosts_that_pass_the_character_check() {
        // An unbracketed host keeps every colon but the last, so these are not host:port
        assert!(validate_endpoint_for_aeron_udp("a:b:8080").is_err());
        assert!(validate_endpoint_for_aeron_udp("127.0.0.1:1:8080").is_err());
        // Hex digits and colons alone do not make an IPv6 address
        assert!(validate_endpoint_for_aeron_udp("[:::::]:8080").is_err());
        assert!(validate_endpoint_for_aeron_udp("[1:2:3:4:5:6:7:8:9]:8080").is_err());
        assert!(validate_endpoint_for_aeron_udp("[12345::1]:8080").is_err());
    }

    #[test]
    fn validate_endpoint_rejects_colon_in_wrong_position() {
        // Unbracketed with multiple colons is invalid (IPv4 has at most 3 colons,
        // but we require host:port, so only the last colon is the separator).
        assert!(validate_endpoint_for_aeron_udp("::1:8080").is_err());

        // Colon at start is invalid (empty host).
        assert!(validate_endpoint_for_aeron_udp(":8080").is_err());
    }

    #[test]
    fn validate_endpoint_accepts_hyphenated_hostname() {
        assert!(validate_endpoint_for_aeron_udp("my-host-name:8080").is_ok());
        assert!(validate_endpoint_for_aeron_udp("host-1:40123").is_ok());
    }

    #[test]
    fn validate_endpoint_accepts_dotted_hostname() {
        assert!(validate_endpoint_for_aeron_udp("host.sub.example.com:8080").is_ok());
        assert!(validate_endpoint_for_aeron_udp("a.b.c.d:40123").is_ok());
    }
}

// Any other Native(_), the bare code -1 and Unknown(_) are intentionally neither retryable nor
// unrecoverable: they could mean anything, so the caller must decide (treat as fatal if unsure).
impl AeronErrorType {
    /// Transient. Retry the operation until a deadline of yours, and back off first:
    ///
    /// - Back-pressure, an admin action, a full client buffer, or a polling timeout.
    /// - [`AeronDriverErrorCode::ResourceTemporarilyUnavailable`]: the media driver is still closing
    ///   the address that you ask for. That takes some milliseconds after its last user has gone. A
    ///   call that sends a request and waits, such as [`Aeron::add_subscription`], retries it for you.
    pub fn is_retryable(&self) -> bool {
        const STILL_CLOSING: i32 = -AERON_ERROR_CODE_RESOURCE_TEMPORARILY_UNAVAILABLE;
        matches!(
            self,
            Self::PublicationBackPressured
                | Self::PublicationAdminAction
                | Self::ClientErrorBufferFull
                | Self::ClientErrorDriverBufferFull
                | Self::TimedOut
                | Self::Native(STILL_CLOSING)
        )
    }

    /// Definitively terminal, so retrying will not help. The publication is closed / exhausted /
    /// errored, or the driver or client has timed out (effectively dead). Not exhaustive: an
    /// ambiguous code (most `Native` ones, and `Unknown`) is neither retryable nor unrecoverable.
    #[allow(deprecated)] // the bare code -6 is a failed publish too
    pub fn is_unrecoverable(&self) -> bool {
        matches!(
            self,
            Self::Validation
                | Self::PublicationClosed
                | Self::PublicationMaxPositionExceeded
                | Self::PublicationError
                | Self::ClientErrorDriverTimeout
                | Self::ClientErrorClientTimeout
                | Self::ClientErrorConductorServiceTimeout
                | Self::ClientErrorClientIllegalState
                | Self::ClientErrorBroadcastReceiverIllegalState
        )
    }
}

impl AeronCError {
    /// Transient failure. Retry the operation (back off first). See [`AeronErrorType::is_retryable`].
    pub fn is_retryable(&self) -> bool {
        self.kind().is_retryable()
    }

    /// Definitively terminal. Abort the operation. See [`AeronErrorType::is_unrecoverable`].
    /// Not exhaustive: ambiguous codes are neither retryable nor unrecoverable.
    pub fn is_unrecoverable(&self) -> bool {
        self.kind().is_unrecoverable()
    }

    /// Why the media driver refused a request, such as [`AeronDriverErrorCode::UnknownHost`], or
    /// `None` if the error is not one of the driver's.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn add(client: &Aeron, channel: &std::ffi::CStr) -> Result<AeronPublication, AeronCError> {
    /// let added = client.add_publication(channel, 1001, std::time::Duration::from_secs(5));
    /// if let Err(error) = &added
    ///     && error.driver_code() == Some(AeronDriverErrorCode::StorageSpace)
    /// {
    ///     eprintln!("the driver's shared memory is full");
    /// }
    /// # added }
    /// ```
    ///
    /// Local errors can have the same number. For a failed call this requires the client's
    /// registration error. If you construct the error from [`AeronErrorType::Native`] yourself,
    /// this decodes the supplied number as a negated driver code.
    pub fn driver_code(&self) -> Option<AeronDriverErrorCode> {
        let code = self.native_code().filter(|code| *code < 0)?.checked_neg()?;
        if matches!(self.detail().origin, ErrorOrigin::Native(_)) {
            // Aeron 1.54 writes the originating call first, before the driver's message and
            // any appended Archive frames. Only the errored registration case negates the reply.
            let origin = self.message()?.lines().nth(1)?;
            if !origin.starts_with("[aeron_client_conductor_async_resource_poll, ")
                || !origin.ends_with(" registration error")
            {
                return None;
            }
        }
        match AeronDriverErrorCode::from_code(code) {
            AeronDriverErrorCode::Unknown(_) => None,
            known => Some(known),
        }
    }
}

// Owned assemblers
//
// The four native assemblers share one shape: C keeps a pointer to the boxed callback, and the
// assembler itself is the handler passed to `poll`. The subscription ones keep a buffer per
// session in a hash map. The image ones keep one buffer and look nothing up. C allocates a buffer
// when its first fragmented message arrives, unless `reserve_assembly_buffer` ran first

/// Reserves `capacity` bytes for `session_id` in a native assembler. Aeron C has no call for this,
/// so send the assembler the first fragment of a `capacity`-byte message, then one that does not
/// follow it. The assembler drops the unfinished message and keeps its buffer.
fn reserve_assembly_buffer<R>(
    assemble: unsafe extern "C" fn(*mut std::os::raw::c_void, *const u8, usize, *mut aeron_header_t) -> R,
    assembler: *mut std::os::raw::c_void,
    session_id: i32,
    capacity: usize,
) -> Result<(), AeronCError> {
    let payload = vec![0_u8; capacity];
    let mut frame = aeron_data_header_t { session_id, ..Default::default() };
    frame.frame_header.flags = AERON_DATA_HEADER_BEGIN_FLAG;
    let frame = &raw mut frame;
    // `aeron_header_t` (aeron_image.h) is opaque here. It is five words that start with the frame
    // pointer, and the assemblers only copy the others, which are zero for this frame
    let mut header = [std::ptr::null_mut::<aeron_data_header_t>(); 8];
    header[0] = frame;
    let header = header.as_mut_ptr().cast::<aeron_header_t>();
    // SAFETY: the caller passes a live assembler with its own handler function. The payload, frame
    // and header outlive both calls. Neither call completes a message, so C never calls the delegate
    unsafe {
        aeron_err_clear();
        assemble(assembler, payload.as_ptr(), capacity, header);
        let reserved = if aeron_errcode() == 0 { Ok(()) } else { Err(AeronCError::from_status(-1)) };
        // Real frames are 32-byte aligned, so offset 1 never continues a message
        (*frame).frame_header.flags = 0;
        (*frame).term_offset = 1;
        assemble(assembler, payload.as_ptr(), 0, header);
        reserved
    }
}

macro_rules! owned_assembler {
    (
        $(#[$doc:meta])*
        $name:ident, $native:ty, $callback:ident, $handle:ident -> $action:ty,
        $create:ident, $delete:ident, $assemble:ident, $catch:ident,
        $native_handler:ty, poll $target:ident<$target_native:ty>.$poll:ident
    ) => {
        $(#[$doc])*
        pub struct $name<T> {
            native: std::ptr::NonNull<$native>,
            // Not a `Box`: C keeps this pointer, and reborrowing a `Box` would invalidate it
            handler: std::ptr::NonNull<T>,
            _owns: std::marker::PhantomData<T>,
            _local: std::marker::PhantomData<std::rc::Rc<()>>,
        }

        impl<T: $callback> $name<T> {
            pub fn new(handler: T) -> Result<Self, AeronCError> {
                let handler = std::ptr::NonNull::from(Box::leak(Box::new(handler)));
                let mut native = std::ptr::null_mut();
                // SAFETY: the callback stays at a stable address until after native
                // cleanup. The delegate catches panics before returning through C.
                let result = unsafe { $create(&mut native, Some($catch::<T>), handler.as_ptr().cast()) };
                let Some(native) = std::ptr::NonNull::new(native).filter(|_| result >= 0) else {
                    let error = AeronCError::from_status(result);
                    // SAFETY: C failed, so it holds no pointer to the handler
                    drop(unsafe { Box::from_raw(handler.as_ptr()) });
                    return Err(error);
                };
                Ok(Self { native, handler, _owns: std::marker::PhantomData, _local: std::marker::PhantomData })
            }

            /// Read callback state between polls.
            pub fn handler(&self) -> &T {
                // SAFETY: C only uses the handler inside `poll`, which needs `&mut self`
                unsafe { self.handler.as_ref() }
            }

            /// Change callback state between polls.
            pub fn handler_mut(&mut self) -> &mut T {
                // SAFETY: as in `handler`, and `&mut self` makes this the only reference
                unsafe { self.handler.as_mut() }
            }

            /// Poll and call the handler with complete messages. A handle lent to a callback
            /// on the conductor thread cannot poll
            ///
            /// Cost: a message that spans fragments is copied once into the reassembly buffer.
            #[inline]
            pub fn poll<S: OwnerThread<$target_native>>(
                &mut self,
                source: &$target<S>,
                fragment_limit: usize,
            ) -> Result<i32, AeronCError> {
                source.$poll(self, fragment_limit)
            }
        }

        impl<T> Drop for $name<T> {
            fn drop(&mut self) {
                // SAFETY: this is the only owner. The callback is still alive here, and C
                // drops its pointer to it in delete, so the handler is freed after
                unsafe {
                    $delete(self.native.as_ptr());
                    drop(Box::from_raw(self.handler.as_ptr()));
                }
            }
        }

        impl<T: $callback> $callback for $name<T> {
            const RESUMES_CAUGHT_PANIC: bool = true;

            #[inline]
            fn native_poll_callback(&mut self) -> Option<NativePollCallback<'_, $native_handler>> {
                // SAFETY: C and C-unwind have the same calling convention. The delegate
                // catches panics before returning through the native assembler.
                let callback = unsafe {
                    std::mem::transmute::<_, $native_handler>(Some(
                        $assemble as unsafe extern "C" fn(_, _, _, _) -> _,
                    ))
                };
                Some(NativePollCallback { callback, clientd: self.native.as_ptr().cast(), borrow: std::marker::PhantomData })
            }

            fn $handle(&mut self, buffer: &[u8], header: &AeronHeader) -> $action {
                // SAFETY: exclusive access keeps the native assembler and its delegate
                // valid for this call. The buffer and header are borrowed until it returns.
                unsafe { $assemble(self.native.as_ptr().cast(), buffer.as_ptr(), buffer.len(), header.get_inner()) }
            }
        }
    };
}

owned_assembler!(
    /// A fragment assembler that owns its callback.
    ///
    /// Polling and changing callback state require an exclusive borrow. No reference
    /// count, mutex or runtime callback borrow check is needed while polling.
    /// The callback may borrow local state. This assembler stays on its thread and
    /// cannot be cloned.
    ///
    /// Each session has its own reassembly buffer. The session's first fragmented message
    /// allocates it, and a larger message grows it. Call [`Self::reserve_session_buffer`]
    /// when a publisher connects to allocate the buffer before its messages arrive.
    ///
    /// Use [`Self::handler`] and [`Self::handler_mut`] to access callback state
    /// between calls to [`Self::poll`]. Use [`AeronImageFragmentAssembler`] when polling one image
    FragmentAssembler, aeron_fragment_assembler_t, AeronFragmentHandlerCallback,
    handle_aeron_fragment_handler -> (),
    aeron_fragment_assembler_create, aeron_fragment_assembler_delete, aeron_fragment_assembler_handler,
    aeron_fragment_handler_t_callback_for_borrowed_handler_catch,
    aeron_fragment_handler_t, poll AeronSubscription<aeron_subscription_t>.poll
);

owned_assembler!(
    /// A controlled fragment assembler that owns its callback.
    ///
    /// Use this when the callback needs to return `CONTINUE`, `ABORT`, `BREAK`, or
    /// `COMMIT`. Like [`FragmentAssembler`], it can borrow local state, requires an
    /// exclusive borrow while polling, and has no lock or reference count on the
    /// polling path. It allocates and grows its reassembly buffers as [`FragmentAssembler`]
    /// does, so call [`Self::reserve_session_buffer`] when a publisher connects. Use
    /// [`Self::handler_mut`] to change callback state between polls
    ControlledFragmentAssembler, aeron_controlled_fragment_assembler_t, AeronControlledFragmentHandlerCallback,
    handle_aeron_controlled_fragment_handler -> aeron_controlled_fragment_handler_action_t,
    aeron_controlled_fragment_assembler_create, aeron_controlled_fragment_assembler_delete,
    aeron_controlled_fragment_assembler_handler,
    aeron_controlled_fragment_handler_t_callback_for_borrowed_handler_catch,
    aeron_controlled_fragment_handler_t, poll AeronSubscription<aeron_subscription_t>.controlled_poll
);

owned_assembler!(
    /// A fragment assembler for a single image, such as one from
    /// [`AeronSubscription::image_at_index`], that owns its callback.
    ///
    /// It keeps one reassembly buffer and looks no session up, so feed it fragments from one
    /// session only. Create it with [`Self::with_capacity`] to allocate the buffer up front.
    /// After [`Self::new`], the first fragmented message allocates it. Either way, a larger
    /// message grows it.
    AeronImageFragmentAssembler, aeron_image_fragment_assembler_t, AeronFragmentHandlerCallback,
    handle_aeron_fragment_handler -> (),
    aeron_image_fragment_assembler_create, aeron_image_fragment_assembler_delete,
    aeron_image_fragment_assembler_handler,
    aeron_fragment_handler_t_callback_for_borrowed_handler_catch,
    aeron_fragment_handler_t, poll AeronImage<aeron_image_t>.poll
);

owned_assembler!(
    /// The controlled counterpart of [`AeronImageFragmentAssembler`], for a single image
    AeronImageControlledFragmentAssembler, aeron_image_controlled_fragment_assembler_t,
    AeronControlledFragmentHandlerCallback,
    handle_aeron_controlled_fragment_handler -> aeron_controlled_fragment_handler_action_t,
    aeron_image_controlled_fragment_assembler_create, aeron_image_controlled_fragment_assembler_delete,
    aeron_image_controlled_fragment_assembler_handler,
    aeron_controlled_fragment_handler_t_callback_for_borrowed_handler_catch,
    aeron_controlled_fragment_handler_t, poll AeronImage<aeron_image_t>.controlled_poll
);

impl<T: AeronFragmentHandlerCallback> AeronImageFragmentAssembler<T> {
    /// Create the assembler with room for a message of `capacity` bytes. Call it before trading
    /// starts: from the first poll on, a fragmented message up to that size allocates nothing.
    ///
    /// # Errors
    ///
    /// The assembler cannot be created, or `capacity` is over Aeron's limit of about 2 GiB.
    pub fn with_capacity(handler: T, capacity: usize) -> Result<Self, AeronCError> {
        let assembler = Self::new(handler)?;
        reserve_assembly_buffer(aeron_image_fragment_assembler_handler, assembler.native.as_ptr().cast(), 0, capacity)?;
        Ok(assembler)
    }
}

impl<T: AeronControlledFragmentHandlerCallback> AeronImageControlledFragmentAssembler<T> {
    /// Create the assembler with room for a message of `capacity` bytes. See
    /// [`AeronImageFragmentAssembler::with_capacity`].
    ///
    /// # Errors
    ///
    /// The assembler cannot be created, or `capacity` is over Aeron's limit of about 2 GiB.
    pub fn with_capacity(handler: T, capacity: usize) -> Result<Self, AeronCError> {
        let assembler = Self::new(handler)?;
        reserve_assembly_buffer(
            aeron_image_controlled_fragment_assembler_handler,
            assembler.native.as_ptr().cast(),
            0,
            capacity,
        )?;
        Ok(assembler)
    }
}

impl<T> FragmentAssembler<T> {
    /// Allocate the buffer of `session_id`, with room for a message of `capacity` bytes. Call it
    /// when a publisher connects: polling then allocates nothing for its fragmented messages up
    /// to that size. It drops a message of that session that is only partly received.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn reserve(subscription: &AeronSubscription) -> Result<(), AeronCError> {
    /// let mut assembler = FragmentAssembler::new(|_message: &[u8], _header: &AeronHeader| {})?;
    /// if let Some(image) = subscription.image_at_index(0) {
    ///     assembler.reserve_session_buffer(image.session_id()?, 64 * 1024)?;
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// `capacity` is over Aeron's limit of about 2 GiB.
    pub fn reserve_session_buffer(&mut self, session_id: i32, capacity: usize) -> Result<(), AeronCError> {
        reserve_assembly_buffer(aeron_fragment_assembler_handler, self.native.as_ptr().cast(), session_id, capacity)
    }

    /// Release the partial message buffer for a session, if one exists.
    pub fn delete_session_buffer(&mut self, session_id: i32) -> bool {
        // SAFETY: the native assembler is live and exclusively borrowed.
        unsafe { aeron_fragment_assembler_delete_session_buffer(self.native.as_ptr(), session_id) }
    }
}

impl<T> ControlledFragmentAssembler<T> {
    /// Allocate the buffer of `session_id`, with room for a message of `capacity` bytes. See
    /// [`FragmentAssembler::reserve_session_buffer`].
    ///
    /// # Errors
    ///
    /// `capacity` is over Aeron's limit of about 2 GiB.
    pub fn reserve_session_buffer(&mut self, session_id: i32, capacity: usize) -> Result<(), AeronCError> {
        reserve_assembly_buffer(
            aeron_controlled_fragment_assembler_handler,
            self.native.as_ptr().cast(),
            session_id,
            capacity,
        )
    }

    /// Release the partial message buffer for a session, if one exists.
    pub fn delete_session_buffer(&mut self, session_id: i32) -> bool {
        // SAFETY: the native assembler is live and exclusively borrowed.
        unsafe { aeron_controlled_fragment_assembler_delete_session_buffer(self.native.as_ptr(), session_id) }
    }
}

// The native assembler struct is opaque, so its delegate cannot change per poll. The closure
// assemblers give C one fixed delegate that reads this slot, and every entry point writes the
// closure into the slot before C can call it. A stale pointer from an earlier call is never read
struct ClosureSlot<A> {
    call: unsafe fn(*mut (), &[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> A,
    ctx: *mut (),
}

impl<A> ClosureSlot<A> {
    #[inline(always)]
    fn set<F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> A>(&mut self, f: &mut F) {
        unsafe fn shim<A, F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> A>(
            ctx: *mut (), buffer: &[u8], header: &AeronHeader<Borrowed<aeron_header_t>>,
        ) -> A {
            // SAFETY: `set` stored a live `&mut F` that stays borrowed for the whole poll
            unsafe { (*ctx.cast::<F>())(buffer, header) }
        }
        self.call = shim::<A, F>;
        self.ctx = (f as *mut F).cast();
    }
}

impl AeronFragmentHandlerCallback for ClosureSlot<()> {
    #[inline(always)]
    fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], header: &AeronHeader<Borrowed<aeron_header_t>>) {
        // SAFETY: only reached from a poll that called `set` first
        unsafe { (self.call)(self.ctx, buffer, header) }
    }
}

impl AeronControlledFragmentHandlerCallback for ClosureSlot<aeron_controlled_fragment_handler_action_t> {
    #[inline(always)]
    fn handle_aeron_controlled_fragment_handler(
        &mut self, buffer: &[u8], header: &AeronHeader<Borrowed<aeron_header_t>>,
    ) -> aeron_controlled_fragment_handler_action_t {
        // SAFETY: only reached from a poll that called `set` first
        unsafe { (self.call)(self.ctx, buffer, header) }
    }
}

/// A fragment assembler that takes a new closure on every poll.
///
/// Use [`FragmentAssembler`] when the callback is a fixed struct. Its polls return the fragment
/// count, so count messages in the closure. A persistent subscription already reassembles, so
/// use its `poll_messages`.
///
/// Cost: one extra indirect call per complete message. Buffers are allocated as in
/// [`FragmentAssembler`].
///
/// ```no_run
/// use ergo_aeron::{AeronFragmentClosureAssembler, AeronSubscription, AeronCError};
/// # fn read(subscription: &AeronSubscription) -> Result<usize, AeronCError> {
/// let (mut messages, mut bytes) = (0, 0);
/// let mut assembler = AeronFragmentClosureAssembler::new()?;
/// assembler.poll(subscription, |_message, _header| messages += 1, 10)?;
/// // Or with any poll that takes a handler
/// subscription.poll(&mut assembler.with(|message, _header| bytes += message.len()), 10)?;
/// # Ok(messages + bytes) }
/// ```
pub struct AeronFragmentClosureAssembler {
    inner: FragmentAssembler<ClosureSlot<()>>,
}

impl AeronFragmentClosureAssembler {
    pub fn new() -> Result<Self, AeronCError> {
        fn noop(_: *mut (), _: &[u8], _: &AeronHeader<Borrowed<aeron_header_t>>) {}
        Ok(Self { inner: FragmentAssembler::new(ClosureSlot { call: noop, ctx: std::ptr::null_mut() })? })
    }

    /// Wrap `handler` so this assembler can be passed to any poll that takes a fragment handler
    #[inline]
    pub fn with<F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>)>(&mut self, handler: F) -> FragmentClosureHandler<'_, F> {
        FragmentClosureHandler { assembler: &mut self.inner, handler }
    }

    /// Poll a subscription and call `handler` with complete messages
    #[inline]
    pub fn poll<S: OwnerThread<aeron_subscription_t>, F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>)>(
        &mut self, subscription: &AeronSubscription<S>, handler: F, fragment_limit: usize,
    ) -> Result<i32, AeronCError> {
        subscription.poll(&mut self.with(handler), fragment_limit)
    }

    /// Allocate the buffer of `session_id`. See [`FragmentAssembler::reserve_session_buffer`].
    ///
    /// # Errors
    ///
    /// `capacity` is over Aeron's limit of about 2 GiB.
    pub fn reserve_session_buffer(&mut self, session_id: i32, capacity: usize) -> Result<(), AeronCError> {
        self.inner.reserve_session_buffer(session_id, capacity)
    }

    /// Release the partial message buffer for a session, if one exists.
    pub fn delete_session_buffer(&mut self, session_id: i32) -> bool {
        self.inner.delete_session_buffer(session_id)
    }
}

/// A closure bound to a [`AeronFragmentClosureAssembler`] for one poll call
pub struct FragmentClosureHandler<'a, F> {
    assembler: &'a mut FragmentAssembler<ClosureSlot<()>>,
    handler: F,
}

impl<F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>)> AeronFragmentHandlerCallback for FragmentClosureHandler<'_, F> {
    const RESUMES_CAUGHT_PANIC: bool = true;

    #[inline]
    fn native_poll_callback(&mut self) -> Option<NativePollCallback<'_, aeron_fragment_handler_t>> {
        // The poll borrows `self` until it returns, so the closure cannot move while C uses it
        self.assembler.handler_mut().set(&mut self.handler);
        self.assembler.native_poll_callback()
    }

    #[inline]
    fn handle_aeron_fragment_handler(&mut self, buffer: &[u8], header: &AeronHeader<Borrowed<aeron_header_t>>) {
        self.assembler.handler_mut().set(&mut self.handler);
        self.assembler.handle_aeron_fragment_handler(buffer, header)
    }
}

/// A controlled fragment assembler that takes a new closure on every poll.
///
/// Use [`ControlledFragmentAssembler`] when the callback is a fixed struct. Costs and usage
/// match [`AeronFragmentClosureAssembler`], but the closure returns the poll action.
/// A persistent subscription already reassembles, so use its `controlled_poll_messages` instead
pub struct AeronControlledFragmentClosureAssembler {
    inner: ControlledFragmentAssembler<ClosureSlot<aeron_controlled_fragment_handler_action_t>>,
}

impl AeronControlledFragmentClosureAssembler {
    pub fn new() -> Result<Self, AeronCError> {
        fn abort(_: *mut (), _: &[u8], _: &AeronHeader<Borrowed<aeron_header_t>>) -> aeron_controlled_fragment_handler_action_t {
            aeron_controlled_fragment_handler_action_t::AERON_ACTION_ABORT
        }
        Ok(Self { inner: ControlledFragmentAssembler::new(ClosureSlot { call: abort, ctx: std::ptr::null_mut() })? })
    }

    /// Wrap `handler` so this assembler can be passed to any controlled poll
    #[inline]
    pub fn with<F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> aeron_controlled_fragment_handler_action_t>(
        &mut self, handler: F,
    ) -> ControlledFragmentClosureHandler<'_, F> {
        ControlledFragmentClosureHandler { assembler: &mut self.inner, handler }
    }

    /// Poll a subscription and call `handler` with complete messages
    #[inline]
    pub fn poll<
        S: OwnerThread<aeron_subscription_t>,
        F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> aeron_controlled_fragment_handler_action_t,
    >(
        &mut self, subscription: &AeronSubscription<S>, handler: F, fragment_limit: usize,
    ) -> Result<i32, AeronCError> {
        subscription.controlled_poll(&mut self.with(handler), fragment_limit)
    }

    /// Allocate the buffer of `session_id`. See [`FragmentAssembler::reserve_session_buffer`].
    ///
    /// # Errors
    ///
    /// `capacity` is over Aeron's limit of about 2 GiB.
    pub fn reserve_session_buffer(&mut self, session_id: i32, capacity: usize) -> Result<(), AeronCError> {
        self.inner.reserve_session_buffer(session_id, capacity)
    }

    /// Release the partial message buffer for a session, if one exists.
    pub fn delete_session_buffer(&mut self, session_id: i32) -> bool {
        self.inner.delete_session_buffer(session_id)
    }
}

/// A closure bound to a [`AeronControlledFragmentClosureAssembler`] for one poll call
pub struct ControlledFragmentClosureHandler<'a, F> {
    assembler: &'a mut ControlledFragmentAssembler<ClosureSlot<aeron_controlled_fragment_handler_action_t>>,
    handler: F,
}

impl<F: FnMut(&[u8], &AeronHeader<Borrowed<aeron_header_t>>) -> aeron_controlled_fragment_handler_action_t>
    AeronControlledFragmentHandlerCallback for ControlledFragmentClosureHandler<'_, F>
{
    const RESUMES_CAUGHT_PANIC: bool = true;

    #[inline]
    fn native_poll_callback(&mut self) -> Option<NativePollCallback<'_, aeron_controlled_fragment_handler_t>> {
        // The poll borrows `self` until it returns, so the closure cannot move while C uses it
        self.assembler.handler_mut().set(&mut self.handler);
        self.assembler.native_poll_callback()
    }

    #[inline]
    fn handle_aeron_controlled_fragment_handler(
        &mut self, buffer: &[u8], header: &AeronHeader<Borrowed<aeron_header_t>>,
    ) -> aeron_controlled_fragment_handler_action_t {
        self.assembler.handler_mut().set(&mut self.handler);
        self.assembler.handle_aeron_controlled_fragment_handler(buffer, header)
    }
}
