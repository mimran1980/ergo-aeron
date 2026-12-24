// Archive-only hand-written wrapper code, written to ergo-aeron's
// `generated/aeron_custom_archive.rs`, which builds with the `archive` feature only. Unlike the common custom file,
// this one may reference archive-only types (AeronArchive, AeronArchiveContext, ...).

/// Supplies binary credentials for archive connections and challenge responses.
///
/// Aeron can request initial credentials again when it retries a connection.
/// Each connection retains its supplier until native cleanup finishes. ergo-aeron
/// owns returned buffers until Aeron frees them or the supplier drops.
/// A callback panic returns no credentials to C.
pub trait AeronArchiveCredentials: 'static {
    fn encoded_credentials(&mut self) -> Vec<u8>;

    /// Respond to a binary challenge. The default supplies an empty response.
    fn on_challenge(&mut self, _challenge: &[u8]) -> Vec<u8> {
        Vec::new()
    }
}

struct StaticArchiveCredentials(Vec<u8>);

impl AeronArchiveCredentials for StaticArchiveCredentials {
    fn encoded_credentials(&mut self) -> Vec<u8> {
        self.0.clone()
    }
}

struct ArchiveCredentialsBuffer {
    native: aeron_archive_encoded_credentials_t,
    _data: Box<[u8]>,
}

struct ArchiveCredentialsState<T> {
    supplier: T,
    // C keeps pointers into these boxes. Their addresses must stay fixed as the Vec grows.
    // The read-only supplier getters do not call on_free. The supplier owns those
    // buffers until it drops.
    allocations: Vec<Box<ArchiveCredentialsBuffer>>,
}

impl<T> ArchiveCredentialsState<T> {
    fn allocate(&mut self, bytes: Vec<u8>) -> *mut aeron_archive_encoded_credentials_t {
        let data = bytes.into_boxed_slice();
        let mut buffer = Box::new(ArchiveCredentialsBuffer {
            native: aeron_archive_encoded_credentials_t {
                data: data.as_ptr().cast(),
                length: data.len() as u32,
            },
            _data: data,
        });
        let pointer = &mut buffer.native as *mut _;
        self.allocations.push(buffer);
        pointer
    }
}

unsafe extern "C" fn archive_credentials_encoded<T: AeronArchiveCredentials>(
    clientd: *mut std::os::raw::c_void,
) -> *mut aeron_archive_encoded_credentials_t {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: the context and its connections retain the registered Handler.
        let mut state = unsafe { Handler::<ArchiveCredentialsState<T>>::lock_raw(clientd) };
        let bytes = state.supplier.encoded_credentials();
        state.allocate(bytes)
    }))
    .unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn archive_credentials_challenge<T: AeronArchiveCredentials>(
    challenge: *mut aeron_archive_encoded_credentials_t,
    clientd: *mut std::os::raw::c_void,
) -> *mut aeron_archive_encoded_credentials_t {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: Aeron supplies a live challenge valid throughout this callback.
        let challenge = unsafe { &*challenge };
        let bytes = if challenge.length == 0 {
            &[]
        } else {
            // SAFETY: Aeron supplies length readable bytes for this callback.
            // The supplier's signature prevents it from retaining the slice.
            unsafe { std::slice::from_raw_parts(challenge.data.cast::<u8>(), challenge.length as usize) }
        };
        // SAFETY: the context and its connections retain the registered Handler.
        let mut state = unsafe { Handler::<ArchiveCredentialsState<T>>::lock_raw(clientd) };
        let response = state.supplier.on_challenge(bytes);
        state.allocate(response)
    }))
    .unwrap_or(std::ptr::null_mut())
}

unsafe extern "C" fn archive_credentials_free<T: AeronArchiveCredentials>(
    credentials: *mut aeron_archive_encoded_credentials_t,
    clientd: *mut std::os::raw::c_void,
) {
    // C also passes null, when the supplier gave no credentials. No buffer matches it
    // SAFETY: the context retains the Handler through this cleanup callback.
    let mut state = unsafe { Handler::<ArchiveCredentialsState<T>>::lock_raw(clientd) };
    if let Some(index) = state
        .allocations
        .iter()
        .position(|buffer| std::ptr::eq(&buffer.native, credentials))
    {
        state.allocations.swap_remove(index);
    }
}

impl AeronArchiveContext {
    /// Copy binary credentials for subsequent archive connections.
    ///
    /// ```
    /// #![forbid(unsafe_code)]
    /// use ergo_aeron::{AeronArchiveContext, AeronCError};
    /// fn archive_context(credentials: &[u8]) -> Result<AeronArchiveContext, AeronCError> {
    ///     let mut context = AeronArchiveContext::new()?;
    ///     context.set_credentials(credentials);
    ///     Ok(context)
    /// }
    /// ```
    ///
    /// Changing this context does not change credentials already copied into a connection.
    pub fn set_credentials(&mut self, credentials: &[u8]) {
        self.set_credentials_supplier_handler(StaticArchiveCredentials(credentials.to_vec()));
    }

    /// Set a credentials supplier for initial authentication and challenge responses.
    ///
    /// ergo-aeron releases the supplier after its last context or connection drops.
    /// Existing connections keep their supplier when this context replaces it.
    pub fn set_credentials_supplier_handler<T: AeronArchiveCredentials>(&mut self, supplier: T) {
        let handler = Handler::new(ArchiveCredentialsState {
            supplier,
            allocations: Vec::new(),
        });
        // SAFETY: these callbacks use the registered Handler's type. The native
        // setter stores its pointer and cannot fail. The context retains the Handler
        // through cleanup and copies that ownership into each connection.
        unsafe {
            aeron_archive_context_set_credentials_supplier(
                self.get_inner(),
                Some(archive_credentials_encoded::<T>),
                Some(archive_credentials_challenge::<T>),
                Some(archive_credentials_free::<T>),
                handler.as_raw(),
            )
        };
        self.inner
            .owner()
            .replace_callback_dependency("archive_credentials", Some(handler));
    }

    /// Create a context whose blocking archive calls wait with `strategy`. [`Self::new`] keeps
    /// Aeron's default, [`NativeIdleStrategy::DEFAULT_BACKOFF`]. For your own strategy, pass a
    /// closure to [`Self::set_idle_strategy`].
    ///
    /// ```
    /// #![forbid(unsafe_code)]
    /// use ergo_aeron::{AeronArchiveContext, NativeIdleStrategy};
    ///
    /// let context = AeronArchiveContext::with_idle_strategy(NativeIdleStrategy::Yielding)?;
    /// # Ok::<(), ergo_aeron::AeronCError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As [`AeronContext::with_idle_strategy`].
    pub fn with_idle_strategy(strategy: NativeIdleStrategy) -> Result<Self, AeronCError> {
        let context = Self::new()?;
        let (name, arguments) = strategy.native_text();
        let arguments = arguments.as_ref().map_or(std::ptr::null(), |text| text.as_ptr());
        // SAFETY: both texts live through the load. C calls the function with its own state, which
        // the context keeps until every connection made from it has closed.
        unsafe {
            let loaded = LoadedIdleStrategy::load(name.as_ptr(), arguments)?;
            let result = aeron_archive_context_set_idle_strategy(context.get_inner(), Some(loaded.idle), loaded.state);
            AeronCError::check_status(result)?;
            context.inner.owner().add_dependency(loaded);
        }
        Ok(context)
    }
}

impl<S: ResourceStorage<aeron_archive_credentials_supplier_t>> AeronArchiveCredentialsSupplier<S> {
    /// Return the supplied credentials, or `None` if the supplier has none.
    #[inline]
    pub fn encoded_credentials(&self) -> Option<Ref<'_, AeronArchiveEncodedCredentials>> {
        let result = unsafe { aeron_archive_credentials_supplier_encoded_credentials(self.get_inner()) };
        #[cfg(feature = "log-c-bindings")]
        log::info!("archive credentials supplied: {}", !result.is_null());
        std::ptr::NonNull::new(result)
            .map(|ptr| unsafe { Ref::new(AeronArchiveEncodedCredentials::from_ptr(ptr.as_ptr())) })
    }

    /// Return credentials for the challenge, or `None` if the supplier has none.
    #[inline]
    pub fn on_challenge(
        &self,
        encoded_challenge: &AeronArchiveEncodedCredentials,
    ) -> Option<Ref<'_, AeronArchiveEncodedCredentials>> {
        let result =
            unsafe { aeron_archive_credentials_supplier_on_challenge(self.get_inner(), encoded_challenge.get_inner()) };
        #[cfg(feature = "log-c-bindings")]
        log::info!("archive challenge response supplied: {}", !result.is_null());
        std::ptr::NonNull::new(result)
            .map(|ptr| unsafe { Ref::new(AeronArchiveEncodedCredentials::from_ptr(ptr.as_ptr())) })
    }
}

impl<'a, S: ResourceStorage<aeron_archive_credentials_supplier_t>> Ref<'a, AeronArchiveCredentialsSupplier<S>> {
    /// Return the supplied credentials, or `None` if the supplier has none.
    #[inline]
    pub fn encoded_credentials(&self) -> Option<Ref<'a, AeronArchiveEncodedCredentials>> {
        self.value.encoded_credentials().map(|view| Ref::new(view.value))
    }
}

impl<S: ResourceStorage<aeron_archive_context_t>> AeronArchiveContext<S> {
    /// Attach a client that Rust continues to own. Aeron Archive must not close it.
    ///
    /// The context keeps the client open and lets go of the one it had before. A connection keeps
    /// the client that it was made with. Do not use a [`Self::get_aeron`] view from before this call.
    // Rust always owns the client, so there is nothing to choose. C reads the directory only to create
    // a client of its own, and a connection takes yours
    #[doc(alias = "aeron_archive_context_set_owns_aeron_client")]
    #[doc(alias = "aeron_archive_context_set_aeron_directory_name")]
    pub fn set_aeron(&self, aeron: &Aeron) -> Result<i32, AeronCError> {
        if self.get_owns_aeron_client() {
            return Err(AeronCError::with_message(
                -1,
                "archive context already owns a native client",
            ));
        }
        let Some(owner) = self.inner.as_owned() else {
            return Err(AeronCError::with_message(
                -1,
                "archive context requires owning heap storage",
            ));
        };
        let Some(client_owner) = aeron.inner.as_owned() else {
            return Err(AeronCError::with_message(-1, "client requires owning heap storage"));
        };
        let result = unsafe { aeron_archive_context_set_aeron(self.get_inner(), aeron.get_inner()) };
        if result < 0 {
            return Err(AeronCError::from_status(result));
        }
        owner.replace_callback_dependency("archive_context_client", Some(client_owner.clone()));
        Ok(result)
    }

    /// Require a Rust-owned client before C can copy this context. Otherwise C
    /// can create and later free a client still referenced by the original context.
    pub(crate) fn retained_aeron(&self) -> Result<Aeron, AeronCError> {
        // SAFETY: the handle keeps the context live.
        let pointer = unsafe { aeron_archive_context_get_aeron(self.get_inner()) };
        let client = self
            .inner
            .get_handle_dependency_matching::<Aeron>(pointer)
            .ok_or_else(|| {
                AeronCError::with_message(
                    -1,
                    "set a Rust-owned Aeron client on the archive context before connecting",
                )
            })?;
        if self.get_owns_aeron_client() {
            return Err(AeronCError::with_message(-1, "archive context must not own the native client"));
        }
        Ok(client)
    }
}

impl AeronArchiveContext {
    /// Set your own idle strategy, which archive calls run while they wait. `None` goes back to
    /// Aeron's backoff strategy. For another of Aeron's own, use [`Self::with_idle_strategy`].
    ///
    /// A connection keeps the strategy that the context had when it started to connect. Returns the
    /// [`SharedHandler`], which gives access to the strategy's state. The context keeps the strategy
    /// alive, so you can drop the handler. Do not call this from the strategy it replaces, because
    /// that frees the running strategy.
    ///
    /// # Errors
    ///
    /// Aeron refused the strategy, which 1.54.4 never does.
    pub fn set_idle_strategy<T: AeronIdleStrategyFuncCallback + 'static>(
        &self,
        idle_strategy: Option<T>,
    ) -> Result<Option<SharedHandler<T>>, AeronCError> {
        let owner = self.inner.owner();
        let handler = idle_strategy.map(SharedHandler::new_shared);
        let (function, state): (aeron_idle_strategy_func_t, _) = match &handler {
            Some(handler) => (
                Some(aeron_idle_strategy_func_t_callback::<T, SharedCallback>),
                handler.as_raw(),
            ),
            None => (None, std::ptr::null_mut()),
        };
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_archive_context_set_idle_strategy(state = {state:?})");
        let context = self.get_inner();
        // SAFETY: the context is live and used from this thread only. It keeps the handler, whose
        // type matches the callback, until it closes or replaces it.
        let result = unsafe {
            if let (true, Some(idle)) = ((*context).owns_idle_strategy, (*context).idle_strategy_func) {
                // C allocated the backoff strategy's state, and would free the handler's in its place
                // when the context closes. Connections still use the old state, so keep it until then.
                (*context).owns_idle_strategy = false;
                let state = (*context).idle_strategy_state;
                owner.add_dependency(LoadedIdleStrategy { idle, state });
            }
            aeron_archive_context_set_idle_strategy(context, function, state)
        };
        #[cfg(feature = "log-c-bindings")]
        log::info!("  -> {result}");
        if result < 0 {
            return Err(AeronCError::from_status(result));
        }
        self.load_missing_idle_strategy()?;
        owner.replace_callback_dependency("aeron_archive_context_set_idle_strategy", handler.clone());
        Ok(handler)
    }

    /// Gives the context Aeron's default strategy if it has none. C does the same when a connection
    /// starts, but an [`AeronArchiveProxy`] of this context runs the strategy without a check.
    fn load_missing_idle_strategy(&self) -> Result<(), AeronCError> {
        // SAFETY: the context is live and used from this thread only. C fills in the state, and frees
        // it when the context closes.
        unsafe {
            let context = &mut *self.get_inner();
            if context.idle_strategy_func.is_none() {
                context.idle_strategy_func = aeron_idle_strategy_load(
                    c"backoff".as_ptr(),
                    &mut context.idle_strategy_state,
                    c"AERON_ARCHIVE_IDLE_STRATEGY".as_ptr(),
                    std::ptr::null(),
                );
                if context.idle_strategy_func.is_none() {
                    return Err(AeronCError::from_status(-1));
                }
                context.owns_idle_strategy = true;
            }
        }
        Ok(())
    }
}

impl<S: ResourceStorage<aeron_archive_persistent_subscription_context_t>> AeronArchivePersistentSubscriptionContext<S> {
    /// Set the client. The context keeps it, and any client it replaces, until the context
    /// closes, because C closes counters it made on either.
    pub fn set_aeron(&self, aeron: &Aeron) -> Result<i32, AeronCError> {
        let Some(owner) = self.inner.as_owned() else {
            return Err(AeronCError::with_message(
                -1,
                "persistent subscription context requires owning storage",
            ));
        };
        let client_owner = aeron
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "client requires owning storage"))?;
        let result =
            unsafe { aeron_archive_persistent_subscription_context_set_aeron(self.get_inner(), aeron.get_inner()) };
        if result < 0 {
            return Err(AeronCError::from_status(result));
        }
        owner.prepend_dependency(client_owner.clone());
        Ok(result)
    }

    /// Copy the Archive configuration for this subscription. The copy keeps the
    /// source context and the callbacks installed at the time of the copy alive.
    /// A copy that this replaces stays alive until this context closes, because an open
    /// subscription still reads it.
    pub fn set_archive_context(&self, context: &AeronArchiveContext) -> Result<i32, AeronCError> {
        let Some(owner) = self.inner.as_owned() else {
            return Err(AeronCError::with_message(
                -1,
                "persistent subscription context requires owning storage",
            ));
        };
        let context_owner = context
            .inner
            .as_owned()
            .ok_or_else(|| AeronCError::with_message(-1, "archive context requires owning storage"))?;
        let copy = ResourceRef::new(ManagedCResource::<aeron_archive_context_t>::new(
            |copy| unsafe {
                let source = context.get_inner();
                let result = aeron_archive_context_duplicate(copy, source);
                if result >= 0 {
                    // The duplicate must not close the source's native client.
                    if (*source).owns_aeron_client {
                        (**copy).owns_aeron_client = false;
                        (**copy).aeron = std::ptr::null_mut();
                    }
                    // Aeron will allocate fresh state when it concludes the copy.
                    if (*source).owns_idle_strategy {
                        (**copy).idle_strategy_func = None;
                        (**copy).idle_strategy_state = std::ptr::null_mut();
                    }
                }
                result
            },
            Some(Box::new(|copy| unsafe { aeron_archive_context_close(*copy) })),
            false,
        )?);
        copy.add_handle_dependency(context);
        copy.copy_dependencies_from(context_owner);
        let result =
            unsafe { aeron_archive_persistent_subscription_context_set_archive_context(self.get_inner(), copy.get()) };
        if result < 0 {
            return Err(AeronCError::from_status(result));
        }
        owner.prepend_dependency(copy);
        Ok(result)
    }
}

impl AeronArchiveProxy {
    #[doc(alias = "aeron_archive_proxy_create")]
    #[inline]
    pub fn new(
        ctx: &AeronArchiveContext,
        exclusive_publication: &AeronExclusivePublication,
        retry_attempts: std::ffi::c_int,
    ) -> Result<Self, AeronCError> {
        ctx.load_missing_idle_strategy()?;
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_archive_proxy_create(retry_attempts = {retry_attempts})");
        let (context, publication) = (ctx.get_inner(), exclusive_publication.get_inner());
        let resource = ManagedCResource::<aeron_archive_proxy_t>::new(
            // SAFETY: the context and the publication are live, and the proxy keeps them open below.
            move |proxy| unsafe { aeron_archive_proxy_create(proxy, context, publication, retry_attempts) },
            // SAFETY: this runs once, for a live proxy.
            Some(Box::new(|proxy| unsafe {
                // C also closes a publication that is still attached. Rust owns it separately
                (**proxy).exclusive_publication = std::ptr::null_mut();
                aeron_archive_proxy_delete(*proxy)
            })),
            false,
        )?;
        let proxy = Self { inner: CResource::new(ResourceRef::new(resource)) };
        proxy
            .inner
            .add_handle_dependency(&AeronArchiveContext::from_resource(ctx.resource().clone()));
        proxy.inner.add_handle_dependency(exclusive_publication);
        Ok(proxy)
    }

    /// Release this proxy. Other owning clones keep its native allocation alive.
    pub fn delete(self) -> Result<(), AeronCError> {
        let result = self.inner.close_resource_deferred_if_shared();
        drop(self);
        result
    }
}

impl AeronArchiveAsyncConnect {
    #[doc(alias = "aeron_archive_async_connect")]
    #[inline]
    pub(crate) fn new(ctx: &AeronArchiveContext) -> Result<Self, AeronCError> {
        unsafe extern "C" {
            // Aeron 1.54.4 declares it only in an internal header. Aeron 1.55 makes
            // `aeron_archive_async_connect_close` public: use it then.
            fn aeron_archive_async_connect_delete(
                async_: *mut aeron_archive_async_connect_t,
            ) -> std::ffi::c_int;
        }
        // Keeps the client open during the call
        let _client = ctx.retained_aeron()?;
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_archive_async_connect()");
        let context = ctx.get_inner();
        let resource = ManagedCResource::<aeron_archive_async_connect_t>::new(
            // SAFETY: the context is live, and C copies it.
            move |connect| unsafe { aeron_archive_async_connect(connect, context) },
            // SAFETY: this runs once, for a request that no poll has consumed.
            Some(Box::new(|connect| unsafe { aeron_archive_async_connect_delete(*connect) })),
            false,
        )?;
        let connect = Self { inner: CResource::new(ResourceRef::new(resource)) };
        connect.inner.add_handle_dependency(ctx);
        // The connection copies the context's callbacks, so it keeps them alive itself
        connect.inner.copy_dependencies_from(&ctx.inner);
        Ok(connect)
    }

    /// Releases this handle. Native cleanup, which frees an unfinished connect, waits for the
    /// last owning clone.
    // Aeron 1.55's public `aeron_archive_async_connect_close` makes the generator emit this
    // method; delete this one when pinning 1.55.
    pub fn close(self) -> Result<(), AeronCError> {
        let result = self.inner.close_resource_deferred_if_shared();
        drop(self);
        result
    }
}

impl AeronArchiveErrorCode {
    /// Maps a wire error code or a native Archive error code to its variant.
    ///
    /// Wire codes 0 through 16 map to native codes 200 through 216. Other values
    /// use [`Self::from_native_code`]. For `aeron_errcode()` and error handlers,
    /// use `from_native_code` to avoid confusing system errors with wire codes.
    pub const fn from_code(code: i32) -> Self {
        let last_wire_code = AERON_ARCHIVE_ERROR_CODE_INVALID_POSITION - AERON_ARCHIVE_ERROR_CODE_GENERIC;
        if code >= 0 && code <= last_wire_code {
            Self::from_native_code(code + AERON_ARCHIVE_ERROR_CODE_GENERIC)
        } else {
            Self::from_native_code(code)
        }
    }

    /// Resource-exhaustion codes. The operation can succeed later once capacity frees up
    /// (a replay/recording slot or storage). Everything else is a state/identity error:
    /// fix the request, don't retry it blindly.
    pub const fn is_resource_exhausted(&self) -> bool {
        matches!(self, Self::MaxReplays | Self::MaxRecordings | Self::StorageSpace)
    }
}

/// A typed archive control-session error: the [`AeronArchiveErrorCode`] plus the full
/// message from the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeronArchiveError {
    pub code: AeronArchiveErrorCode,
    /// Borrowed for messages from Rust checks, owned for text copied from native code
    pub message: std::borrow::Cow<'static, str>,
}

impl AeronArchiveError {
    /// Captures the current thread's native Archive error after a failed C call.
    ///
    /// Reads the error code before copying its message. `code` is the failed call's
    /// return value, used only when Aeron has not set a thread-local error code.
    /// Message contents never determine the error code.
    /// Allocates for the message so it survives later native calls and thread exit.
    #[cold]
    pub fn from_code(code: i32) -> Self {
        // SAFETY: Aeron returns the calling thread's integer error code.
        let native_code = unsafe { aeron_errcode() };
        Self {
            code: AeronArchiveErrorCode::from_native_code(if native_code == 0 { code } else { native_code }),
            message: Aeron::errmsg_owned().into(),
        }
    }

    /// The error of a failed listing. When the Archive refused it, C keeps the Archive's own number,
    /// 0 to 16, as the error code. [`AeronArchiveErrorCode::from_code`] maps that number and leaves
    /// every other code, such as a timeout, as it is.
    #[cold]
    pub(crate) fn from_answer_number() -> Self {
        // SAFETY: Aeron returns the calling thread's integer error code.
        let number = unsafe { aeron_errcode() };
        Self {
            code: AeronArchiveErrorCode::from_code(number),
            message: Aeron::errmsg_owned().into(),
        }
    }

    /// A Rust check rejected the call before C ran, so there is no native error to read.
    /// Generated Archive methods reach this through their `AeronCError` token substitution
    #[cold]
    #[allow(dead_code)]
    pub(crate) fn with_message(code: i32, message: &'static str) -> Self {
        Self {
            code: AeronArchiveErrorCode::from_native_code(code),
            message: message.into(),
        }
    }
}

/// Preserves the native code and captured message when using `?` in code that
/// returns [`AeronCError`]. Use [`AeronArchiveErrorCode::from_native_code`] to
/// recover the Archive variant from its code.
impl From<AeronArchiveError> for AeronCError {
    fn from(err: AeronArchiveError) -> Self {
        let code = err.code.as_native_code();
        AeronCError::native(code, code, err.message)
    }
}

impl std::fmt::Display for AeronArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "archive error {:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for AeronArchiveError {}

impl<S: ResourceStorage<aeron_counters_reader_t>> AeronCountersReader<S> {
    /// Copies the source identity into `destination`, including a trailing NUL if nonempty.
    /// Returns the number of bytes copied, excluding that terminator.
    pub fn aeron_archive_recording_pos_get_source_identity(
        &self,
        counter_id: i32,
        destination: &mut [u8],
    ) -> Result<usize, AeronCError> {
        // len_p is an in/out capacity, not an output-only primitive.
        let mut length = destination.len();
        let result = unsafe {
            aeron_archive_recording_pos_get_source_identity(
                self.get_inner(),
                counter_id,
                destination.as_mut_ptr().cast(),
                &mut length,
            )
        };
        if result < 0 {
            // A loop that asks about a counter that is not there yet must not allocate
            return Err(AeronCError::cause_of(result));
        }
        Ok(length)
    }
}

impl AeronArchivePersistentSubscription {
    /// Returns the context address for native interoperation. The subscription owns the
    /// context and closing it invalidates the pointer.
    pub fn get_persistent_subscription_context(&self) -> *mut aeron_archive_persistent_subscription_context_t {
        unsafe { aeron_archive_persistent_subscription_get_persistent_subscription_context(self.get_inner()) }
    }

    // `get_and_own_persistent_subscription_context` is intentionally omitted: `build`
    // already moves the context into Rust ownership, so a second transfer would double free

    /// The error code of a failed subscription, or `None` while it has not failed. Copies the
    /// failure message into `message`, reusing its capacity
    pub fn failure_reason(&self, message: &mut String) -> Option<i32> {
        let mut code = 0;
        let mut text = std::ptr::null();
        if !unsafe { aeron_archive_persistent_subscription_failure_reason(self.get_inner(), &mut code, &mut text) } {
            return None;
        }
        message.clear();
        if !text.is_null() {
            // The message lives in the subscription and is copied before any other call
            message.push_str(&unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy());
        }
        if code == 0 && message.is_empty() {
            message.push_str(LIVE_PAST_RECORDING.1);
            code = LIVE_PAST_RECORDING.0;
        }
        Some(code)
    }
}

/// The reason for a failed persistent subscription when C stores none (code 0 and no text). That
/// happens when the recording stopped and the live stream went on. C tells only the listener, with
/// `EINVAL`.
const LIVE_PAST_RECORDING: (i32, &str) = (22, "the live stream went past the end of the recording");

/// Closes a replay merge, also when its driver has died.
///
/// C asks the driver to remove the replay destination and waits for the answer. When none comes, C
/// returns an error and keeps the merge. Once the client has closed, C frees the merge without
/// asking the driver.
///
/// # Safety
/// `merge` and `archive` must be open, and `merge` must have been made with `archive`. Do not use
/// `merge` after this returns 0.
unsafe fn close_replay_merge(
    merge: *mut aeron_archive_replay_merge_t,
    archive: *mut aeron_archive_t,
) -> ::std::os::raw::c_int {
    // SAFETY: the caller keeps the archive open, which keeps its context and its client open. C keeps
    // the merge after a failed close.
    unsafe {
        let image = aeron_archive_replay_merge_image(merge);
        let context = aeron_archive_get_archive_context(archive);
        let client = aeron_archive_context_get_aeron(context);
        let mut result = aeron_archive_replay_merge_close(merge);
        if result < 0 && aeron_errcode() == AeronErrorType::ClientErrorDriverTimeout.code() {
            // The driver did not answer. If it is dead, the client notices within its driver timeout
            // and one keepalive interval, and closes. A client still open after that has a live driver.
            let options = aeron_context(client);
            let limit = std::time::Duration::from_millis(aeron_context_get_driver_timeout_ms(options))
                .saturating_add(std::time::Duration::from_nanos(aeron_context_get_keepalive_interval_ns(options)));
            let started = std::time::Instant::now();
            while !aeron_is_closed(client) && started.elapsed() < limit {
                // Runs the conductor of an agent-invoker client. Its error shows as a closed client
                aeron_archive_context_invoke_aeron_client(context);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            result = aeron_archive_replay_merge_close(merge);
        }
        if result < 0 && aeron_is_closed(client) {
            // The client closed during the last call
            result = aeron_archive_replay_merge_close(merge);
        }
        // Aeron 1.54.4 keeps the image that the merge retained, and so its log buffer. Remove only
        // this release with the first Aeron that has aeron#2314 (see BUILD.md)
        if result == 0 && !image.is_null() {
            aeron_image_release(image);
        }
        result
    }
}

/// The native merge owns both handles. Every clone also carries the exclusive
/// subscription borrow, including during native cleanup.
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct ReplayMergeStorage<'a> {
    owner: CResource<aeron_archive_replay_merge_t>,
    subscription: std::marker::PhantomData<&'a mut AeronSubscription>,
}

impl resource_sealed::Storage for ReplayMergeStorage<'_> {}

impl ResourceStorage<aeron_archive_replay_merge_t> for ReplayMergeStorage<'_> {
    #[inline(always)]
    fn get(&self) -> *mut aeron_archive_replay_merge_t {
        self.owner.get()
    }

    fn as_owned(&self) -> Option<&ResourceRef<ManagedCResource<aeron_archive_replay_merge_t>>> {
        self.owner.as_owned()
    }
}

// Drop checking must keep the subscription borrowed until the C close, even if
// the last poll precedes the end of the merge's scope.
impl Drop for ReplayMergeStorage<'_> {
    fn drop(&mut self) {}
}

impl<'a> AeronArchiveReplayMerge<ReplayMergeStorage<'a>> {
    /// Create a replay merge that moves `subscription` from a replay of `recording_id` onto
    /// the live stream. `subscription` must be a manual-control multi-destination subscription
    ///
    /// The merge takes the archive client because it reads the archive's control responses
    /// until it finishes. Any other request on that archive meanwhile can take a response the
    /// merge is waiting for and stall it until `progress_timeout`. Pass
    /// `archive.clone()` only if you need the archive afterwards, and leave it unused until
    /// the merge is dropped. The merge also drops recording signals that arrive on it
    ///
    /// A poll fails when the merge makes no progress for `progress_timeout`. That does not end every merge. Set your own deadlines too: see
    /// [When a merge never ends](Self#when-a-merge-never-ends)
    ///
    /// The merge borrows the subscription exclusively. Drop the merge and its clones
    /// before polling the live subscription directly.
    ///
    /// Cost: dropping an unfinished merge blocks until the driver has removed the replay destination.
    /// If the driver has died, it blocks until the client notices, for at most the driver timeout
    /// plus the keepalive interval (10.5 s by default). A driver that is alive but does not answer
    /// can hold it for a few driver timeouts.
    pub fn new(
        subscription: &'a mut AeronSubscription,
        archive: AeronArchive,
        replay_channel: &std::ffi::CStr,
        replay_destination: &std::ffi::CStr,
        live_destination: &std::ffi::CStr,
        recording_id: i64,
        start_position: i64,
        progress_timeout: std::time::Duration,
    ) -> Result<Self, AeronCError> {
        Self::new_at(
            subscription,
            archive,
            replay_channel,
            replay_destination,
            live_destination,
            recording_id,
            start_position,
            ReplayMergeClock {
                now_epoch_ms: Aeron::epoch_clock(),
                progress_timeout_ms: duration_to_millis(progress_timeout) as i64,
            },
        )
    }

    /// [`Self::new`] with the clock reading and timeout that Aeron takes, in milliseconds.
    #[doc(alias = "aeron_archive_replay_merge_init")]
    #[allow(clippy::too_many_arguments)]
    pub fn new_at(
        subscription: &'a mut AeronSubscription,
        archive: AeronArchive,
        replay_channel: &std::ffi::CStr,
        replay_destination: &std::ffi::CStr,
        live_destination: &std::ffi::CStr,
        recording_id: i64,
        start_position: i64,
        clock: ReplayMergeClock,
    ) -> Result<Self, AeronCError> {
        #[cfg(feature = "log-c-bindings")]
        log::info!("aeron_archive_replay_merge_init(recording_id = {recording_id}, start_position = {start_position})");
        let (native_subscription, native_archive) = (subscription.get_inner(), archive.get_inner());
        let resource = ManagedCResource::<aeron_archive_replay_merge_t>::new(
            // SAFETY: the subscription and the archive are live, and the merge keeps them open below. C
            // copies the texts.
            |merge| unsafe {
                aeron_archive_replay_merge_init(
                    merge,
                    native_subscription,
                    native_archive,
                    replay_channel.as_ptr(),
                    replay_destination.as_ptr(),
                    live_destination.as_ptr(),
                    recording_id,
                    start_position,
                    clock.now_epoch_ms,
                    clock.progress_timeout_ms,
                )
            },
            // SAFETY: this runs once, for a live merge, while its archive is open.
            Some(Box::new(move |merge| unsafe { close_replay_merge(*merge, native_archive) })),
            false,
        )?;
        let owner = CResource::new(ResourceRef::new(resource));
        owner.add_handle_dependency(&*subscription);
        owner.add_handle_dependency(&archive);
        Ok(Self {
            inner: ReplayMergeStorage {
                owner,
                subscription: std::marker::PhantomData,
            },
        })
    }
}

impl<S: ResourceStorage<aeron_archive_replay_merge_t>> AeronArchiveReplayMerge<S> {
    /// The error of a failed `do_work` or poll. When the Archive refused a request, the code is the
    /// Archive's, as for a direct request. C leaves the number in the Archive's answer there, which
    /// reads as a system error. The merge's response poller still holds the answer, so it tells the two
    /// apart
    #[cold]
    fn answer_error(&self, status: i32) -> AeronCError {
        let error = AeronCError::from_status(status);
        let (Some(number), Some(archive)) = (error.native_code(), self.inner.get_handle_dependency::<AeronArchive>())
        else {
            return error;
        };
        let answer = archive.control_response_poller();
        let refused = answer.is_code_error()
            && answer.control_session_id() == archive.control_session_id()
            && answer.relevant_id() == i64::from(number);
        if !refused {
            return error;
        }
        let code = AeronArchiveErrorCode::from_code(number);
        let message = error.message().unwrap_or_default().to_owned().into();
        AeronArchiveError { code, message }.into()
    }
}

/// The two times of [`AeronArchiveReplayMerge::new_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayMergeClock {
    /// The time now, from [`Aeron::epoch_clock`]. The timeout runs from here
    pub now_epoch_ms: i64,
    /// How long the merge can go without progress before a poll fails
    pub progress_timeout_ms: i64,
}

/// How far a replay runs. The native `length` field packs this into one number, where
/// `-1` follows a live recording and `-2` stops at the recorded position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplayLimit {
    /// Replay up to the position recorded when the Archive handles the request, then end
    /// the replay. A finished recording replays whole. An empty recording is rejected with
    /// `AeronArchiveErrorCode::EmptyRecording`. The default, because a replay that must
    /// finish (recovery, copying, snapshots) cannot hang on a recording that is still open.
    #[default]
    Available,
    /// Replay what is recorded, then keep delivering what the recording appends. The replay
    /// ends when the recording stops or the caller stops it. An open empty recording waits for
    /// its first message; a stopped empty one ends at once.
    FollowLive,
    /// Replay this many bytes from the start position. Must be positive: a zero-length replay
    /// of a recording with data never advances or ends. The Archive may run past it to finish
    /// the frame that crosses the limit.
    Bytes(i64),
}

impl ReplayLimit {
    const fn native_length(self) -> i64 {
        match self {
            Self::Available => -2,
            Self::FollowLive => -1,
            Self::Bytes(length) => length,
        }
    }
}

/// Fluent builder for [`AeronArchiveReplayParams`], starting from aeron's defaults (replay
/// from the recording start, the context-default file IO length, no bounding counter) except
/// the limit, which is [`ReplayLimit::Available`] rather than the native follow-live default.
#[derive(Debug, Clone)]
pub struct AeronArchiveReplayParamsBuilder {
    bounding_limit_counter_id: i32,
    file_io_max_length: i32,
    position: i64,
    limit: ReplayLimit,
    replay_token: i64,
    subscription_registration_id: i64,
}

impl AeronArchiveReplayParams {
    /// Its replay stops at what is recorded. `AeronArchiveReplayParams::default()` follows a
    /// recording that is still being made.
    pub const fn builder() -> AeronArchiveReplayParamsBuilder {
        AeronArchiveReplayParamsBuilder {
            bounding_limit_counter_id: AERON_NULL_COUNTER_ID,
            file_io_max_length: AERON_NULL_VALUE as i32,
            position: AERON_NULL_VALUE,
            limit: ReplayLimit::Available,
            replay_token: AERON_NULL_VALUE,
            subscription_registration_id: AERON_NULL_VALUE,
        }
    }
}

impl AeronArchiveReplayParamsBuilder {
    /// Start the replay from this position (default: the recording's start).
    pub const fn position(mut self, position: i64) -> Self {
        self.position = position;
        self
    }

    /// How far the replay runs (default: [`ReplayLimit::Available`]).
    pub const fn limit(mut self, limit: ReplayLimit) -> Self {
        self.limit = limit;
        self
    }

    /// Bound the replay by this counter (triggers a bounded replay request).
    pub const fn bounded_by(mut self, counter_id: i32) -> Self {
        self.bounding_limit_counter_id = counter_id;
        self
    }

    /// Maximum size of an archive file IO operation during the replay.
    pub const fn file_io_max_length(mut self, length: i32) -> Self {
        self.file_io_max_length = length;
        self
    }

    /// Token for replays where the initiating image did not create the archive session.
    pub const fn replay_token(mut self, token: i64) -> Self {
        self.replay_token = token;
        self
    }

    /// Subscription registration id for response-channel replays on an existing channel.
    pub const fn subscription_registration_id(mut self, registration_id: i64) -> Self {
        self.subscription_registration_id = registration_id;
        self
    }

    /// # Errors
    ///
    /// A [`ReplayLimit::Bytes`] length is zero or negative, or Aeron rejects the params.
    pub fn build(self) -> Result<AeronArchiveReplayParams, AeronCError> {
        if matches!(self.limit, ReplayLimit::Bytes(length) if length <= 0) {
            return Err(AeronCError::with_message(-1, "a replay length in bytes must be positive"));
        }
        AeronArchiveReplayParams::new(
            self.bounding_limit_counter_id,
            self.file_io_max_length,
            self.position,
            self.limit.native_length(),
            self.replay_token,
            self.subscription_registration_id,
        )
    }
}

impl AeronArchiveEncodedCredentials {
    /// A copy of `data`, which can be any bytes.
    ///
    /// # Errors
    ///
    /// `data` is longer than `u32::MAX`.
    pub fn new(data: &[u8]) -> Result<Self, AeronCError> {
        let length =
            u32::try_from(data.len()).map_err(|_| AeronCError::with_message(-1, "the credentials are too long"))?;
        let data: Box<[u8]> = data.into();
        let credentials = Self::new_zeroed_on_heap();
        // SAFETY: this is the only handle. The buffer does not move, and the handle's owner keeps it.
        unsafe {
            let native = credentials.get_inner_mut();
            native.data = data.as_ptr().cast();
            native.length = length;
        }
        credentials.inner.owner().add_dependency(data);
        Ok(credentials)
    }
}

impl<S: ResourceStorage<aeron_archive_encoded_credentials_t>> AeronArchiveEncodedCredentials<S> {
    /// The bytes of the credentials.
    #[inline]
    #[must_use]
    pub fn data(&self) -> &[u8] {
        let native = self.get_inner_ref();
        if native.data.is_null() {
            return &[];
        }
        // SAFETY: `length` counts the bytes at `data`, which live as long as this handle.
        unsafe { std::slice::from_raw_parts(native.data.cast(), native.length as usize) }
    }
}

/// Fluent builder for [`AeronArchiveReplicationParams`], starting from aeron's defaults:
/// replicate into a **new** recording at the destination, no live merge, the context's
/// default replication channel, and no credentials.
#[derive(Debug, Clone, Default)]
pub struct AeronArchiveReplicationParamsBuilder {
    stop_position: Option<i64>,
    dst_recording_id: Option<i64>,
    live_destination: Option<String>,
    replication_channel: Option<String>,
    src_response_channel: Option<String>,
    channel_tag_id: Option<i64>,
    subscription_tag_id: Option<i64>,
    file_io_max_length: Option<i32>,
    replication_session_id: Option<i32>,
    encoded_credentials: Option<RedactedBytes>,
}

/// Keeps a secret out of derived `Debug` output.
#[derive(Clone)]
struct RedactedBytes(Vec<u8>);

impl std::fmt::Debug for RedactedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl AeronArchiveReplicationParams {
    pub fn builder() -> AeronArchiveReplicationParamsBuilder {
        AeronArchiveReplicationParamsBuilder::default()
    }
}

impl AeronArchiveReplicationParamsBuilder {
    /// Stop the replication at this position (default: continuous until synced).
    pub fn stop_position(mut self, position: i64) -> Self {
        self.stop_position = Some(position);
        self
    }

    /// Extend this existing recording at the destination (default: create a new one).
    pub fn extend_recording(mut self, dst_recording_id: i64) -> Self {
        self.dst_recording_id = Some(dst_recording_id);
        self
    }

    /// Merge to this live destination once caught up (default: no merge).
    pub fn live_destination(mut self, destination: &str) -> Self {
        self.live_destination = Some(destination.to_string());
        self
    }

    /// Channel to replicate over (default: the context's replication channel).
    pub fn replication_channel(mut self, channel: &str) -> Self {
        self.replication_channel = Some(channel.to_string());
        self
    }

    /// Source archive response channel when replicating over response channels.
    pub fn src_response_channel(mut self, channel: &str) -> Self {
        self.src_response_channel = Some(channel.to_string());
        self
    }

    /// Tag for the destination archive's replication subscription channel.
    pub fn channel_tag_id(mut self, tag: i64) -> Self {
        self.channel_tag_id = Some(tag);
        self
    }

    /// Subscription tag for the destination archive's replication subscription.
    pub fn subscription_tag_id(mut self, tag: i64) -> Self {
        self.subscription_tag_id = Some(tag);
        self
    }

    /// Maximum size of a file IO operation during the replay driving the replication.
    pub fn file_io_max_length(mut self, length: i32) -> Self {
        self.file_io_max_length = Some(length);
        self
    }

    /// Session id for the replicated recording (default: keep the source's session id).
    pub fn replication_session_id(mut self, session_id: i32) -> Self {
        self.replication_session_id = Some(session_id);
        self
    }

    /// Credentials passed to the source archive (simple authentication only). They can be any bytes.
    pub fn encoded_credentials(mut self, credentials: &[u8]) -> Self {
        self.encoded_credentials = Some(RedactedBytes(credentials.to_vec()));
        self
    }

    /// The params, which own copies of the channels and credentials.
    ///
    /// # Errors
    ///
    /// A channel contains a NUL byte.
    pub fn build(self) -> Result<AeronArchiveReplicationParams, AeronCError> {
        let c_string = |value: Option<String>| {
            std::ffi::CString::new(value.unwrap_or_default()).map_err(|_| nul_in_text())
        };
        let live_destination = c_string(self.live_destination)?;
        let replication_channel = c_string(self.replication_channel)?;
        let src_response_channel = c_string(self.src_response_channel)?;
        // `new` copies its strings and keeps `credentials` open, so the params and their
        // clones keep every native pointer valid
        let bytes = self.encoded_credentials.as_ref().map_or(&[][..], |bytes| &bytes.0);
        let credentials = AeronArchiveEncodedCredentials::new(bytes)?;
        let params = AeronArchiveReplicationParams::new(
            self.stop_position.unwrap_or(AERON_NULL_VALUE),
            self.dst_recording_id.unwrap_or(AERON_NULL_VALUE),
            &live_destination,
            &replication_channel,
            &src_response_channel,
            self.channel_tag_id.unwrap_or(AERON_NULL_VALUE),
            self.subscription_tag_id.unwrap_or(AERON_NULL_VALUE),
            self.file_io_max_length.unwrap_or(AERON_NULL_VALUE as i32),
            self.replication_session_id.unwrap_or(AERON_NULL_VALUE as i32),
            &credentials,
        )?;
        if self.encoded_credentials.is_none() {
            // SAFETY: nothing else has the new params, and null is C's value for no credentials.
            unsafe { params.get_inner_mut() }.encoded_credentials = std::ptr::null_mut();
        }
        Ok(params)
    }
}

/// Borrow the context for as long as this retained handle is alive.
///
/// ```compile_fail,E0505
/// # use ergo_aeron::RetainedArchiveContext;
/// fn use_after_drop(handle: RetainedArchiveContext) {
///     let context = handle.as_ref();
///     drop(handle);
///     context.get_control_request_stream_id();
/// }
/// ```
///
/// ```compile_fail,E0505
/// # use ergo_aeron::RetainedArchiveContext;
/// fn nested_ref_after_drop(handle: RetainedArchiveContext) {
///     let client = handle.as_ref().get_aeron().unwrap();
///     drop(handle);
///     client.is_closed();
/// }
/// ```
/// A connected archive context kept alive by its native archive owner.
pub type RetainedArchiveContext =
    OwnedWithReference<ResourceRef<ManagedCResource<aeron_archive_t>>, AeronArchiveContext>;

impl AeronArchive {
    /// Keep the archive's context alive after the original archive handle is
    /// dropped or closed. Cloning this handle also keeps the archive alive.
    /// Ordinary `get_archive_context()` borrows the archive without cloning it.
    ///
    /// ```no_run
    /// # use ergo_aeron::*;
    /// # fn example(archive: AeronArchive) -> Result<(), AeronCError> {
    /// let context = archive.retain_archive_context()?;
    /// archive.close()?;
    /// let _stream_id = context.as_ref().get_control_request_stream_id();
    /// # Ok(()) }
    /// ```
    pub fn retain_archive_context(&self) -> Result<RetainedArchiveContext, AeronCError> {
        let Some(archive_owner) = self.inner.as_owned() else {
            return Err(AeronCError::with_message(
                -1,
                "archive requires owning, live heap storage",
            ));
        };
        // SAFETY: a connected archive owns its context. Its shared Rust owner
        // defers close until this handle and all its clones have dropped.
        Ok(unsafe { OwnedWithReference::new(archive_owner.clone(), (*archive_owner.get()).ctx) })
    }

    /// Connect to an Aeron Archive in one call: context wiring, async connect, and a
    /// bounded blocking poll.
    ///
    /// Blocks the thread until the Archive answers. Call it at start-up. In a loop, build the
    /// [`AeronArchiveContext`] yourself, call [`AeronArchiveContext::async_connect`] and poll the
    /// result on each pass.
    ///
    /// It gives up after `timeout`, or after the message timeout if that is shorter, but not while the
    /// media driver answers its first request: only the driver timeout ends that wait. The message and
    /// driver timeouts are 10 seconds by default. To wait longer for an Archive that is starting, build
    /// the context yourself and call [`AeronArchiveContext::set_message_timeout`].
    ///
    /// To tune error handlers, credentials, recording-signal consumers or
    /// message timeouts, build the [`AeronArchiveContext`] yourself and use
    /// [`AeronArchiveContext::connect`]. The context used here is retrievable afterwards via
    /// [`Self::get_archive_context`].
    pub fn connect(
        aeron: &Aeron,
        control_request_channel: &str,
        control_response_channel: &str,
        recording_events_channel: Option<&str>,
        timeout: std::time::Duration,
    ) -> Result<AeronArchive, AeronCError> {
        let ctx = AeronArchiveContext::new()?;
        ctx.set_aeron(aeron)?;
        ctx.set_control_request_channel(&control_request_channel.into_c_string())?;
        ctx.set_control_response_channel(&control_response_channel.into_c_string())?;
        if let Some(events) = recording_events_channel {
            ctx.set_recording_events_channel(&events.into_c_string())?;
        }
        ctx.connect(timeout)
    }
}

impl AeronArchive {
    /// Typed variant of [`Self::poll_for_error_response_as_string`]: polls the control
    /// response stream once and returns the archive error it carries, or `Ok(None)` when
    /// the stream is clean.
    ///
    /// Reads the numeric error code and full message from the native response poller.
    /// Returns an error response even when its message is empty.
    ///
    /// Do not call it, or any other request on this archive, while an `AeronArchiveReplayMerge`
    /// on it is in progress: the merge reads the same responses, and one taken here stalls it
    /// until its progress timeout. The merge reports archive errors itself, as `Err` from its
    /// poll.
    ///
    /// Cost: every call takes a mutex in Aeron C. It allocates only to return an error.
    pub fn poll_for_error(&self) -> Result<Option<AeronArchiveError>, AeronCError> {
        // Aeron still fills the response poller when no text buffer is requested.
        // Reading that result avoids a temporary buffer and message truncation.
        self.poll_for_error_response(&mut [])?;
        let poller = self.control_response_poller();
        if !poller.is_poll_complete()
            || !poller.is_control_response()
            || !poller.is_code_error()
            || poller.control_session_id() != self.control_session_id()
        {
            return Ok(None);
        }
        Ok(Some(AeronArchiveError {
            code: AeronArchiveErrorCode::from_code(poller.relevant_id() as i32),
            message: poller.error_message_owned().into(),
        }))
    }
}

impl<S: ResourceStorage<aeron_archive_recording_signal_t>> AeronArchiveRecordingSignal<S> {
    /// The signal, or `None` when the Archive sent none.
    #[inline]
    pub fn signal(&self) -> Option<RecordingSignal> {
        RecordingSignal::from_code(self.recording_signal_code())
    }
}

/// What happened to a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RecordingSignal {
    /// The Archive started to record
    Start,
    /// The recording stopped
    Stop,
    /// The Archive continues an existing recording
    Extend,
    /// The Archive started to copy a recording from another Archive
    Replicate,
    /// A copied recording joined its live stream
    Merge,
    /// A copied recording has reached the end of the source recording
    Sync,
    /// Data was deleted: the whole recording, or only old segments of a recording that goes on. The
    /// signal does not say which, so ask for the recording again, for example with
    /// [`AeronArchive::find_recording`]. It has no subscription ID and no position
    Delete,
    /// The Archive finished copying
    ReplicateEnd,
    /// A signal that this version does not name
    Unknown(i32),
}

impl RecordingSignal {
    /// The signal for Aeron's number, or `None` for Aeron's null value.
    pub fn from_code(code: i32) -> Option<Self> {
        use AeronArchiveClientRecordingSignal as Native;
        Some(match Native::try_from(code) {
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_START) => Self::Start,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_STOP) => Self::Stop,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_EXTEND) => Self::Extend,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE) => Self::Replicate,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_MERGE) => Self::Merge,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_SYNC) => Self::Sync,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_DELETE) => Self::Delete,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE_END) => Self::ReplicateEnd,
            Ok(Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_NULL_VALUE) => return None,
            Err(code) => Self::Unknown(code),
        })
    }

    /// Aeron's number for this signal.
    pub fn code(self) -> i32 {
        use AeronArchiveClientRecordingSignal as Native;
        i32::from(match self {
            Self::Start => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_START,
            Self::Stop => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_STOP,
            Self::Extend => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_EXTEND,
            Self::Replicate => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE,
            Self::Merge => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_MERGE,
            Self::Sync => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_SYNC,
            Self::Delete => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_DELETE,
            Self::ReplicateEnd => Native::AERON_ARCHIVE_CLIENT_RECORDING_SIGNAL_REPLICATE_END,
            Self::Unknown(code) => return code,
        })
    }
}

// Short, as it stands beside `AutoStop` in every call that starts a recording
/// Rust name for [`aeron_archive_source_location_en`]. This is the native enum, with the same representation.
pub use bindings::aeron_archive_source_location_en as SourceLocation;

/// Whether the Archive stops a recording by itself when its publication goes away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AutoStop {
    /// Stop when the publication goes away
    Enabled,
    /// Keep waiting, and record the publication if it comes back
    Disabled,
}

impl From<bool> for AutoStop {
    fn from(enabled: bool) -> Self {
        if enabled { Self::Enabled } else { Self::Disabled }
    }
}

impl From<AutoStop> for bool {
    fn from(auto_stop: AutoStop) -> Self {
        auto_stop == AutoStop::Enabled
    }
}

/// The id of a request to record, which `start_recording` and `extend_recording` return and
/// `stop_recording_subscription` takes. It is not a recording id: one request can make several
/// recordings, one for each publication that matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct RecordingSubscriptionId(i64);

/// The id of a replay, which `start_replay` returns and `stop_replay` takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct ReplaySessionId(i64);

impl ReplaySessionId {
    /// The session id of the image that receives the replay, for the `session-id` of the replay
    /// channel and `image_by_session_id`. It is the low 32 bits of this id.
    #[inline]
    pub const fn image_session_id(self) -> i32 {
        self.0 as i32
    }
}

macro_rules! archive_id {
    ($($id:ident),+) => { $(
        impl $id {
            /// Aeron's number.
            #[inline]
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl From<i64> for $id {
            #[inline]
            fn from(id: i64) -> Self {
                Self(id)
            }
        }

        impl From<$id> for i64 {
            #[inline]
            fn from(id: $id) -> Self {
                id.0
            }
        }

        impl std::fmt::Display for $id {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                std::fmt::Display::fmt(&self.0, f)
            }
        }
    )+ };
}
archive_id!(RecordingSubscriptionId, ReplaySessionId);
