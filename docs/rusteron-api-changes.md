# Every changed call, by type

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/rusteron-api-changes.html).

This list compares rusteron 0.3.8 with ergo-aeron, method by method. It is for looking things up: search for the name that
your code uses. Read the [migration guide](migrating_from_rusteron.md) first. It has the changes that most programs meet.

- "Safe" says whether you can call the method without `unsafe`, before and now.
- A dash on the left means that the call is new. A dash on the right means that it is gone.
- Signatures show the types only. `F` is your callback.
- `AeronArchive*` types need the `archive` feature, and `AeronDriver*` types need `media-driver`.
- "Needs `internals`" means the `internals` feature. rusteron had these calls by default. [The list at the
  end](#calls-that-need-the-internals-feature) has every one of them, also those that did not change otherwise.
- Other methods that did not change are not listed. Nor are the raw fields of C structs, and the traits and types that hold
  a C object inside the library.


## `Aeron`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `add_static_counter(&self, i32, &[u8], &str, i64, Duration) -> Result<AeronCounter, AeronCError>` | safe |  |
| `add_subscription(&self, &CStr, i32, Option<&Handler<F, SharedCallback>>, Option<&Handler<F, SharedCallback>>, Duration) -> Result<AeronSubscription, AeronCError>` | safe | `add_subscription(&self, &CStr, i32, Duration) -> Result<AeronSubscription, AeronCError>` | safe | For image handlers use add_subscription_with_handlers. Back off within one timeout. Retries while a buffer is full, and while the driver still closes the address. |
| — | — | `add_subscription_with_handlers(&self, &CStr, i32, Option<&Handler<F, SharedCallback>>, Option<&Handler<F, SharedCallback>>, Duration) -> Result<AeronSubscription, AeronCError>` | safe |  |
| — | — | `async_add_static_counter(&self, i32, &[u8], &str, i64) -> Result<AeronAsyncAddCounter, AeronCError>` | safe |  |
| `async_add_subscription(&self, &CStr, i32, Option<&Handler<F, SharedCallback>>, Option<&Handler<F, SharedCallback>>) -> Result<AeronAsyncAddSubscription, AeronCError>` | safe | `async_add_subscription(&self, &CStr, i32) -> Result<AeronAsyncAddSubscription, AeronCError>` | safe | Use async_add_subscription_with_handlers for image callbacks. |
| — | — | `async_next_session_id(&self, i32) -> Result<AeronAsyncGetNextAvailableSessionId, AeronCError>` | safe |  |
| `async_remove_counter(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | `async_remove_counter(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. |
| `async_remove_exclusive_publication(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | `async_remove_exclusive_publication(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. |
| `async_remove_publication(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | `async_remove_publication(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. |
| `async_remove_subscription(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | `async_remove_subscription(&self, i64, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. |
| `bind(socket, &Sockaddr, address length) -> Result<i32, AeronCError>` | unsafe | `socket_bind(socket, &Sockaddr) -> Result<i32, AeronCError>` | safe | Needs `internals`. The wrapper supplies the address size. The size is fixed to sizeof(sockaddr). No length for larger address structures. |
| — | — | `check_driver(&CStr, Duration) -> Result<(), AeronCError>` | safe | Looks once. The error says why no driver runs. |
| — | — | `check_open(&self) -> Result<(), AeronCError>` | safe | For your loop. An error means that the client has closed. |
| `connect(Option<&str>) -> Result<Aeron, AeronCError>` | safe | `connect_dir(&str) -> Result<Aeron, AeronCError>` | safe | For the default directory use connect_default. |
| — | — | `do_work(&self) -> Result<i32, AeronCError>` | safe | For a loop that is given a client of either mode. |
| `err_append(&CStr, &CStr, c_int, &CStr)` | unsafe | `err_append(&CStr, &CStr, c_int, &CStr)` | safe | Needs `internals`. Pass literal text. Percent signs are literal. |
| `err_set(c_int, &CStr, &CStr, c_int, &CStr)` | unsafe | `err_set(c_int, &CStr, &CStr, c_int, &CStr)` | safe | Needs `internals`. Pass literal text. Percent signs are literal. |
| `errcode() -> Result<i32, AeronCError>` | safe | `errcode() -> c_int` | safe |  |
| `errmsg() -> &str` | unsafe | `errmsg_owned() -> String` | safe | Copies the message. Use with_errmsg for a closure. |
| — | — | `error_count(&self) -> u64` | safe | How many errors the client has reported. |
| `error_log_exists(&[u8]) -> bool` | safe | `error_log_exists(&[u8]) -> bool` | unsafe | Trusts the lengths in the buffer. Read a running driver's log with AeronCnc::error_log_read. |
| `error_log_read(&[u8], &Handler<F, P>, i64) -> usize` | safe | `error_log_read(&[u8], &Handler<F, P>, i64) -> usize` | unsafe | Trusts the lengths in the buffer. Read a running driver's log with AeronCnc::error_log_read. |
| `error_log_read_fn(&[u8], F, i64) -> usize` | safe | `error_log_read_fn(&[u8], F, i64) -> usize` | unsafe | Trusts the lengths in the buffer. Read a running driver's log with AeronCnc::error_log_read_fn. |
| `is_driver_active(&CStr, i64, log callback) -> bool` | safe | `is_driver_active(&CStr, Duration) -> bool` | safe | Pass a Duration. Looks once, and works where the directory is read-only. No log function. |
| — | — | `last_error(&self) -> Option<AeronCError>` | safe |  |
| `new(&AeronContext) -> Result<Self, AeronCError>` | safe | `new(&AeronContext) -> Result<Self, AeronCError>` | safe | Driver loss closes the client. Use exit_on_error on the context for process exit. |
| `new_blocking(&AeronContext, Duration) -> Result<Self, AeronCError>` | safe | `new(&AeronContext) -> Result<Self, AeronCError>` | safe | Set the driver timeout on the context first. One initialisation attempt. Retry failures yourself if you need the old loop and TimedOut result. |
| `realpath(&CStr, &mut [u8]) -> &str` | unsafe | `realpath(&CStr, &mut [u8]) -> Result<String, AeronCError>` | safe | Needs `internals`. |
| `send(socket, *const c_void, usize, c_int) -> isize` | unsafe | `socket_send(socket, *const c_void, usize, c_int) -> isize` | unsafe | Needs `internals`. |
| `set_getifaddrs(lookup callback, free callback)` | safe | `set_getifaddrs(lookup callback, free callback)` | unsafe | Needs `internals`. Use lookup_interfaces for discovery. The global hooks must match. |
| — | — | `socket_connect(socket, &Sockaddr, address length) -> Result<i32, AeronCError>` | unsafe | Needs `internals`. |
| `temp_dir(&CStr) -> &str` | unsafe | `temp_dir(&CStr) -> String` | safe | Needs `internals`. |
| `temp_filename(&mut [u8]) -> usize` | safe | `temp_filename(&mut [u8]) -> Result<usize, AeronCError>` | safe | Needs `internals`. |
| `version_major() -> Result<i32, AeronCError>` | safe | `version_major() -> c_int` | safe |  |
| `version_minor() -> Result<i32, AeronCError>` | safe | `version_minor() -> c_int` | safe |  |
| `version_patch() -> Result<i32, AeronCError>` | safe | `version_patch() -> c_int` | safe |  |
| `add_counter(&self, i32, &[u8], &str, Duration) -> Result<AeronCounter, AeronCError>` | safe | `add_counter(&self, i32, &[u8], &str, Duration) -> Result<AeronCounter, AeronCError>` | safe | Same declaration. Back off within one timeout. Retries while a buffer is full. |
| `add_exclusive_publication(&self, &CStr, i32, Duration) -> Result<AeronExclusivePublication, AeronCError>` | safe | `add_exclusive_publication(&self, &CStr, i32, Duration) -> Result<AeronExclusivePublication, AeronCError>` | safe | Same declaration. Back off within one timeout. Retries while a buffer is full, and while the driver still closes the address. |
| `add_publication(&self, &CStr, i32, Duration) -> Result<AeronPublication, AeronCError>` | safe | `add_publication(&self, &CStr, i32, Duration) -> Result<AeronPublication, AeronCError>` | safe | Same declaration. Back off within one timeout. Retries while a buffer is full, and while the driver still closes the address. |
| `connect_default() -> Result<Aeron, AeronCError>` | safe | `connect_default() -> Result<Aeron, AeronCError>` | safe | Same declaration. Driver loss closes the client. Use exit_on_error on the context for process exit. |
| `connect_dir(&str) -> Result<Aeron, AeronCError>` | safe | `connect_dir(&str) -> Result<Aeron, AeronCError>` | safe | Same declaration. Driver loss closes the client. Use exit_on_error on the context for process exit. |
| `parse_duration_ns(&CStr) -> Result<u64, AeronCError>` | safe | `parse_duration_ns(&CStr) -> Result<u64, AeronCError>` | safe | Needs `internals`. Same declaration. Invalid text gives Validation with its own message. |
| `parse_size64(&CStr) -> Result<u64, AeronCError>` | safe | `parse_size64(&CStr) -> Result<u64, AeronCError>` | safe | Needs `internals`. Same declaration. Invalid text gives Validation with its own message. |
| `start(&self) -> Result<i32, AeronCError>` | safe | `start(&self) -> Result<i32, AeronCError>` | safe | Same declaration. Call once. A second start reaches C and can fail. |

## `AeronContext`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `exit_on_error(&self) -> Result<(), AeronCError>` | safe |  |
| `get_agent_on_start_function(&self) -> start callback` | safe | — | — | Only the driver has a working hook. The bundled C client declares this function without defining it. |
| `get_agent_on_start_state(&self) -> *mut c_void` | safe | — | — | Only the driver has a working hook. The bundled C client declares this function without defining it. |
| `get_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self) -> Option<NativeIdleStrategy>` | safe | This client query allocates. Returns a native variant. The original spelling is lost. |
| `get_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings. This client query allocates. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings. This client query allocates. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings. This client query allocates. No exact text round trip. Aliases collapse and custom strategies return None. |
| `new() -> Result<Self, AeronCError>` | safe | `new() -> Result<Self, AeronCError>` | safe | Driver loss closes the client. Use exit_on_error on the context for process exit. |
| `set_agent_on_start_function(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | — | — | Only the driver has a working hook. The bundled C client declares this function without defining it. |
| `set_error_handler(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_error_handler(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. The client saves each error first and skips a busy handler. |
| `set_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategy(NativeIdleStrategy) -> Result<Self, AeronCError>` | safe | Pass NativeIdleStrategy with its settings at creation. No client option loads an arbitrary C symbol or its argument string. |
| `set_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategy(NativeIdleStrategy) -> Result<Self, AeronCError>` | safe | Pass NativeIdleStrategy with its settings at creation. No client option loads an arbitrary C symbol or its argument string. |
| `set_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategy(NativeIdleStrategy) -> Result<Self, AeronCError>` | safe | Use Sleeping(1 ms) or DEFAULT_BACKOFF for the old defaults. |
| `set_on_available_counter(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_available_counter(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_on_close_client(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_close_client(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_on_new_exclusive_publication(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_new_exclusive_publication(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_on_new_publication(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_new_publication(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_on_new_subscription(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_new_subscription(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_on_unavailable_counter(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_on_unavailable_counter(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_publication_error_frame_handler(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_publication_error_frame_handler(&self, F) -> Result<SharedHandler<F>, AeronCError>` | safe | Use an owned handle. Pass the handler, not `Some(..)`, and drop a call that passed `None`. Set before use. Late calls can succeed without effect. |
| — | — | `with_client_name(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_dir(&self, impl FnOnce(&str) -> R) -> R` | safe |  |

Call these before you create the client or driver, as before. A call that comes too late may now return no error and have no effect: `set_client_name`, `set_dir`, `set_driver_timeout_ms`, `set_idle_sleep_duration_ns`, `set_keepalive_interval_ns`, `set_pre_touch_mapped_memory`, `set_resource_linger_duration_ns`, `set_use_conductor_agent_invoker`.

Unchanged, but a `Duration` above about 146 years is now cut to that: `set_driver_timeout`, `set_idle_sleep_duration`, `set_keepalive_interval`, `set_resource_linger_duration`.

## `AeronPublication`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `async_add_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `async_remove_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `async_remove_destination_by_id(&self, &Aeron, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_remove_destination_by_id(&self, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `channel_status(&self) -> i64` | safe | `channel_status(&self) -> ChannelStatus` | safe | Check is_connected for IPC and spies. |
| `is_archive_position_with(&self, usize) -> bool` | safe | `RecordingProgress::check(&self) -> Result<RecordingState, AeronCError>` | safe | Call AeronArchive::poll_for_recording in your loop until it returns a RecordingProgress, then check. For one look compare position() minus get_archive_position()? with the byte limit. |
| `is_ready(&self) -> bool` | safe | `is_connected(&self) -> bool` | safe | The old test also required position_limit() != 0. For headroom compare position_limit() > position(). Handle offer refusal. |
| — | — | `local_addresses(&self) -> Result<Vec<SocketAddr>, AeronCError>` | safe |  |
| `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | The safe `local_addresses` returns every address as a SocketAddr. |
| — | — | `offer_parts_with_supplier(&self, &[&[u8]], F) -> Result<i64, AeronOfferError>` | safe |  |
| `offer_raw(&self, &[u8], Option<&Handler<H, P>>) -> i64` | safe | `offer_raw(&self, &[u8]) -> i64` | safe | Use offer_with_supplier for a closure. No combined raw position code and reserved-value handler. The supplier form returns a typed result. |
| — | — | `offer_reserved(&self, &[u8], i64) -> Result<i64, AeronOfferError>` | safe |  |
| `offer_with_reserved_value(&self, &[u8], Option<&Handler<H, P>>) -> Result<i64, AeronOfferError>` | safe | `offer_with_supplier(&self, &[u8], F) -> Result<i64, AeronOfferError>` | safe | Pass a closure. For a constant use offer_reserved. |
| `offerv(&self, &AeronIovec, usize, Option<&Handler<F, P>>) -> i64` | unsafe | `offerv(&self, &AeronIovec, usize) -> Result<i64, AeronOfferError>` | unsafe | Use offerv_fn for a supplier or offer_parts for slices. |
| `offerv_fn(&self, &AeronIovec, usize, F) -> i64` | unsafe | `offerv_fn(&self, &AeronIovec, usize, F) -> Result<i64, AeronOfferError>` | unsafe |  |
| `try_claim(&self, usize, &AeronBufferClaim) -> Result<i64, AeronOfferError>` | safe | `try_claim(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe | Returns a guard. For the raw claim use try_claim_raw. |
| `try_claim_owned(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe | `try_claim(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe |  |
| — | — | `try_claim_with(&self, usize, impl FnOnce(&mut [u8]) -> Result<(), E>) -> Result<i64, AeronClaimError<E>>` | safe |  |
| `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | Same declaration. An already closed client can run the handler on the calling thread before return. |
| `offer(&self, &[u8]) -> Result<i64, AeronOfferError>` | safe | `offer(&self, &[u8]) -> Result<i64, AeronOfferError>` | safe | Same declaration. MessageTooLong gives both lengths. Split the payload. |
| `offer_parts(&self, &[&[u8]]) -> Result<i64, AeronOfferError>` | safe | `offer_parts(&self, &[&[u8]]) -> Result<i64, AeronOfferError>` | safe | Same declaration. Accepts up to 64 parts, up from eight. Check for MessageTooLong. |
| `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `remove_destination_by_id(&self, i64, Duration) -> Result<(), AeronCError>` | safe | `remove_destination_by_id(&self, i64, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |

## `AeronExclusivePublication`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `append_padding(&self, usize) -> i64` | safe | `append_padding(&self, usize) -> Result<i64, AeronOfferError>` | safe |  |
| `async_add_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `async_remove_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `async_remove_destination_by_id(&self, &Aeron, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_remove_destination_by_id(&self, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `channel_status(&self) -> i64` | safe | `channel_status(&self) -> ChannelStatus` | safe | Check is_connected for IPC and spies. |
| `is_archive_position_with(&self, usize) -> bool` | safe | `RecordingProgress::check(&self) -> Result<RecordingState, AeronCError>` | safe | Call AeronArchive::poll_for_recording in your loop until it returns a RecordingProgress, then check. For one look compare position() minus get_archive_position()? with the byte limit. |
| `is_ready(&self) -> bool` | safe | `is_connected(&self) -> bool` | safe | The old test also required position_limit() != 0. For headroom compare position_limit() > position(). Handle offer refusal. |
| — | — | `local_addresses(&self) -> Result<Vec<SocketAddr>, AeronCError>` | safe |  |
| `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | The safe `local_addresses` returns every address as a SocketAddr. |
| `offer_block(&self, &[u8]) -> i64` | safe | `offer_block(&self, &[u8]) -> Result<i64, AeronOfferError>` | unsafe | Requires aligned, complete frames. Use offer for a payload. |
| — | — | `offer_parts_with_supplier(&self, &[&[u8]], F) -> Result<i64, AeronOfferError>` | safe |  |
| `offer_raw(&self, &[u8], Option<&Handler<H, P>>) -> i64` | safe | `offer_raw(&self, &[u8]) -> i64` | safe | Use offer_with_supplier for a closure. No combined raw position code and reserved-value handler. The supplier form returns a typed result. |
| — | — | `offer_reserved(&self, &[u8], i64) -> Result<i64, AeronOfferError>` | safe |  |
| `offer_with_reserved_value(&self, &[u8], Option<&Handler<H, P>>) -> Result<i64, AeronOfferError>` | safe | `offer_with_supplier(&self, &[u8], F) -> Result<i64, AeronOfferError>` | safe | Pass a closure. For a constant use offer_reserved. |
| `offerv(&self, &AeronIovec, usize, Option<&Handler<F, P>>) -> i64` | unsafe | `offerv(&self, &AeronIovec, usize) -> Result<i64, AeronOfferError>` | unsafe | Use offerv_fn for a supplier or offer_parts for slices. |
| `offerv_fn(&self, &AeronIovec, usize, F) -> i64` | unsafe | `offerv_fn(&self, &AeronIovec, usize, F) -> Result<i64, AeronOfferError>` | unsafe |  |
| `revoke(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | `revoke(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. |
| `session_id(&self) -> Result<i32, AeronCError>` | safe | `session_id(&self) -> i32` | safe |  |
| `stream_id(&self) -> Result<i32, AeronCError>` | safe | `stream_id(&self) -> i32` | safe |  |
| `try_claim(&self, usize, &AeronBufferClaim) -> Result<i64, AeronOfferError>` | safe | `try_claim(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe | Returns a guard. For the raw claim use try_claim_raw. |
| `try_claim_owned(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe | `try_claim(&self, usize) -> Result<AeronClaim, AeronOfferError>` | safe |  |
| — | — | `try_claim_with(&self, usize, impl FnOnce(&mut [u8]) -> Result<(), E>) -> Result<i64, AeronClaimError<E>>` | safe |  |
| `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | Same declaration. An already closed client can run the handler on the calling thread before return. |
| `offer(&self, &[u8]) -> Result<i64, AeronOfferError>` | safe | `offer(&self, &[u8]) -> Result<i64, AeronOfferError>` | safe | Same declaration. MessageTooLong gives both lengths. Split the payload. |
| `offer_parts(&self, &[&[u8]]) -> Result<i64, AeronOfferError>` | safe | `offer_parts(&self, &[&[u8]]) -> Result<i64, AeronOfferError>` | safe | Same declaration. Accepts up to 64 parts, up from eight. Check for MessageTooLong. |
| `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `remove_destination_by_id(&self, i64, Duration) -> Result<(), AeronCError>` | safe | `remove_destination_by_id(&self, i64, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `revoke_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | `revoke_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | Same declaration. An already closed client can run the handler on the calling thread before return. |

## `AeronSubscription`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `async_add_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `async_remove_destination(&self, &Aeron, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | `async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe |  |
| `block_poll(&self, &mut F, usize) -> c_long` | safe | `block_poll(&self, &mut F, usize) -> Result<c_long, AeronCError>` | safe |  |
| `block_poll_fn(&self, F, usize) -> c_long` | safe | `poll_block(&self, F, usize) -> Result<c_long, AeronCError>` | safe |  |
| `channel(&self) -> Result<String, AeronCError>` | safe | `channel(&self) -> Result<&str, AeronCError>` | unsafe | For the previous owned result use channel_owned. |
| — | — | `channel_owned(&self) -> Result<String, AeronCError>` | safe |  |
| `channel_status(&self) -> i64` | safe | `channel_status(&self) -> ChannelStatus` | safe | Check is_connected for IPC and spies. |
| `controlled_poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `controlled_poll_fragments(&self, F, usize) -> Result<i32, AeronCError>` | safe |  |
| `image_retain(&self, &AeronImage) -> Result<i32, AeronCError>` | unsafe | `image_retain(&self, &AeronImage) -> Result<i32, AeronCError>` | safe | Balance each extra retain with a release. |
| — | — | `local_addresses(&self) -> Result<Vec<SocketAddr>, AeronCError>` | safe |  |
| `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | `local_sockaddrs(&self, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | The safe `local_addresses` returns every address as a SocketAddr. |
| `poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `poll_fragments(&self, F, usize) -> Result<i32, AeronCError>` | safe |  |
| `resolved_endpoint_as_string(&self, usize) -> Result<String, AeronCError>` | safe | `resolved_endpoint_owned(&self) -> Result<Option<String>, AeronCError>` | safe |  |
| `resolved_endpoint_into(&self, &mut String) -> Result<i32, AeronCError>` | safe | `resolved_endpoint_owned(&self) -> Result<Option<String>, AeronCError>` | safe | Use with_resolved_endpoint for a closure or resolved_endpoint for a byte buffer. No direct reuse of a caller String. The owned getter allocates and the closure has a fixed stack buffer for resolution. |
| `try_resolve_channel_endpoint_port_as_string(&self, usize) -> Result<String, AeronCError>` | safe | `resolved_channel_owned(&self) -> Result<Option<String>, AeronCError>` | safe |  |
| `try_resolve_channel_endpoint_port_into(&self, &mut String) -> Result<i32, AeronCError>` | safe | `resolved_channel_owned(&self) -> Result<Option<String>, AeronCError>` | safe | Use with_resolved_channel for a closure or try_resolve_channel_endpoint_port for a byte buffer. No direct reuse of a caller String. The owned getter allocates and the closure has a fixed stack buffer for resolution. |
| — | — | `with_channel(&self, impl FnOnce(&str) -> R) -> Result<R, AeronCError>` | safe |  |
| — | — | `with_image_by_session_id(&self, i32, impl FnOnce(&AeronImageRef) -> R) -> Option<R>` | safe |  |
| — | — | `with_resolved_channel(&self, impl FnOnce(&str) -> R) -> Result<Option<R>, AeronCError>` | safe |  |
| — | — | `with_resolved_endpoint(&self, impl FnOnce(&str) -> R) -> Result<Option<R>, AeronCError>` | safe |  |
| `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `add_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |
| `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | Same declaration. An already closed client can run the handler on the calling thread before return. |
| `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | `remove_destination(&self, &CStr, Duration) -> Result<(), AeronCError>` | safe | Same declaration. Submission and polling share a timeout with backoff. |

## `AeronImage`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `block_poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `poll_block(&self, F, usize) -> Result<i32, AeronCError>` | safe |  |
| `bounded_controlled_poll_fn(&self, F, i64, usize) -> Result<i32, AeronCError>` | safe | `bounded_controlled_poll_fragments(&self, F, i64, usize) -> Result<i32, AeronCError>` | safe |  |
| `bounded_poll_fn(&self, F, i64, usize) -> Result<i32, AeronCError>` | safe | `bounded_poll_fragments(&self, F, i64, usize) -> Result<i32, AeronCError>` | safe |  |
| `controlled_poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `controlled_poll_fragments(&self, F, usize) -> Result<i32, AeronCError>` | safe |  |
| `poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `poll_fragments(&self, F, usize) -> Result<i32, AeronCError>` | safe |  |
| `position(&self) -> i64` | safe | `position(&self) -> i64` | safe | Also available in image callbacks. The polling thread can advance it. |

## `AeronHeader`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `flags(&self) -> u8` | safe | Reads them in place. |
| `reserved_value(&self) -> Option<i64>` | safe | `reserved_value(&self) -> i64` | safe |  |
| `session_id(&self) -> Option<i32>` | safe | `session_id(&self) -> i32` | safe |  |
| — | — | `start_position(&self) -> i64` | safe | Where the message starts. |
| `stream_id(&self) -> Option<i32>` | safe | `stream_id(&self) -> i32` | safe |  |
| `term_id(&self) -> Option<i32>` | safe | `term_id(&self) -> i32` | safe |  |
| `term_offset(&self) -> Option<i32>` | safe | `term_offset(&self) -> i32` | safe |  |

## `AeronClaim`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `abort(self) -> Result<(), AeronCError>` | safe | `abort(self)` | safe |  |
| `commit(self) -> Result<i64, AeronCError>` | safe | `commit(self) -> i64` | safe |  |

## `AeronCounter`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | `close_with_handler(self, Option<&SharedHandler<F>>) -> Result<(), AeronCError>` | safe | Same declaration. An already closed client can run the handler on the calling thread before return. |

## `AeronCountersReader`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_archive_recording_pos_find_counter_id_by_recording_id(&self, i64, i64) -> i32` | safe | `aeron_archive_recording_pos_find_counter_id_by_recording_id(&self, i64, i64) -> Option<i32>` | safe |  |
| `aeron_archive_recording_pos_find_counter_id_by_session_id(&self, i32, i64) -> i32` | safe | `aeron_archive_recording_pos_find_counter_id_by_session_id(&self, i32, i64) -> Option<i32>` | safe |  |
| `aeron_archive_recording_pos_get_recording_id(&self, i32) -> i64` | safe | `aeron_archive_recording_pos_get_recording_id(&self, i32) -> Option<i64>` | safe |  |
| `aeron_local_sockaddr_find_addrs(&self, i32, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | `aeron_local_sockaddr_find_addrs(&self, i32, &AeronIovec, usize) -> Result<i32, AeronCError>` | unsafe | The safe `local_addresses` returns every address as a SocketAddr. |
| `find_by_counter_type_and_registration_id(&self, AeronCounterTypeId, i64) -> Option<i32>` | safe | `find_by_counter_type_and_stream_registration_id(&self, AeronCounterTypeId, i64) -> Option<i32>` | safe | Matches the stream registration ID in the counter key. |
| `find_by_type_and_registration_id(&self, i32, i64) -> Option<i32>` | safe | `find_by_stream_registration_id(&self, i32, i64) -> Option<i32>` | safe | Matches the stream registration ID in the counter key. |
| `find_by_type_id_and_registration_id(&self, i32, i64) -> i32` | safe | `find_by_type_id_and_registration_id(&self, i32, i64) -> Option<i32>` | safe | Matches the counter’s own registration ID. |
| `get_buffers_into(&self, &AeronCountersReaderBuffers) -> Result<i32, AeronCError>` | unsafe | `get_buffers_into(&self, &AeronCountersReaderBuffers) -> Result<i32, AeronCError>` | safe |  |
| `get_counter_key_str(&self, i32) -> Result<String, AeronCError>` | safe | `get_counter_key_str(&self, i32) -> Result<&str, AeronCError>` | unsafe | For a copy use get_counter_key_str_owned. |
| — | — | `get_counter_key_str_owned(&self, i32) -> Result<String, AeronCError>` | safe |  |
| `get_counter_label(&self, i32, usize) -> Result<String, AeronCError>` | safe | `get_counter_label(&self, i32, usize) -> Result<&str, AeronCError>` | unsafe | For a copy use get_counter_label_owned. |
| — | — | `get_counter_label_owned(&self, i32, usize) -> Result<String, AeronCError>` | safe |  |
| — | — | `local_addresses(&self, i32) -> Result<Vec<SocketAddr>, AeronCError>` | safe |  |
| — | — | `StreamCounterKey::from_key(AeronCounterTypeId, &[u8]) -> Option<StreamCounterKey>` | safe | The session ID, stream ID and registration ID in a key. |
| — | — | `with_counter_key(&self, i32, impl FnOnce(&[u8]) -> R) -> Result<R, AeronCError>` | safe |  |
| — | — | `with_counter_key_str(&self, i32, impl FnOnce(&str) -> R) -> Result<R, AeronCError>` | safe |  |
| — | — | `with_counter_label(&self, i32, usize, impl FnOnce(&str) -> R) -> Result<R, AeronCError>` | safe |  |
| `get_counter_label_into(&self, i32, &mut String) -> Result<(), AeronCError>` | safe | `get_counter_label_into(&self, i32, &mut String) -> Result<(), AeronCError>` | safe | Same declaration. The string grows to fit the label. Reserve space before a hot loop. |

## `AeronArchive`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `archive_proxy(&self) -> Ref<AeronArchiveProxy>` | safe | `proxy(&self) -> Ref<AeronArchiveProxy>` | safe |  |
| — | — | `check_open(&self) -> Result<(), AeronCError>` | safe | For your loop. It never waits. |
| `extend_recording(&self, i64, &CStr, i32, AeronArchiveSourceLocation, bool) -> Result<i64, AeronArchiveError>` | safe | `extend_recording(&self, i64, &CStr, i32, SourceLocation, AutoStop) -> Result<RecordingSubscriptionId, AeronArchiveError>` | safe |  |
| `find_last_matching_recording(&self, i64, &CStr, i32, i32) -> Result<i64, AeronArchiveError>` | safe | `find_last_matching_recording(&self, i64, &CStr, i32, i32) -> Result<Option<i64>, AeronArchiveError>` | safe | None if nothing matches. |
| `get_recording_position(&self, i64) -> Result<i64, AeronArchiveError>` | safe | `get_recording_position(&self, i64) -> Result<Option<i64>, AeronArchiveError>` | safe | None when recording has stopped. |
| `get_stop_position(&self, i64) -> Result<i64, AeronArchiveError>` | safe | `get_stop_position(&self, i64) -> Result<Option<i64>, AeronArchiveError>` | safe | None while recording continues. |
| `list_recording_fn(&self, &mut i32, i64, F) -> Result<i32, AeronArchiveError>` | safe | `list_recording_fn(&self, i64, F) -> Result<i32, AeronArchiveError>` | safe |  |
| `list_recording_subscriptions(&self, i32, i32, &CStr, i32, bool, &Handler<F, P>) -> Result<i32, AeronArchiveError>` | safe | `list_recording_subscriptions(&self, i32, i32, &CStr, Option<i32>, &Handler<F, P>) -> Result<i32, AeronArchiveError>` | safe |  |
| `list_recording_subscriptions_fn(&self, &mut i32, i32, i32, &CStr, i32, bool, F) -> Result<i32, AeronArchiveError>` | safe | `list_recording_subscriptions_fn(&self, i32, i32, &CStr, Option<i32>, F) -> Result<i32, AeronArchiveError>` | safe |  |
| `list_recordings_fn(&self, &mut i32, i64, i32, F) -> Result<i32, AeronArchiveError>` | safe | `list_recordings_fn(&self, i64, i32, F) -> Result<i32, AeronArchiveError>` | safe |  |
| `list_recordings_for_uri_fn(&self, &mut i32, i64, i32, &CStr, i32, F) -> Result<i32, AeronArchiveError>` | safe | `list_recordings_for_uri_fn(&self, i64, i32, &CStr, i32, F) -> Result<i32, AeronArchiveError>` | safe |  |
| — | — | `poll_for_recording(&self, i32, i32) -> Result<Option<RecordingProgress>, AeronCError>` | safe | Looks once for the recording of a stream ID and session ID. |
| — | — | `poll_for_recording_id(&self, i64) -> Result<Option<RecordingProgress>, AeronCError>` | safe | Looks once for a recording ID. |
| `recording_descriptor_poller(&self) -> Ref<AeronArchiveRecordingDescriptorPoller>` | safe | `AeronArchiveRecordingDescriptorPoller::new(&AeronArchive, i32, &Handler<H>) -> Result<Self, AeronCError>` | safe | Supply a consumer. Creates a separate poller. Cannot borrow the one used by the Archive. |
| `recording_subscription_descriptor_poller(&self) -> Ref<AeronArchiveRecordingSubscriptionDescriptorPoller>` | safe | `AeronArchiveRecordingSubscriptionDescriptorPoller::new(&AeronArchive, i32, &Handler<H>) -> Result<Self, AeronCError>` | safe | Supply a consumer. Creates a separate poller. Cannot borrow the one used by the Archive. |
| `start_recording(&self, &CStr, i32, AeronArchiveSourceLocation, bool) -> Result<i64, AeronArchiveError>` | safe | `start_recording(&self, &CStr, i32, SourceLocation, AutoStop) -> Result<RecordingSubscriptionId, AeronArchiveError>` | safe |  |
| `start_replay(&self, i64, &CStr, i32, &AeronArchiveReplayParams) -> Result<i64, AeronArchiveError>` | safe | `start_replay(&self, i64, &CStr, i32, &AeronArchiveReplayParams) -> Result<ReplaySessionId, AeronArchiveError>` | safe |  |
| `stop_recording_subscription(&self, i64) -> Result<i32, AeronArchiveError>` | safe | `stop_recording_subscription(&self, RecordingSubscriptionId) -> Result<i32, AeronArchiveError>` | safe |  |
| `stop_replay(&self, i64) -> Result<i32, AeronArchiveError>` | safe | `stop_replay(&self, ReplaySessionId) -> Result<i32, AeronArchiveError>` | safe |  |
| `try_stop_recording_subscription(&self, i64) -> Result<bool, AeronArchiveError>` | safe | `try_stop_recording_subscription(&self, RecordingSubscriptionId) -> Result<bool, AeronArchiveError>` | safe |  |

## `AeronArchiveContext`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_archive_async_connect(&self) -> Result<AeronArchiveAsyncConnect, AeronCError>` | safe | `async_connect(&self) -> Result<AeronArchiveAsyncConnect, AeronCError>` | safe |  |
| `aeron_archive_connect(&self, Duration) -> Result<AeronArchive, AeronCError>` | safe | `connect(&self, Duration) -> Result<AeronArchive, AeronCError>` | safe |  |
| `get_aeron(&self) -> Ref<Aeron>` | safe | `get_aeron(&self) -> Option<Ref<Aeron>>` | safe | None until set_aeron. |
| `idle(&self)` | safe | `idle(&self)` | unsafe | Needs `internals`. Needs an idle strategy. Requests wait with the one from with_idle_strategy. |
| `invoke_error_handler(&self, i64, i32, &CStr)` | safe | `invoke_error_handler(&self, i64, i32, &CStr)` | unsafe | Needs `internals`. Needs an error handler. Call your handler yourself. |
| `set_aeron_directory_name(&self, &CStr) -> Result<i32, AeronCError>` | safe | — | — | It had no effect on a connection. Use Aeron::connect_dir and set_aeron. |
| `set_credentials(&mut self, &[u8]) -> Result<(), AeronCError>` | safe | `set_credentials(&mut self, &[u8])` | safe |  |
| `set_credentials_supplier(&self, credentials callback, challenge callback, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_credentials_supplier(&self, credentials callback, challenge callback, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | unsafe | Use an owned handle. The setter no longer checks whether the context is in use. Use set_credentials_supplier_handler for safe callbacks. |
| `set_credentials_supplier_handler(&mut self, T) -> Result<(), AeronCError>` | safe | `set_credentials_supplier_handler(&mut self, T)` | safe | The setter no longer checks whether the context is in use. |
| `set_delegating_invoker(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_delegating_invoker(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. The setter no longer checks whether the context is in use. Never replace a callback while it runs. |
| `set_error_handler(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_error_handler(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. The setter no longer checks whether the context is in use. Never replace a callback while it runs. |
| `set_idle_strategy(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_idle_strategy(&self, Option<T>) -> Result<Option<SharedHandler<T>>, AeronCError>` | safe | Use an owned handle. The setter no longer checks whether the context is in use. You can change the strategy after connection. |
| `set_owns_aeron_client(&self, bool) -> Result<i32, AeronCError>` | safe | — | — | Rust keeps ownership. The old setter rejected true and only allowed false. |
| `set_recording_signal_consumer(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_recording_signal_consumer(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. The setter no longer checks whether the context is in use. Never replace a callback while it runs. |
| — | — | `with_aeron_directory_name(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_client_name(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_control_request_channel(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_control_response_channel(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_idle_strategy(NativeIdleStrategy) -> Result<Self, AeronCError>` | safe |  |
| — | — | `with_recording_events_channel(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| `set_aeron(&self, &Aeron) -> Result<i32, AeronCError>` | safe | `set_aeron(&self, &Aeron) -> Result<i32, AeronCError>` | safe | Same declaration. The setter no longer checks whether the context is in use. Releases the previous client. Discard views obtained before this call. |

Unchanged, but these no longer return an error when the context is already in use: `set_client_name`, `set_control_mtu_length`, `set_control_request_channel`, `set_control_request_stream_id`, `set_control_response_channel`, `set_control_response_stream_id`, `set_control_term_buffer_length`, `set_control_term_buffer_sparse`, `set_message_retry_attempts`, `set_message_timeout_ns`, `set_recording_events_channel`, `set_recording_events_stream_id`.

Unchanged, but a `Duration` above about 146 years is now cut to that: `set_message_timeout`.

## `AeronArchivePersistentSubscription`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `controlled_poll(&self, &mut F, usize) -> Result<i32, AeronCError>` | safe | `controlled_poll(&self, &mut F, usize) -> Result<WorkCount, AeronCError>` | safe | State changes also count as work. |
| `controlled_poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `controlled_poll_messages(&self, F, usize) -> Result<WorkCount, AeronCError>` | safe | WorkCount includes state changes. |
| `get_failure_reason(&self) -> Option<(i32, String)>` | safe | `get_failure_reason(&self) -> Option<(i32, &str)>` | unsafe | For a copy use get_failure_reason_owned. |
| — | — | `get_failure_reason_owned(&self) -> Option<(i32, String)>` | safe |  |
| `get_persistent_subscription_context(&self) -> *mut native context` | unsafe | `get_persistent_subscription_context(&self) -> *mut native context` | safe |  |
| `poll(&self, &mut F, usize) -> Result<i32, AeronCError>` | safe | `poll(&self, &mut F, usize) -> Result<WorkCount, AeronCError>` | safe | State changes also count as work. |
| `poll_fn(&self, F, usize) -> Result<i32, AeronCError>` | safe | `poll_messages(&self, F, usize) -> Result<WorkCount, AeronCError>` | safe | WorkCount includes state changes. |
| — | — | `with_failure_reason(&self, impl FnOnce(&str) -> R) -> Option<(i32, R)>` | safe |  |
| `create(AeronArchivePersistentSubscriptionContext, Option<Box<dyn PersistentSubscriptionListener>>) -> Result<Self, AeronCError>` | safe | `create(AeronArchivePersistentSubscriptionContext, Option<Box<dyn PersistentSubscriptionListener>>) -> Result<Self, AeronCError>` | safe | Same declaration. A mismatched client used to fail. The Archive connection takes the subscription client. |

## `PersistentSubscriptionBuilder`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `join_difference_counter(self, &AeronCounter) -> Result<Self, AeronCError>` | unsafe | `join_difference_counter(self, AeronCounter) -> Result<Self, AeronCError>` | safe |  |
| `listener(mut self, L) -> Result<Self, AeronCError>` | safe | `listener(mut self, L) -> Self` | safe |  |
| `live_joined_counter(self, &AeronCounter) -> Result<Self, AeronCError>` | unsafe | `live_joined_counter(self, AeronCounter) -> Result<Self, AeronCError>` | safe |  |
| `live_left_counter(self, &AeronCounter) -> Result<Self, AeronCError>` | unsafe | `live_left_counter(self, AeronCounter) -> Result<Self, AeronCError>` | safe |  |
| `live_stream_id(self, i32) -> Result<Self, AeronCError>` | safe | `live_stream_id(self, i32) -> Self` | safe |  |
| `recording_id(self, i64) -> Result<Self, AeronCError>` | safe | `recording_id(self, i64) -> Self` | safe |  |
| `replay_stream_id(self, i32) -> Result<Self, AeronCError>` | safe | `replay_stream_id(self, i32) -> Self` | safe |  |
| `start_from_beginning(self) -> Result<Self, AeronCError>` | safe | `start_position(self, StartPosition) -> Self` | safe | Pass StartPosition::Beginning. |
| `start_from_live(self) -> Result<Self, AeronCError>` | safe | `start_position(self, StartPosition) -> Self` | safe | Pass StartPosition::Live. |
| `start_position(self, i64) -> Result<Self, AeronCError>` | safe | `start_position(self, StartPosition) -> Self` | safe |  |
| `state_counter(self, &AeronCounter) -> Result<Self, AeronCError>` | unsafe | `state_counter(self, AeronCounter) -> Result<Self, AeronCError>` | safe |  |
| `build(mut self) -> Result<AeronArchivePersistentSubscription, AeronCError>` | safe | `build(mut self) -> Result<AeronArchivePersistentSubscription, AeronCError>` | safe | Same declaration. A mismatched client used to fail. The Archive connection takes the subscription client. |

## `AeronArchiveReplayMerge`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `image(&self) -> Ref<AeronImage>` | safe | `image(&self) -> Option<Ref<AeronImage>>` | safe | None until the merge finds the image. |
| `new(&AeronSubscription, AeronArchive, &CStr, &CStr, &CStr, i64, i64, i64, i64) -> Result<Self, AeronCError>` | unsafe | `new(&mut AeronSubscription, AeronArchive, &CStr, &CStr, &CStr, i64, i64, Duration) -> Result<Self, AeronCError>` | safe | Lend the subscription until the last merge drops. Use new_at for a clock reading. |
| — | — | `new_at(&mut AeronSubscription, AeronArchive, &CStr, &CStr, &CStr, i64, i64, ReplayMergeClock) -> Result<Self, AeronCError>` | safe |  |
| `poll_fn(&self, F, c_int) -> Result<i32, AeronCError>` | safe | `poll_fragments(&self, F, c_int) -> Result<i32, AeronCError>` | safe |  |

## `AeronDriver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `context(&self) -> Ref<AeronDriverContext>` | safe | `context(&self) -> Ref<AeronDriverContext>` | safe | Use an owned handle. Read the context from the driver handle for its current state. |
| `launch_embedded(AeronDriverContext, bool) -> (Arc<AtomicBool>, JoinHandle<Result<(), AeronCError>>)` | safe | `launch_embedded(AeronDriverContext) -> Result<EmbeddedMediaDriver, AeronCError>` | safe | Use stop_flag and wait on the returned guard. No automatic Ctrl-C handler. Keep the guard alive or it stops and joins. |
| `launch_embedded_guard(AeronDriverContext, bool) -> EmbeddedMediaDriver` | safe | `launch_embedded(AeronDriverContext) -> Result<EmbeddedMediaDriver, AeronCError>` | safe | Handle startup errors and call stop_and_join on the guard. The driver no longer installs a Ctrl-C handler. |
| `main_do_work(&self) -> Result<i32, AeronCError>` | safe | `ManualAeronDriver::do_work(&self) -> Result<i32, AeronCError>` | safe |  |
| `main_idle_strategy(&self, c_int)` | safe | `ManualAeronDriver::idle(&self, i32)` | safe |  |
| `start(&self, bool) -> Result<i32, AeronCError>` | safe | `start(self) -> Result<RunningAeronDriver, AeronCError>` | safe | Use an owned handle. Use start_manual to run the duty cycle yourself. |
| — | — | `start_manual(self) -> Result<ManualAeronDriver, AeronCError>` | safe |  |

## `AeronDriverContext`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `add_duty_cycle_tracker(&self, DutyCycleRole, T) -> Result<(), AeronCError>` | safe | `add_duty_cycle_tracker(&self, DutyCycleRole, T)` | safe | Set before use. Late calls can succeed without effect. |
| `aeron_driver_validate_and_apply_affinity_configuration(&self) -> Result<i32, AeronCError>` | safe | `aeron_driver_validate_and_apply_affinity_configuration(&self) -> Result<i32, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. Invalid CPUs for active threads fail. Unused roles are ignored. |
| `bindings_clientd_find(&self, &CStr) -> Result<i32, AeronCError>` | safe | `bindings_clientd_find(&self, &CStr) -> Option<c_int>` | safe | Needs `internals`. |
| `bindings_clientd_find_first_free_index(&self) -> Result<i32, AeronCError>` | safe | `bindings_clientd_find_first_free_index(&self) -> Option<c_int>` | safe | Needs `internals`. |
| — | — | `busy_spins(&self, IdleStrategyRole) -> bool` | safe |  |
| — | — | `get_conductor_cycle_threshold(&self) -> Duration` | safe |  |
| `get_conductor_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Conductor. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_conductor_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Conductor. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_conductor_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Conductor. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_conductor_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Conductor. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_connect_enabled(&self) -> Result<i32, AeronCError>` | safe | `get_connect_enabled(&self) -> c_int` | safe |  |
| `get_enable_experimental_features(&self) -> Result<i32, AeronCError>` | safe | `get_enable_experimental_features(&self) -> c_int` | safe |  |
| — | — | `get_name_resolver_threshold(&self) -> Duration` | safe |  |
| `get_native_resource_agent_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for NativeResourceAgent. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_native_resource_agent_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for NativeResourceAgent. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_native_resource_agent_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for NativeResourceAgent. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_native_resource_agent_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for NativeResourceAgent. No exact text round trip. Aliases collapse and custom strategies return None. |
| — | — | `get_receiver_cycle_threshold(&self) -> Duration` | safe |  |
| `get_receiver_group_tag_is_present(&self) -> bool` | safe | `get_receiver_group_tag(&self) -> Option<i64>` | safe | Test is_some(). |
| `get_receiver_group_tag_value(&self) -> i64` | safe | `get_receiver_group_tag(&self) -> Option<i64>` | safe | Read Some(tag) only when present. |
| `get_receiver_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Receiver. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_receiver_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Receiver. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_receiver_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Receiver. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_receiver_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Receiver. No exact text round trip. Aliases collapse and custom strategies return None. |
| — | — | `get_resolver_bootstrap_neighbor_resolution_interval(&self) -> Duration` | safe |  |
| `get_resolver_bootstrap_resolution_interval_ns(&self) -> u64` | safe | `get_resolver_bootstrap_neighbor_resolution_interval_ns(&self) -> u64` | safe | Same native getter and unit. The name specifies the neighbour. |
| — | — | `get_sender_cycle_threshold(&self) -> Duration` | safe |  |
| `get_sender_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Sender. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sender_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Sender. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sender_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Sender. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sender_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Sender. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_shared_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Shared. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_shared_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Shared. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_shared_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Shared. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_shared_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for Shared. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sharednetwork_idle_strategy(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for SharedNetwork. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sharednetwork_idle_strategy_init_args(&self) -> &str` | unsafe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for SharedNetwork. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sharednetwork_idle_strategy_init_args_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for SharedNetwork. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_sharednetwork_idle_strategy_owned(&self) -> String` | safe | `get_idle_strategy(&self, IdleStrategyRole) -> Option<NativeIdleStrategy>` | safe | Read the native variant and settings for SharedNetwork. No exact text round trip. Aliases collapse and custom strategies return None. |
| `get_udp_channel_incoming_interceptors(&self) -> Option<Ref<AeronUdpChannelInterceptorBindings>>` | safe | — | — | Keep your own list when adding interceptors. No wrapper reads back the incoming native chain. |
| `get_udp_channel_outgoing_interceptors(&self) -> Option<Ref<AeronUdpChannelInterceptorBindings>>` | safe | — | — | Keep your own list when adding interceptors. No wrapper reads back the outgoing native chain. |
| — | — | `get_untethered_linger_timeout(&self) -> Option<Duration>` | safe |  |
| `run_storage_checks(&self, u64) -> Result<i32, AeronCError>` | safe | `run_storage_checks(&self, u64) -> Result<i32, AeronCError>` | unsafe | Needs `internals`. Needs an initialised driver. The driver runs these checks itself. |
| `set_agent_on_start_function(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_agent_on_start_function(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| — | — | `set_conductor_cycle_threshold(&self, Duration)` | safe |  |
| `set_conductor_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Conductor, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_conductor_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Conductor, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_conductor_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Conductor, strategy). Carry over the role’s existing settings. |
| `set_congestion_control(&self) -> Result<(), AeronCError>` | safe | `set_congestion_control(&self)` | safe | Set before use. Late calls can succeed without effect. |
| `set_driver_termination_hook(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_driver_termination_hook(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_driver_termination_validator(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_driver_termination_validator(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| `set_duty_cycle_tracker(&self, DutyCycleRole, T) -> Result<(), AeronCError>` | safe | `set_duty_cycle_tracker(&self, DutyCycleRole, T)` | safe | Set before use. Late calls can succeed without effect. |
| `set_idle_strategy(&self, IdleStrategyRole, T) -> Result<(), AeronCError>` | safe | `DriverIdleStrategies::with(mut self, IdleStrategyRole, impl Into<DriverIdleStrategy>) -> Self` | safe | Pass the role and Rust strategy before with_idle_strategies. |
| `set_multicast_flow_control(&self) -> Result<(), AeronCError>` | safe | `set_multicast_flow_control(&self)` | safe | Set before use. Late calls can succeed without effect. |
| `set_name_resolver(&self) -> Result<(), AeronCError>` | safe | `set_name_resolver(&self)` | safe | Set before use. Late calls can succeed without effect. |
| — | — | `set_name_resolver_threshold(&self, Duration)` | safe |  |
| — | — | `set_native_name_resolver(&self, NativeNameResolver)` | safe |  |
| `set_native_resource_agent_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(NativeResourceAgent, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_native_resource_agent_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(NativeResourceAgent, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_native_transport_bindings(&self, TransportRole, NativeTransportBindings) -> Result<(), AeronCError>` | safe | `set_native_transport_bindings(&self, TransportRole, NativeTransportBindings)` | safe | Set before use. Late calls can succeed without effect. |
| `set_port_manager(&self, PortManagerRole, T) -> Result<(), AeronCError>` | safe | `set_port_manager(&self, PortManagerRole, T)` | safe | Set before use. Late calls can succeed without effect. |
| `set_receive_channel_loss_supplier(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_receive_channel_loss_supplier(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Use an owned handle. Set before use. Late calls can succeed without effect. |
| — | — | `set_receiver_cycle_threshold(&self, Duration)` | safe |  |
| `set_receiver_group_tag(&self, bool, i64) -> Result<i32, AeronCError>` | safe | `set_receiver_group_tag(&self, Option<i64>) -> Result<i32, AeronCError>` | safe | Set before use. Late calls can succeed without effect. |
| `set_receiver_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Receiver, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_receiver_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Receiver, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_receiver_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Receiver, strategy). Carry over the role’s existing settings. |
| — | — | `set_resolver_bootstrap_neighbor_resolution_interval(&self, Duration) -> Result<i32, AeronCError>` | safe |  |
| `set_resolver_name(&self, &CStr) -> Result<i32, AeronCError>` | safe | `new_with_resolver_name(&CStr, DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Pass the name and idle strategies when creating the context. |
| `set_send_channel_loss_supplier(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | `set_send_channel_loss_supplier(&self, Option<F>) -> Result<Option<SharedHandler<F>>, AeronCError>` | safe | Needs `internals`. Use an owned handle. Set before use. Late calls can succeed without effect. |
| — | — | `set_sender_cycle_threshold(&self, Duration)` | safe |  |
| `set_sender_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Sender, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_sender_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Sender, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_sender_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Sender, strategy). Carry over the role’s existing settings. |
| `set_shared_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Shared, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_shared_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Shared, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_shared_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(Shared, strategy). Carry over the role’s existing settings. |
| `set_sharednetwork_idle_strategy(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(SharedNetwork, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_sharednetwork_idle_strategy_init_args(&self, &CStr) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(SharedNetwork, strategy). Include the settings in the variant. Select a C plug-in through the role environment variable. |
| `set_sharednetwork_idle_strategy_kind(&self, AeronIdleStrategyKind) -> Result<i32, AeronCError>` | safe | `with_idle_strategies(DriverIdleStrategies) -> Result<Self, AeronCError>` | safe | Use .with(SharedNetwork, strategy). Carry over the role’s existing settings. |
| `set_thread_affinity_on_start(&self)` | safe | `set_thread_affinity_on_start(&self) -> Result<(), AeronCError>` | safe | Set before use. Late calls can succeed without effect. |
| `set_udp_channel_incoming_interceptors(&self, &AeronUdpChannelInterceptorBindings) -> Result<i32, AeronCError>` | unsafe | `add_incoming_interceptor(&self) -> Result<(), AeronCError>` | safe | Add a typed Rust interceptor. Adding one interceptor cannot replace the whole native chain or install a prebuilt chain. |
| `set_udp_channel_outgoing_interceptors(&self, &AeronUdpChannelInterceptorBindings) -> Result<i32, AeronCError>` | unsafe | `add_outgoing_interceptor(&self) -> Result<(), AeronCError>` | safe | Add a typed Rust interceptor. Adding one interceptor cannot replace the whole native chain or install a prebuilt chain. |
| `set_unicast_flow_control(&self) -> Result<(), AeronCError>` | safe | `set_unicast_flow_control(&self)` | safe | Set before use. Late calls can succeed without effect. |
| — | — | `set_untethered_linger_timeout(&self, Option<Duration>) -> Result<i32, AeronCError>` | safe |  |
| — | — | `with_dir(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_name_resolver_init_args(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_resolver_bootstrap_neighbor(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_resolver_interface(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_resolver_name(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| `apply_cgroup_cpuset_affinity(&self) -> Result<(), AeronCError>` | safe | `apply_cgroup_cpuset_affinity(&self) -> Result<(), AeronCError>` | safe | Same declaration. Invalid CPUs for active threads fail. Unused roles are ignored. |

Call these before you create the client or driver, as before. A call that comes too late may now return no error and have no effect: `add_incoming_interceptor`, `add_incoming_interceptor_with_state`, `add_outgoing_interceptor`, `add_outgoing_interceptor_with_state`, `set_client_liveness_timeout_ns`, `set_conductor_cpu_affinity`, `set_conductor_cycle_threshold_ns`, `set_conductor_duty_cycle_tracker`, `set_congestioncontrol_supplier`, `set_connect_enabled`, `set_counters_buffer_length`, `set_counters_free_to_reuse_timeout_ns`, `set_dir`, `set_dir_delete_on_shutdown`, `set_dir_delete_on_start`, `set_dir_warn_if_exists`, `set_driver_timeout_ms`, `set_enable_experimental_features`, `set_error_buffer_length`, `set_file_page_size`, `set_flow_control_group_min_size`, `set_flow_control_group_tag`, `set_flow_control_receiver_timeout_ns`, `set_image_liveness_timeout_ns`, `set_ipc_mtu_length`, `set_ipc_publication_term_window_length`, `set_ipc_term_buffer_length`, `set_loss_report_buffer_length`, `set_low_file_store_warning_threshold`, `set_max_resend`, `set_mtu_length`, `set_multicast_flowcontrol_supplier`, `set_nak_multicast_group_size`, `set_nak_multicast_max_backoff_ns`, `set_nak_unicast_delay_ns`, `set_nak_unicast_retry_delay_ratio`, `set_name_resolver_init_args`, `set_name_resolver_instance`, `set_name_resolver_supplier`, `set_name_resolver_threshold_ns`, `set_name_resolver_time_tracker`, `set_native_resource_agent_cpu_affinity`, `set_network_publication_max_messages_per_send`, `set_perform_storage_checks`, `set_print_configuration`, `set_publication_connection_timeout_ns`, `set_publication_linger_timeout_ns`, `set_publication_reserved_session_id_high`, `set_publication_reserved_session_id_low`, `set_publication_term_window_length`, `set_publication_unblock_timeout_ns`, `set_rcv_initial_window_length`, `set_rcv_status_message_timeout_ns`, `set_re_resolution_check_interval_ns`, `set_receiver_cpu_affinity`, `set_receiver_cycle_threshold_ns`, `set_receiver_duty_cycle_tracker`, `set_receiver_group_consideration`, `set_receiver_io_vector_capacity`, `set_receiver_poll_to_slow_work_ratio`, `set_receiver_port_manager`, `set_receiver_wildcard_port_range`, `set_rejoin_stream`, `set_reliable_stream`, `set_resolver_bootstrap_neighbor`, `set_resolver_bootstrap_neighbor_resolution_interval_ns`, `set_resolver_interface`, `set_resolver_neighbor_resolution_interval_ns`, `set_resolver_neighbor_timeout_ns`, `set_resource_free_limit`, `set_retransmit_unicast_delay_ns`, `set_retransmit_unicast_linger_ns`, `set_self_resolution_interval_ns`, `set_send_to_status_poll_ratio`, `set_sender_cpu_affinity`, `set_sender_cycle_threshold_ns`, `set_sender_duty_cycle_tracker`, `set_sender_io_vector_capacity`, `set_sender_port_manager`, `set_sender_wildcard_port_range`, `set_socket_multicast_ttl`, `set_socket_so_rcvbuf`, `set_socket_so_sndbuf`, `set_socket_tos`, `set_spies_simulate_connection`, `set_stream_session_limit`, `set_term_buffer_length`, `set_term_buffer_sparse_file`, `set_tether_subscriptions`, `set_thread_affinity_fail_on_validation_errors`, `set_thread_affinity_use_cpuset_offsets`, `set_thread_naming`, `set_threading_mode`, `set_timer_interval_ns`, `set_to_clients_buffer_length`, `set_to_conductor_buffer_length`, `set_udp_channel_transport_poller_iteration_threshold`, `set_udp_channel_transport_poller_socket_poll_limit`, `set_unicast_flowcontrol_supplier`, `set_untethered_linger_timeout_ns`, `set_untethered_resting_timeout_ns`, `set_untethered_window_limit_timeout_ns`.

Unchanged, but a `Duration` above about 146 years is now cut to that: `set_client_liveness_timeout`, `set_counters_free_to_reuse_timeout`, `set_driver_timeout`, `set_flow_control_receiver_timeout`, `set_image_liveness_timeout`, `set_nak_multicast_max_backoff`, `set_nak_unicast_delay`, `set_publication_connection_timeout`, `set_publication_linger_timeout`, `set_publication_unblock_timeout`, `set_rcv_status_message_timeout`, `set_re_resolution_check_interval`, `set_resolver_neighbor_resolution_interval`, `set_resolver_neighbor_timeout`, `set_retransmit_unicast_delay`, `set_retransmit_unicast_linger`, `set_self_resolution_interval`, `set_timer_interval`, `set_untethered_resting_timeout`, `set_untethered_window_limit_timeout`.

## `AeronArchiveProxy`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `extend_recording(&self, i64, &CStr, i32, bool, bool, i64) -> bool` | safe | `extend_recording(&self, i64, &CStr, i32, SourceLocation, AutoStop, i64) -> bool` | safe |  |
| `list_recording_subscriptions(&self, i64, i32, i32, &CStr, i32, bool) -> bool` | safe | `list_recording_subscriptions(&self, i64, i32, i32, &CStr, Option<i32>) -> bool` | safe |  |
| `start_recording(&self, &CStr, i32, bool, bool, i64) -> bool` | safe | `start_recording(&self, &CStr, i32, SourceLocation, AutoStop, i64) -> bool` | safe |  |
| `stop_recording_subscription(&self, i64, i64) -> bool` | safe | `stop_recording_subscription(&self, i64, RecordingSubscriptionId) -> bool` | safe |  |
| `stop_replay(&self, i64, i64) -> bool` | safe | `stop_replay(&self, i64, ReplaySessionId) -> bool` | safe |  |

## `AeronArchivePersistentSubscriptionContext`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `with_live_channel(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| — | — | `with_replay_channel(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| `set_aeron(&self, &Aeron) -> Result<i32, AeronCError>` | safe | `set_aeron(&self, &Aeron) -> Result<i32, AeronCError>` | safe | Same declaration. The setter no longer checks whether the context is in use. Replaced values stay alive until this context closes. |
| `set_archive_context(&self, &AeronArchiveContext) -> Result<i32, AeronCError>` | safe | `set_archive_context(&self, &AeronArchiveContext) -> Result<i32, AeronCError>` | safe | Same declaration. The setter no longer checks whether the context is in use. Replaced values stay alive until this context closes. |

Unchanged, but these no longer return an error when the context is already in use: `set_aeron_directory_name`, `set_join_difference_counter`, `set_listener`, `set_live_channel`, `set_live_joined_counter`, `set_live_left_counter`, `set_live_stream_id`, `set_recording_id`, `set_replay_channel`, `set_replay_stream_id`, `set_start_position`, `set_state_counter`.

## `AeronArchiveReplicationParamsBuilder`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `build(self) -> Result<AeronArchiveReplicationParamsOwned, AeronCError>` | safe | `build(self) -> Result<AeronArchiveReplicationParams, AeronCError>` | safe |  |
| `encoded_credentials(mut self, &str) -> Self` | safe | `encoded_credentials(mut self, &[u8]) -> Self` | safe |  |

## `AeronArchiveControlResponsePoller`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `encoded_challenge_buffer(&self) -> &str` | unsafe | `with_encoded_challenge_buffer(&self, impl FnOnce(&[u8]) -> R) -> R` | safe | The closure receives bytes. |
| `encoded_challenge_buffer_owned(&self) -> String` | safe | `encoded_challenge_buffer_owned(&self) -> Vec<u8>` | safe |  |
| `position(&self) -> i64` | safe | `position(&self) -> Option<i64>` | safe |  |
| `recording_id(&self) -> i64` | safe | `recording_id(&self) -> Option<i64>` | safe |  |
| `subscription_id(&self) -> i64` | safe | `subscription_id(&self) -> Option<RecordingSubscriptionId>` | safe |  |
| — | — | `with_error_message(&self, impl FnOnce(&str) -> R) -> R` | safe |  |
| `error_message(&self) -> &str` | unsafe | `error_message(&self) -> &str` | unsafe | Same declaration. Keep the response buffer unchanged throughout the borrow. |

## `RecordingPos`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `find_counter_id_by_recording_id(&AeronCountersReader, i64) -> i32` | safe | `find_counter_id_by_recording_id(&AeronCountersReader, i64, Option<i64>) -> Option<i32>` | safe |  |
| `find_counter_id_by_recording_id_in_archive(&AeronCountersReader, i64, i64) -> i32` | safe | `find_counter_id_by_recording_id(&AeronCountersReader, i64, Option<i64>) -> Option<i32>` | safe | Pass Some(archive_id). None in the result means no counter. |
| `find_counter_id_by_session(&AeronCountersReader, i32) -> i32` | safe | `find_counter_id_by_session(&AeronCountersReader, i32, Option<i64>) -> Option<i32>` | safe |  |
| `find_counter_id_by_session_in_archive(&AeronCountersReader, i32, i64) -> i32` | safe | `find_counter_id_by_session(&AeronCountersReader, i32, Option<i64>) -> Option<i32>` | safe | Pass Some(archive_id). None in the result means no counter. |
| — | — | `find_counter_id_by_stream(&AeronCountersReader, i32, i32, Option<i64>) -> Result<Option<i32>, AeronCError>` | safe | Checks the stream ID too. |
| `get_recording_id_block(&AeronCountersReader, i32, Duration) -> Result<i64, AeronCError>` | safe | `testing::get_recording_id_blocking(&AeronCountersReader, i32, Duration) -> Result<i64, AeronCError>` | safe | In production call AeronArchive::poll_for_recording in your loop. On expiry the test helper returns TimedOut. Only the message retains the last lookup error. |

## `AeronArchiveReplayParamsBuilder`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `follow_live(mut self) -> Self` | safe | `limit(mut self, ReplayLimit) -> Self` | safe | Pass ReplayLimit::FollowLive. |
| `length(mut self, i64) -> Self` | safe | `limit(mut self, ReplayLimit) -> Self` | safe | Pass ReplayLimit::Bytes(n) for positive lengths. Use FollowLive for -1 or Available for -2. |
| `build(self) -> Result<AeronArchiveReplayParams, AeronCError>` | safe | `build(self) -> Result<AeronArchiveReplayParams, AeronCError>` | safe | Same declaration. Rejects non-positive byte limits. |

## `AeronArchiveRecordingSubscriptionDescriptor`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `subscription_id(&self) -> i64` | safe | `subscription_id(&self) -> RecordingSubscriptionId` | safe |  |

## `AeronArchiveAsyncConnect`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `close(self) -> Result<(), AeronCError>` | safe |  |
| `new(&AeronArchiveContext) -> Result<Self, AeronCError>` | safe | `AeronArchiveContext::async_connect(&self) -> Result<AeronArchiveAsyncConnect, AeronCError>` | safe |  |
| `new_with_aeron(&AeronArchiveContext, &Aeron) -> Result<Self, AeronCError>` | safe | `AeronArchiveContext::async_connect(&self) -> Result<AeronArchiveAsyncConnect, AeronCError>` | safe | Set the client with set_aeron first. No second client argument to check against the one attached to the context. |
| `poll_blocking(&self, Duration) -> Result<AeronArchive, AeronCError>` | safe | `poll_blocking(&self, Duration) -> Result<AeronArchive, AeronCError>` | safe | Same declaration. Backoff between polls. A zero timeout polls once, as before. |

## `AeronArchiveReplayParams`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `builder() -> AeronArchiveReplayParamsBuilder` | safe | `builder() -> AeronArchiveReplayParamsBuilder` | safe | Same declaration. Defaults to Available. Use FollowLive to wait for new data. |

## `AeronArchiveRecordingDescriptorPoller`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&AeronArchive, i32) -> Result<Self, AeronCError>` | safe | `new(&AeronArchive, i32, &Handler<H>) -> Result<Self, AeronCError>` | safe |  |
| `poll(&mut self) -> Result<i32, AeronCError>` | safe | `poll(&mut self) -> Result<i32, AeronCError>` | safe | Use an owned handle. |
| `reset(&self, i64, i32, Option<&Handler<H>>) -> Result<(), AeronCError>` | safe | `reset(&self, i64, i32, &Handler<H>)` | safe | Use an owned handle. Clears the dispatch-complete flag for the next request. |

## `AeronArchiveRecordingSignal`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `position(&self) -> i64` | safe | `position(&self) -> Option<i64>` | safe | None for Delete. |
| `signal(&self) -> Option<AeronArchiveClientRecordingSignal>` | safe | `signal(&self) -> Option<RecordingSignal>` | safe | Handles unknown signal codes. |
| `subscription_id(&self) -> i64` | safe | `subscription_id(&self) -> Option<RecordingSubscriptionId>` | safe | None for Delete. |

## `AeronArchiveRecordingSubscriptionDescriptorPoller`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&AeronArchive, i32) -> Result<Self, AeronCError>` | safe | `new(&AeronArchive, i32, &Handler<H>) -> Result<Self, AeronCError>` | safe |  |
| `poll(&mut self) -> Result<i32, AeronCError>` | safe | `poll(&mut self) -> Result<i32, AeronCError>` | safe | Use an owned handle. |
| `reset(&self, i64, i32, Option<&Handler<H>>) -> Result<(), AeronCError>` | safe | `reset(&self, i64, i32, &Handler<H>)` | safe | Use an owned handle. Clears the dispatch-complete flag for the next request. |

## `AeronArchiveReplicationParams`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `encoded_credentials(&self) -> Ref<AeronArchiveEncodedCredentials>` | safe | `encoded_credentials(&self) -> Option<Ref<AeronArchiveEncodedCredentials>>` | safe |  |
| `new(i64, i64, &CStr, &CStr, &CStr, i64, i64, i32, i32, &AeronArchiveEncodedCredentials) -> Result<Self, AeronCError>` | unsafe | `new(i64, i64, &CStr, &CStr, &CStr, i64, i64, i32, i32, &AeronArchiveEncodedCredentials) -> Result<Self, AeronCError>` | safe |  |

## `AeronArchiveEncodedCredentials`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `data(&self) -> &str` | safe | `data(&self) -> &[u8]` | safe |  |
| `new(&CStr, u32) -> Result<Self, AeronCError>` | unsafe | `new(&[u8]) -> Result<Self, AeronCError>` | safe |  |

## `RecordingProgress`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `new(&Aeron, i32) -> Result<Self, AeronCError>` | safe |  |
| — | — | `recording_id(&self) -> i64` | safe |  |

## `RecordingSignal`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `code(self) -> i32` | safe |  |
| — | — | `from_code(i32) -> Option<Self>` | safe |  |

## `AeronArchiveCredentialsFreeFuncCallback`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `handle_aeron_archive_credentials_free_func(&mut self, &AeronArchiveEncodedCredentialsRef)` | safe | `handle_aeron_archive_credentials_free_func(&mut self, Option<&AeronArchiveEncodedCredentialsRef>)` | safe |  |

## `RecordingSubscriptionId`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `get(self) -> i64` | safe |  |

## `extensions::OutgoingPacket`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `drop_as_sent(self) -> i32` | safe | `drop_as_sent(self) -> SendResult` | safe | Return what next.send, drop_as_sent or not_sent gives you, not a number. |
| — | — | `not_sent(self) -> SendResult` | safe | Drops the batch and tells Aeron that it was not sent. |

## `extensions::NameResolver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `do_work(&mut self, i64) -> Result<i32, AeronCError>` | safe | `do_work(&mut self, i64) -> Result<i32, AeronCError>` | safe | Same declaration. Errors reach the driver log and Errors counter. The agent continues. |

## `extensions::IncomingInterceptor`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `on_notification(&mut self, InterceptorNotification) -> i32` | safe | `on_notification(&mut self, InterceptorNotification)` | safe | Remove `-> i32` and the number that you returned. |

## `extensions::NativeTransportBindings`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `from_callbacks(transport table, S) -> Result<Self, AeronCError>` | unsafe | `from_callbacks(transport table, S) -> Self` | unsafe |  |

## `extensions::OutgoingInterceptor`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `on_notification(&mut self, InterceptorNotification) -> i32` | safe | `on_notification(&mut self, InterceptorNotification)` | safe | Remove `-> i32` and the number that you returned. |
| `send(&mut self, OutgoingNext, OutgoingPacket) -> i32` | safe | `send(&mut self, OutgoingNext, OutgoingPacket) -> SendResult` | safe | Return what next.send, drop_as_sent or not_sent gives you, not a number. |

## `extensions::OutgoingNext`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `send(self, OutgoingPacket) -> i32` | safe | `send(self, OutgoingPacket) -> SendResult` | safe | Return what next.send, drop_as_sent or not_sent gives you, not a number. |

## `AeronUriStringBuilder`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `build(&self, usize) -> Result<String, AeronCError>` | safe | `build(&self) -> Result<CString, AeronCError>` | safe |  |
| `build_into(&self, &mut String) -> Result<(), AeronCError>` | safe | `build_into(&self, &mut String) -> Result<(), AeronCError>` | safe | Grows the string to fit. Also accepts borrowed handles. |
| `cc(&self, &str) -> Result<&Self, AeronCError>` | safe | `cc(&self, ChannelCongestionControl) -> Result<&Self, AeronCError>` | safe |  |
| `channel_rcv_timestamp_offset(&self, &str) -> Result<&Self, AeronCError>` | safe | `channel_rcv_timestamp_offset(&self, TimestampOffset) -> Result<&Self, AeronCError>` | safe |  |
| `channel_snd_timestamp_offset(&self, &str) -> Result<&Self, AeronCError>` | safe | `channel_snd_timestamp_offset(&self, TimestampOffset) -> Result<&Self, AeronCError>` | safe |  |
| `fc(&self, &str) -> Result<&Self, AeronCError>` | safe | `fc(&self, ChannelFlowControl) -> Result<&Self, AeronCError>` | safe |  |
| `get(&self, &CStr) -> &str` | unsafe | `param(&self, &CStr) -> Option<&str>` | unsafe | None means absent. Use with_param for a scoped borrow. |
| `get_owned(&self, &CStr) -> String` | safe | `param_owned(&self, &CStr) -> Option<String>` | safe | None means absent. Use with_param for a scoped borrow. |
| `gtag(&self, &str) -> Result<&Self, AeronCError>` | safe | `gtag(&self, i64) -> Result<&Self, AeronCError>` | safe |  |
| `linger_timeout(&self, i64) -> Result<&Self, AeronCError>` | safe | `linger_timeout_ns(&self, i64) -> Result<&Self, AeronCError>` | safe | Keep the integer in nanoseconds. |
| `linger_timeout_duration(&self, Duration) -> Result<&Self, AeronCError>` | safe | `linger_timeout(&self, Duration) -> Result<&Self, AeronCError>` | safe | Keep passing a Duration. The integer form ends in _ns. |
| `media_rcv_timestamp_offset(&self, &str) -> Result<&Self, AeronCError>` | safe | `media_rcv_timestamp_offset(&self, TimestampOffset) -> Result<&Self, AeronCError>` | safe |  |
| `nak_delay(&self, i64) -> Result<&Self, AeronCError>` | safe | `nak_delay_ns(&self, i64) -> Result<&Self, AeronCError>` | safe | Keep the integer in nanoseconds. |
| `nak_delay_duration(&self, Duration) -> Result<&Self, AeronCError>` | safe | `nak_delay(&self, Duration) -> Result<&Self, AeronCError>` | safe | Keep passing a Duration. The integer form ends in _ns. |
| `prefix(&self, &str) -> Result<&Self, AeronCError>` | safe | `spy(&self) -> Result<&Self, AeronCError>` | safe | For other prefixes pass the prefix key and text to put_str. |
| `session_id(&self, &str) -> Result<&Self, AeronCError>` | safe | `session_id(&self, SessionId) -> Result<&Self, AeronCError>` | safe |  |
| `sprint_as_string(&self, usize) -> Result<String, AeronCError>` | safe | `build(&self) -> Result<CString, AeronCError>` | safe |  |
| `sprint_into(&self, &mut String) -> Result<i32, AeronCError>` | safe | `build_into(&self, &mut String) -> Result<(), AeronCError>` | safe |  |
| `untethered_linger_timeout(&self, i64) -> Result<&Self, AeronCError>` | safe | `untethered_linger_timeout_ns(&self, i64) -> Result<&Self, AeronCError>` | safe | Keep the integer in nanoseconds. |
| `untethered_linger_timeout_duration(&self, Duration) -> Result<&Self, AeronCError>` | safe | `untethered_linger_timeout(&self, Duration) -> Result<&Self, AeronCError>` | safe | Keep passing a Duration. The integer form ends in _ns. |
| `untethered_resting_timeout(&self, i64) -> Result<&Self, AeronCError>` | safe | `untethered_resting_timeout_ns(&self, i64) -> Result<&Self, AeronCError>` | safe | Keep the integer in nanoseconds. |
| `untethered_resting_timeout_duration(&self, Duration) -> Result<&Self, AeronCError>` | safe | `untethered_resting_timeout(&self, Duration) -> Result<&Self, AeronCError>` | safe | Keep passing a Duration. The integer form ends in _ns. |
| `untethered_window_limit_timeout(&self, i64) -> Result<&Self, AeronCError>` | safe | `untethered_window_limit_timeout_ns(&self, i64) -> Result<&Self, AeronCError>` | safe | Keep the integer in nanoseconds. |
| `untethered_window_limit_timeout_duration(&self, Duration) -> Result<&Self, AeronCError>` | safe | `untethered_window_limit_timeout(&self, Duration) -> Result<&Self, AeronCError>` | safe | Keep passing a Duration. The integer form ends in _ns. |
| — | — | `with_param(&self, &CStr, impl FnOnce(&str) -> R) -> Option<R>` | safe |  |

## `AeronCnc`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `client_liveness_timeout(&self) -> Result<i64, AeronCError>` | safe | `client_liveness_timeout(&self) -> Result<Duration, AeronCError>` | safe |  |
| — | — | `client_liveness_timeout_ns(&self) -> Result<i64, AeronCError>` | safe |  |
| `get_to_driver_heartbeat_ms(&self) -> Result<i64, AeronCError>` | safe | `driver_heartbeat_ms(&self) -> Option<i64>` | safe | None means the driver has shut down. |
| `to_driver_heartbeat(&self) -> i64` | safe | `driver_heartbeat_ms(&self) -> Option<i64>` | safe | None means the driver has shut down. |

## `AeronUri`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_diver_uri_publication_params(&self, &AeronDriverUriPublicationParams, &AeronDriverConductor, bool) -> Result<i32, AeronCError>` | safe | — | — | The driver derives these settings when you register the channel. No standalone publication parameter calculation with a driver conductor. The conductor wrapper is gone. |
| `aeron_driver_uri_subscription_params(&self, &AeronDriverUriSubscriptionParams, &AeronDriverConductor) -> Result<i32, AeronCError>` | safe | — | — | The driver derives these settings when you register the channel. No standalone subscription parameter calculation with a driver conductor. The conductor wrapper is gone. |
| `parse(&self, usize, &CStr) -> Result<i32, AeronCError>` | safe | `parse(&self, usize, &CStr) -> Result<i32, AeronCError>` | safe | Needs `internals`. Use an owned handle. Frees the previous parameters on reuse. |
| `parse_decimal(&CStr, *mut c_longlong) -> Result<i32, AeronCError>` | unsafe | `parse_decimal(&CStr, *mut c_longlong) -> Result<i32, AeronCError>` | unsafe | Needs `internals`. Same declaration. Invalid text gives Validation with its own message. |

## `AeronCError`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `driver_code(&self) -> Option<AeronDriverErrorCode>` | safe | Why the media driver refused a request. |
| `get_last_err_message(&self) -> &str` | unsafe | `get_last_err_message_owned(&self) -> String` | safe | Copies the message. Use with_last_err_message for a closure. |
| `kind(&self) -> AeronErrorType` | safe | `kind(&self) -> AeronErrorType` | safe | No longer `const`. Match the native cause, a client error or Validation on failed calls. |
| — | — | `native_code(&self) -> Option<i32>` | safe |  |
| `message(&self) -> Option<&str>` | safe | `message(&self) -> Option<&str>` | safe | Same declaration. Failed calls capture their message before another error can overwrite it. |

## `AeronAsyncDestination`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_exclusive_publication_async_add_destination(&Aeron, &AeronExclusivePublication, &CStr) -> Result<Self, AeronCError>` | safe | `AeronExclusivePublication::async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_exclusive_publication_async_destination_poll(&self) -> Result<i32, AeronCError>` | safe | `poll(&self) -> Result<Option<()>, AeronCError>` | safe | Ok(None) means pending. Some(()) means complete. |
| `aeron_exclusive_publication_async_remove_destination(&Aeron, &AeronExclusivePublication, &CStr) -> Result<Self, AeronCError>` | safe | `AeronExclusivePublication::async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_exclusive_publication_async_remove_destination_by_id(&Aeron, &AeronExclusivePublication, i64) -> Result<Self, AeronCError>` | safe | `AeronExclusivePublication::async_remove_destination_by_id(&self, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_publication_async_add_destination(&Aeron, &AeronPublication, &CStr) -> Result<Self, AeronCError>` | safe | `AeronPublication::async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_publication_async_destination_poll(&self) -> Result<i32, AeronCError>` | safe | `poll(&self) -> Result<Option<()>, AeronCError>` | safe | Ok(None) means pending. Some(()) means complete. |
| `aeron_publication_async_remove_destination(&Aeron, &AeronPublication, &CStr) -> Result<Self, AeronCError>` | safe | `AeronPublication::async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_publication_async_remove_destination_by_id(&Aeron, &AeronPublication, i64) -> Result<Self, AeronCError>` | safe | `AeronPublication::async_remove_destination_by_id(&self, i64) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_subscription_async_add_destination(&Aeron, &AeronSubscription, &CStr) -> Result<Self, AeronCError>` | safe | `AeronSubscription::async_add_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |
| `aeron_subscription_async_destination_poll(&self) -> Result<i32, AeronCError>` | safe | `poll(&self) -> Result<Option<()>, AeronCError>` | safe | Ok(None) means pending. Some(()) means complete. |
| `aeron_subscription_async_remove_destination(&Aeron, &AeronSubscription, &CStr) -> Result<Self, AeronCError>` | safe | `AeronSubscription::async_remove_destination(&self, &CStr) -> Result<AeronAsyncDestination, AeronCError>` | safe | Start on the parent without a client argument. Then call poll(). |

## `testing::EmbeddedArchiveMediaDriverProcess`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `aeron_all_jar() -> io::Result<PathBuf>` | safe |  |
| — | — | `aeron_dir(&self) -> &str` | safe |  |
| — | — | `archive_dir(&self) -> &str` | safe |  |
| `build_and_start(&str, &str, &str, &str, &str) -> io::Result<Self>` | safe | `start_in(impl AsRef<Path>, impl AsRef<Path>, &str, &str, &str) -> io::Result<Self>` | safe | Supply roots. Read the actual paths with aeron_dir() and archive_dir(). Cannot choose exact directories. Supply the jar separately. The helper no longer builds it. |
| — | — | `control_request_channel(&self) -> &str` | safe |  |
| — | — | `control_response_channel(&self) -> &str` | safe |  |
| `kill_all_java_processes() -> io::Result<ExitStatus>` | safe | — | — | Drop each test process to stop its child. No single call stops all registered Archive children and returns the last exit status. |
| — | — | `recording_events_channel(&self) -> &str` | safe |  |
| `run_aeron_stats(&self) -> Result<Child>` | safe | — | — | Run aeron-stat against the directory from aeron_dir(). No helper spawns the statistics command and returns Child. |
| `start(&str, &str, &str, &str, &str) -> io::Result<Self>` | safe | `start_in(impl AsRef<Path>, impl AsRef<Path>, &str, &str, &str) -> io::Result<Self>` | safe | Supply roots. Read the actual paths with aeron_dir() and archive_dir(). Cannot choose exact directories. |
| `archive_connect(&self) -> Result<(AeronArchive, Aeron), io::Error>` | safe | `archive_connect(&self) -> Result<(AeronArchive, Aeron), io::Error>` | safe | Same declaration. A timeout returns an error instead of panicking. |

## `AeronUriParams`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_uri_find_param_value(*const native URI parameters, &CStr) -> &str` | unsafe | `aeron_uri_find_param_value(*const native URI parameters, &CStr) -> Option<String>` | unsafe | Needs `internals`. |
| `aeron_uri_get_bool(&self, &CStr) -> Result<bool, AeronCError>` | safe | `aeron_uri_get_bool(&self, &CStr) -> Result<Option<bool>, AeronCError>` | safe | Needs `internals`. |
| `aeron_uri_get_int32(&self, &CStr) -> Result<i32, AeronCError>` | safe | `aeron_uri_get_int32(&self, &CStr) -> Result<Option<i32>, AeronCError>` | safe | Needs `internals`. |
| `aeron_uri_get_int64(&self, &CStr, i64) -> Result<i64, AeronCError>` | safe | `aeron_uri_get_int64(&self, &CStr) -> Result<Option<i64>, AeronCError>` | safe | Needs `internals`. |
| `aeron_uri_get_timeout(&self, &CStr) -> Result<u64, AeronCError>` | safe | `aeron_uri_get_timeout(&self, &CStr) -> Result<Option<Duration>, AeronCError>` | safe | Needs `internals`. |
| — | — | `aeron_uri_get_timeout_ns(&self, &CStr) -> Result<Option<u64>, AeronCError>` | safe | Needs `internals`. |

## `AeronErrorType`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `is_retryable(&self) -> bool` | safe | `is_retryable(&self) -> bool` | safe | Same declaration. Also true while the driver still closes the address that you ask for. |
| `to_string(&self) -> &str` | safe | `as_str(&self) -> &str` | safe | Use as_str for static text. Display supplies the allocating to_string(). |

## `testing`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `find_counter_id_by_session_blocking(&AeronCountersReader, i32, Duration) -> Result<i32, AeronCError>` | safe | `find_counter_id_by_session_blocking(&AeronCountersReader, i32, Option<i64>, Duration) -> Result<i32, AeronCError>` | safe | For tests. |
| `find_counter_id_by_session_in_archive_blocking(&AeronCountersReader, i32, i64, Duration) -> Result<i32, AeronCError>` | safe | `find_counter_id_by_session_blocking(&AeronCountersReader, i32, Option<i64>, Duration) -> Result<i32, AeronCError>` | safe | For tests. Pass Some(archive_id) before the timeout. |
| `find_unused_udp_port(u16) -> Option<u16>` | safe | `find_unused_udp_port(u16) -> Option<u16>` | safe | Available with all features. Starts at a process offset and skips reserved ports. |
| — | — | `find_unused_udp_ports(u16) -> Option<[u16; N]>` | safe |  |
| `set_panic_hook()` | safe | — | — | Install your test hook with std::panic::set_hook. No bundled hook formats a backtrace for the IDE and aborts the process. |
| — | — | `wait_for_recording(&AeronArchive, i32, i32, Duration) -> Result<RecordingProgress, AeronCError>` | safe | For tests. Blocks. In production call AeronArchive::poll_for_recording in your loop. |
| — | — | `wait_for_recording_id(&AeronArchive, i64, Duration) -> Result<RecordingProgress, AeronCError>` | safe | For tests. Blocks. In production call AeronArchive::poll_for_recording_id in your loop. |

## `AeronLossReporter`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `read(&[u8], &Handler<F, P>) -> usize` | safe | `read(&[u8], &Handler<F, P>) -> usize` | unsafe | Use the corresponding AeronCnc loss_reporter_read method for a managed mapping. |
| `read_fn(&[u8], F) -> usize` | safe | `read_fn(&[u8], F) -> usize` | unsafe | Use the corresponding AeronCnc loss_reporter_read method for a managed mapping. |

## `AeronAgentRunner`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_agent_close(&self) -> Result<i32, AeronCError>` | unsafe | — | — | Run your own work and idle loop. Arrange cleanup yourself. |
| `aeron_agent_init(&self, &CStr, *mut c_void, Option<&Handler<F, P>>, work callback, close callback, Option<&Handler<F, P>>) -> Result<i32, AeronCError>` | unsafe | — | — | Run your own work and idle loop. No Rust wrapper wires start, work, idle and close handlers into a runner. |
| `aeron_agent_start(&self) -> Result<i32, AeronCError>` | safe | — | — | Run your own work and idle loop. Start the thread yourself. |
| `aeron_agent_stop(&self) -> Result<i32, AeronCError>` | safe | — | — | Run your own work and idle loop. Provide your own stop signal and join. |
| `new(&CStr, *mut c_void, *mut c_void, *mut c_void, start callback, work callback, close callback, idle callback, thread, bool, u8) -> Result<Self, AeronCError>` | unsafe | — | — | Run your own work and idle loop. No constructor for a native agent runner. |
| `running(&self) -> bool` | safe | — | — | Run your own work and idle loop. Track running state yourself. |

## `AeronCncMetadata`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `client_liveness_timeout(&self) -> i64` | safe | `client_liveness_timeout(&self) -> Duration` | safe |  |
| — | — | `client_liveness_timeout_ns(&self) -> i64` | safe |  |
| `load_from_file(&str) -> Result<Self, AeronCError>` | safe | `load_from_file(&CStr) -> Result<Option<Self>, AeronCError>` | safe |  |
| `read_from_file(&CString, impl FnMut(&AeronCncMetadataRef)) -> Result<(), AeronCError>` | safe | `read_from_file(&CStr, impl FnOnce(&AeronCncMetadataRef) -> R) -> Result<Option<R>, AeronCError>` | safe |  |

## `ControlledFragmentAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `reserve_session_buffer(&mut self, i32, usize) -> Result<(), AeronCError>` | safe |  |

## `FragmentAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `reserve_session_buffer(&mut self, i32, usize) -> Result<(), AeronCError>` | safe |  |

## `testing::EmbeddedDriver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `launch_with_context(AeronDriverContext) -> Result<Self, AeronCError>` | safe |  |
| `stop(mut self)` | safe | `stop(self) -> Result<(), AeronCError>` | safe |  |

## `AeronAsyncAddCounter`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&Aeron, i32, &[u8], &str) -> Result<Self, AeronCError>` | safe | `Aeron::async_add_counter(&self, i32, &[u8], &str) -> Result<AeronAsyncAddCounter, AeronCError>` | safe | Create the request on its client. Poll the returned request. |
| `poll_blocking(&self, Duration) -> Result<AeronCounter, AeronCError>` | safe | `poll_blocking(&self, Duration) -> Result<AeronCounter, AeronCError>` | safe | Same declaration. Backoff between polls. A zero timeout polls once, as before. |

## `AeronAsyncAddExclusivePublication`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&Aeron, &CStr, i32) -> Result<Self, AeronCError>` | safe | `Aeron::async_add_exclusive_publication(&self, &CStr, i32) -> Result<AeronAsyncAddExclusivePublication, AeronCError>` | safe | Create the request on its client. Poll the returned request. |
| `poll_blocking(&self, Duration) -> Result<AeronExclusivePublication, AeronCError>` | safe | `poll_blocking(&self, Duration) -> Result<AeronExclusivePublication, AeronCError>` | safe | Same declaration. Backoff between polls. A zero timeout polls once, as before. |

## `AeronAsyncAddPublication`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&Aeron, &CStr, i32) -> Result<Self, AeronCError>` | safe | `Aeron::async_add_publication(&self, &CStr, i32) -> Result<AeronAsyncAddPublication, AeronCError>` | safe | Create the request on its client. Poll the returned request. |
| `poll_blocking(&self, Duration) -> Result<AeronPublication, AeronCError>` | safe | `poll_blocking(&self, Duration) -> Result<AeronPublication, AeronCError>` | safe | Same declaration. Backoff between polls. A zero timeout polls once, as before. |

## `AeronAsyncAddSubscription`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&Aeron, &CStr, i32, Option<&Handler<F, SharedCallback>>, Option<&Handler<F, SharedCallback>>) -> Result<Self, AeronCError>` | safe | `Aeron::async_add_subscription_with_handlers(&self, &CStr, i32, Option<&Handler<F, SharedCallback>>, Option<&Handler<F, SharedCallback>>) -> Result<AeronAsyncAddSubscription, AeronCError>` | safe | Create the request on its client. Poll the returned request. |
| `poll_blocking(&self, Duration) -> Result<AeronSubscription, AeronCError>` | safe | `poll_blocking(&self, Duration) -> Result<AeronSubscription, AeronCError>` | safe | Same declaration. Backoff between polls. A zero timeout polls once, as before. |

## `AeronControlledFragmentClosureAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `reserve_session_buffer(&mut self, i32, usize) -> Result<(), AeronCError>` | safe |  |

## `AeronFragmentClosureAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `reserve_session_buffer(&mut self, i32, usize) -> Result<(), AeronCError>` | safe |  |

## `AeronImageControlledFragmentAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `with_capacity(T, usize) -> Result<Self, AeronCError>` | safe |  |

## `AeronImageFragmentAssembler`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `with_capacity(T, usize) -> Result<Self, AeronCError>` | safe |  |

## `EmbeddedMediaDriver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `join(mut self) -> Result<(), AeronCError>` | safe | `stop_and_join(self) -> Result<(), AeronCError>` | safe | The old join requested stop first. wait only waits. |
| `stop(&self)` | safe | `request_stop(&self)` | safe | Signal without joining. |
| — | — | `stop_flag(&self) -> Arc<AtomicBool>` | safe |  |
| — | — | `wait(mut self) -> Result<(), AeronCError>` | safe |  |

## `Free functions`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `find_unused_udp_port(u16) -> Option<u16>` | safe | `testing::find_unused_udp_port(u16) -> Option<u16>` | safe | The scan starts at a process offset and skips reserved test ports. It can skip the first free port. Scan with is_udp_port_available if order matters. |
| `is_udp_port_available(u16) -> bool` | safe | `testing::is_udp_port_available(u16) -> bool` | safe | Same loopback bind probe. |
| `persistent_subscription_builder() -> Result<PersistentSubscriptionBuilder, AeronCError>` | safe | `PersistentSubscriptionBuilder::new() -> Result<Self, AeronCError>` | safe | Construct the builder directly. |
| — | — | `run_aeronmd(impl IntoIterator<Item = OsString>) -> Result<i32, NulError>` | safe |  |

## `testing::DataInRangeLoss`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `disable(&self)` | safe |  |
| — | — | `enable(&self)` | safe |  |
| — | — | `frames_dropped(&self) -> i32` | safe |  |
| — | — | `install(&self, &AeronDriverContext) -> Result<(), AeronCError>` | safe |  |
| — | — | `new(i32, i32, Range<i32>, &CStr) -> Self` | safe |  |

## `testing::SetupAtPositionLoss`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `disable(&self)` | safe |  |
| — | — | `enable(&self)` | safe |  |
| — | — | `install(&self, &AeronDriverContext) -> Result<(), AeronCError>` | safe |  |
| — | — | `new(i32, i32, i32, i32, &CStr) -> Self` | safe |  |
| — | — | `setups_dropped(&self) -> i32` | safe |  |

## `AeronIdleStrategyKind`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `default_init_args(&self) -> &str` | safe | — | — | Choose NativeIdleStrategy directly. Sleeping used 1 ms and Backoff used DEFAULT_BACKOFF. No public string conversion for the default arguments. |
| `default_init_args_c(&self) -> &CStr` | safe | — | — | Choose NativeIdleStrategy directly. Sleeping used 1 ms and Backoff used DEFAULT_BACKOFF. No public C string conversion for the default arguments. |
| `name(&self) -> &str` | safe | — | — | Choose NativeIdleStrategy directly. Sleeping used 1 ms and Backoff used DEFAULT_BACKOFF. No public string conversion for the loader name. |
| `name_c(&self) -> &CStr` | safe | — | — | Choose NativeIdleStrategy directly. Sleeping used 1 ms and Backoff used DEFAULT_BACKOFF. No public C string conversion for the loader name. |

## `CallbackPolicy`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `is_in_use(&Self::Cell<T>) -> bool` | safe | `try_lock(&Self::Cell<T>) -> Option<Self::Guard<T>>` | safe | Test for None and drop any guard promptly. Implement try_lock in custom policies. |

## `logbuffer`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `compute_position(i32, i32, usize, i32) -> i64` | safe |  |
| — | — | `compute_term_begin_position(i32, usize, i32) -> i64` | safe |  |
| — | — | `compute_term_id_from_position(i64, usize, i32) -> i32` | safe |  |
| — | — | `compute_term_offset_from_position(i64, usize) -> i32` | safe |  |

## `AeronCncConstants`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `client_liveness_timeout(&self) -> i64` | safe | `client_liveness_timeout(&self) -> Duration` | safe |  |
| — | — | `client_liveness_timeout_ns(&self) -> i64` | safe |  |

## `AeronPublicationErrorValues`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `error_message(&self) -> [u8; 1usize]` | safe | `error_message(&self) -> &str` | safe | Use an owned handle. Reads the whole message in place. |

## `Ifaddrs`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `ifa_name_owned(&self) -> String` | safe | Needs `internals`. |
| — | — | `with_ifa_name(&self, impl FnOnce(&str) -> R) -> R` | safe | Needs `internals`. |
| `ifa_name(&self) -> &str` | unsafe | `ifa_name(&self) -> &str` | unsafe | Needs `internals`. Same declaration. For a copy use ifa_name_owned. |

## `ManualAeronDriver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `close(self) -> Result<(), AeronCError>` | safe |  |
| — | — | `context(&self) -> Ref<AeronDriverContext>` | safe |  |
| — | — | `name_thread_as_conductor(&self) -> Result<(), AeronCError>` | safe |  |

## `MessageTooLong`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `length(&self) -> usize` | safe |  |
| — | — | `max_length(&self) -> usize` | safe |  |
| — | — | `new(usize, usize) -> Self` | safe | For tests of your own error handling. |

## `WorkCount`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `get(self) -> i32` | safe |  |
| — | — | `is_idle(self) -> bool` | safe |  |
| — | — | `new(i32) -> Self` | safe |  |

## `testing::RecordingProgressExt`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `resolve(&Aeron, Option<i64>, i32, Instant) -> Result<Self, AeronCError>` | safe | For tests. Blocks. |
| — | — | `resolve_recording(&Aeron, Option<i64>, i64, Instant) -> Result<Self, AeronCError>` | safe | For tests. Blocks. |
| — | — | `wait_until(&self, i64, Instant) -> Result<RecordingWait, AeronCError>` | safe | For tests. Blocks. |

## `AeronImageConstants`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&AeronSubscription, &CStr, i64, i64, usize, usize, usize, i32, i32, i32) -> Result<Self, AeronCError>` | unsafe | `new(&AeronSubscription, &CStr, i64, i64, usize, usize, usize, i32, i32, i32) -> Result<Self, AeronCError>` | safe |  |
| `subscription(&self) -> AeronSubscriptionLent` | safe | `subscription(&self) -> Option<AeronSubscriptionLent>` | safe | None in constants that you read after the stream of the image has ended. |

## `AeronPublicationErrorValuesOwned`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `error_message(&self) -> &str` | safe | `AeronPublicationErrorValues::error_message(&self) -> &str` | safe | The owned copy dereferences to this view. Keep the same method syntax. |
| `error_message_bytes(&self) -> &[u8]` | safe | `AeronPublicationErrorValues::error_message_bytes(&self) -> &[u8]` | safe | The owned copy dereferences to this view. Keep the same method syntax. |

## `ChannelStatus`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `code(self) -> i64` | safe |  |
| — | — | `from_code(i64) -> Self` | safe |  |

## `ReplaySessionId`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `get(self) -> i64` | safe |  |
| — | — | `image_session_id(self) -> i32` | safe |  |

## `RunningAeronDriver`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `close(self) -> Result<(), AeronCError>` | safe |  |
| — | — | `context(&self) -> Ref<AeronDriverContext>` | safe |  |

## `AeronAsyncGetNextAvailableSessionId`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_async_next_session_id_poll(&self) -> Result<i32, AeronCError>` | safe | `poll(&self) -> Result<Option<i32>, AeronCError>` | safe | Ok(None) means pending. |

## `AeronIfaddrFuncCallback`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `handle_aeron_ifaddr_func(&mut self, &str, &SockaddrRef, &SockaddrRef, c_uint) -> c_int` | safe | `handle_aeron_ifaddr_func(&mut self, &str, &SockaddrRef, Option<&SockaddrRef>, c_uint) -> c_int` | safe | Needs `internals`. The netmask is optional. |

## `AeronPosition`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(i32, &mut i64) -> Result<Self, AeronCError>` | unsafe | `new(i32, &mut i64) -> Result<Self, AeronCError>` | safe |  |

## `AeronPublicationConstants`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&CStr, i64, i64, i64, usize, usize, usize, usize, i32, i32, i32, i32, i32) -> Result<Self, AeronCError>` | unsafe | `new(&CStr, i64, i64, i64, usize, usize, usize, usize, i32, i32, i32, i32, i32) -> Result<Self, AeronCError>` | safe |  |

## `AeronSubscriptionConstants`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&CStr, image callback, image callback, i64, i32, i32) -> Result<Self, AeronCError>` | unsafe | `new(&CStr, image callback, image callback, i64, i32, i32) -> Result<Self, AeronCError>` | safe |  |

## `AeronSystemCounter`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&CStr, i32) -> Result<Self, AeronCError>` | unsafe | `new(&CStr, i32) -> Result<Self, AeronCError>` | safe |  |

## `AeronUriParam`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `new(&CStr, &CStr) -> Result<Self, AeronCError>` | unsafe | `new(&CStr, &CStr) -> Result<Self, AeronCError>` | safe | Needs `internals`. |

## `ChannelCongestionControl`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| — | — | `as_c_str(&self) -> &CStr` | safe |  |

## `Pollfd`

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `aeron_poll(&self, c_ulong, c_int) -> Result<i32, AeronCError>` | safe | `aeron_poll(&self, c_ulong, c_int) -> Result<i32, AeronCError>` | unsafe | Needs `internals`. Now unsafe, because C trusts the count. |

## Types and constants

| rusteron 0.3.8 | ergo-aeron | What to do |
|---|---|---|
| `AeronArchiveReplicationParamsOwned` | `AeronArchiveReplicationParams` |  |
| `AeronArchiveSourceLocation` | `SourceLocation` |  |
| `AeronAgentRunner` | Your own loop, on a `std::thread` |  |
| `AeronIdleStrategyKind` | `NativeIdleStrategy` |  |
| `PERSISTENT_SUBSCRIPTION_FROM_LIVE` | `StartPosition::Live` |  |
| `PERSISTENT_SUBSCRIPTION_FROM_START` | `StartPosition::Beginning` |  |
| `SOURCE_LOCATION_LOCAL` | `SourceLocation::Local` |  |
| `SOURCE_LOCATION_REMOTE` | `SourceLocation::Remote` |  |
| `MAX_OFFER_PARTS` | `MAX_OFFER_PARTS` | 64, up from 8. |
| `AeronOfferError::Error` | `AeronOfferError::Error` | Holds a `Box<AeronCError>`. Make one with `AeronOfferError::from(error)`. |
| `AeronErrorType::GenericError` | The cause, such as `AeronErrorType::Native(errno)` | A failed call no longer gives it. |
| `AeronErrorType::PublicationError` | The cause, such as `AeronErrorType::Native(errno)` | A failed call no longer gives it. |

New: `RecordingProgress`, `RecordingSignal`, `RecordingSubscriptionId`, `RecordingState`, `extensions::DriverIdleStrategies`, `extensions::DriverIdleStrategy`, `extensions::NativeNameResolver`, `extensions::SendResult`, `testing::DataInRangeLoss`, `testing::SetupAtPositionLoss`, `ManualAeronDriver`, `MessageTooLong`, `WorkCount`, `testing::RecordingProgressExt`, `ChannelStatus`, `ReplaySessionId`, `RunningAeronDriver`, `ChannelCongestionControl`, `AeronClaimError`, `AutoStop`, `ChannelFlowControl`, `BUILD`, `NativeIdleStrategy`, `ReplayLimit`, `ReplayMergeClock`, `SessionId`, `StartPosition`, `TimestampOffset`, `UnknownSystemCounterId`, `extensions::STRATEGY_COUNTER_TYPE_ID`, `testing::RecordingWait`.

Gone, because they are the inside of the client or the driver: `AeronDriverConductor`, `AeronDriverConductorClientCommand`, `AeronDriverConductorDriverCommand`, `AeronDriverConductorProxy`, `AeronDriverContextBindingsClientdEntry`, `AeronDriverManagedResource`, `AeronDriverNativeResourceAgent`, `AeronDriverNativeResourceAgentCommandResult`, `AeronDriverNativeResourceAgentProxy`, `AeronDriverNativeResourceAgentProxyCmdFreeLogBuffer`, `AeronDriverNativeResourceAgentProxyCmdMapLogBuffer`, `AeronDriverNativeResourceAgentProxyCmdParseChannel`, `AeronDriverNativeResourceAgentProxyCmdResolveAddress`, `AeronDriverReceiver`, `AeronDriverReceiverImageEntry`, `AeronDriverReceiverPendingSetupEntry`, `AeronDriverReceiverProxy`, `AeronDriverSender`, `AeronDriverSenderNetworkPublicationEntry`, `AeronDriverSenderProxy`, `AeronDriverUriPublicationParams`, `AeronDriverUriSubscriptionParams`, `Addrinfo`, `AeronAtomicCounter`, `AeronBroadcastDescriptor`, `AeronBroadcastRecordDescriptor`, `AeronBroadcastTransmitter`, `AeronChannelEndpointStatusKeyLayout`, `AeronClient`, `AeronClientTimeout`, `AeronClockCache`, `AeronCongestionControlStrategy`, `AeronCorrelatedCommand`, `AeronCounterCommand`, `AeronCounterLink`, `AeronCounterUpdate`, `AeronCountersManager`, `AeronDataPacketDispatcher`, `AeronDataPacketDispatcherStreamInterest`, `AeronDeque`, `AeronDestinationByIdCommand`, `AeronDestinationCommand`, `AeronDistinctErrorLog`, `AeronDistinctErrorLogObservationList`, `AeronDistinctObservation`, `AeronDlLoadedLibsState`, `AeronDutyCycleStallTracker`, `AeronEndOfLifeResource`, `AeronErrorLogEntry`, `AeronErrorResponse`, `AeronFeedbackDelayGeneratorState`, `AeronFlowControlMaxOptions`, `AeronFlowControlStrategy`, `AeronFlowControlStrategySupplierFuncTableEntry`, `AeronFlowControlTaggedOptions`, `AeronGetNextAvailableSessionIdCommand`, `AeronHeartbeatTimestampKeyLayout`, `AeronImageBuffersReady`, `AeronImageMessage`, `AeronInt64CounterMap`, `AeronInt64ToPtrHashMap`, `AeronInt64ToTaggedPtrEntry`, `AeronInt64ToTaggedPtrHashMap`, `AeronIpcPublication`, `AeronIpcPublicationEntry`, `AeronLingerResourceEntry`, `AeronLocalSockaddrKeyLayout`, `AeronLossDetector`, `AeronLossDetectorGap`, `AeronLossGenerator`, `AeronMpscRb`, `AeronNamedInterface`, `AeronNetworkPublication`, `AeronNetworkPublicationEntry`, `AeronNextAvailableSessionIdResponse`, `AeronOperationSucceeded`, `AeronParsedAddress`, `AeronParsedInterface`, `AeronPublicationBuffersReady`, `AeronPublicationCommand`, `AeronPublicationError`, `AeronPublicationImage`, `AeronPublicationImageConnection`, `AeronPublicationImageEntry`, `AeronPublicationLink`, `AeronRbDescriptor`, `AeronRbRecordDescriptor`, `AeronReceiveChannelEndpoint`, `AeronReceiveChannelEndpointEntry`, `AeronReceiveDestination`, `AeronReceiveDestinationEntry`, `AeronRejectImageCommand`, `AeronRemoveCounterCommand`, `AeronRemovePublicationCommand`, `AeronRemoveSubscriptionCommand`, `AeronRetransmitAction`, `AeronRetransmitHandler`, `AeronSendChannelEndpoint`, `AeronSendChannelEndpointEntry`, `AeronSpscConcurrentArrayQueue`, `AeronSpscRb`, `AeronStaticCounterCommand`, `AeronStaticCounterResponse`, `AeronStreamPositionCounterKeyLayout`, `AeronSubscribable`, `AeronSubscribableListEntry`, `AeronSubscriptionCommand`, `AeronSubscriptionLink`, `AeronSubscriptionReady`, `AeronSystemCounters`, `AeronTerminateDriverCommand`, `AeronTetherablePosition`, `AeronUdpChannel`, `AeronUdpChannelAsyncParse`, `AeronUdpChannelDataPaths`, `AeronUdpChannelIncomingInterceptor`, `AeronUdpChannelInterceptorBindings`, `AeronUdpChannelOutgoingInterceptor`, `AeronUdpDestinationEntry`, `AeronUdpDestinationTracker`, `AeronWildcardPortManager`, `Mmsghdr`. The types that end in `Ref`, `Callback` or `Logger` for them are gone too. The raw types are in `ergo_aeron::bindings`.

## Calls that need the `internals` feature

Whole types: `AeronClientRegisteringResource`, `AeronDataHeader`, `AeronDataHeaderAsLongs`, `AeronErrorHeader`, `AeronFrameHeader`, `AeronIdleStrategy`, `AeronIfaddrFuncCallback`, `AeronIpcChannelParams`, `AeronLogbufferMetadata`, `AeronMappedBuffer`, `AeronMappedRawLog`, `AeronNakHeader`, `AeronOptionHeader`, `AeronPerThreadError`, `AeronResolutionHeader`, `AeronResolutionHeaderIpv4`, `AeronResolutionHeaderIpv6`, `AeronResponseSetupHeader`, `AeronRttmHeader`, `AeronSendChannelLossSupplierFuncCallback`, `AeronSendChannelLossSupplierFuncLogger`, `AeronSetupHeader`, `AeronStatusMessageHeader`, `AeronStatusMessageOptionalHeader`, `AeronStrToPtrHashMapForEachFuncCallback`, `AeronStrToPtrHashMapForEachFuncLogger`, `AeronUdpChannelParams`, `AeronUri`, `AeronUriParam`, `AeronUriParams`, `AeronUriParseCallbackCallback`, `Ifaddrs`, `In6Addr`, `InAddr`, `Iovec`, `Msghdr`, `Pollfd`, `Sockaddr`, `Timespec`.

- `Aeron`: `agent_on_start_load`, `close_socket`, `config_parse_duration_ns`, `config_parse_inferable_boolean`, `config_parse_int32`, `config_parse_int64`, `config_parse_size64`, `config_parse_uint32`, `config_parse_uint64`, `config_prop_warning`, `delete_file`, `digit_count`, `err_append`, `err_clear`, `err_set`, `error_code_str`, `file_exists`, `file_length`, `file_resolve`, `find_interface`, `find_unicast_interface`, `flow_control_calculate_retransmission_length`, `format_date`, `format_duration_ns`, `format_number_to_locale`, `format_size64`, `format_source_identity`, `format_to_hex`, `free`, `ftell`, `getsockopt`, `interface_parse_and_resolve`, `ip_addr_resolver`, `ipc_publication_location`, `ipv4_addr_resolver`, `ipv4_netmask_from_prefixlen`, `ipv6_addr_resolver`, `is_directory`, `logbuffer_check_page_size`, `logbuffer_check_term_length`, `lookup_interfaces`, `lookup_interfaces_from_ifaddrs`, `micro_sleep`, `mkdir_recursive`, `msync`, `mutex_destroy`, `mutex_init`, `mutex_lock`, `mutex_unlock`, `nano_sleep`, `net_init`, `netutil_get_so_buf_lengths`, `network_publication_location`, `open_file_append`, `parse_bool`, `parse_duration_ns`, `parse_get_line`, `parse_port_range`, `parse_size64`, `randomised_int32`, `realpath`, `recvmsg`, `res_header_entry_length`, `sendmsg`, `set_errno`, `set_getifaddrs`, `set_socket_non_blocking`, `setsockopt`, `socket`, `socket_bind`, `socket_send`, `temp_dir`, `temp_filename`, `thread_get_affinity`, `thread_get_name`, `thread_set_affinity`, `thread_set_name`, `tmpdir`, `try_parse_ipv4`, `try_parse_ipv6`, `udp_port_resolver`, `usable_fs_space`, `usable_fs_space_disabled`
- `AeronArchiveContext`: `conclude`, `idle`, `invoke_aeron_client`, `invoke_error_handler`
- `AeronDriver`: `subscribable_is_active_state`, `uri_get_offset_info`
- `AeronDriverContext`: `aeron_cnc_length`, `aeron_driver_fill_cnc_metadata`, `aeron_driver_validate_unblock_timeout`, `aeron_driver_validate_untethered_timeouts`, `apply_cpuset_affinity`, `bindings_clientd_create_entries`, `bindings_clientd_find`, `bindings_clientd_find_first_free_index`, `run_storage_checks`, `set_send_channel_loss_supplier`, `validate_mtu_length`
- `AeronMappedFile`: `aeron_map_existing_file`, `aeron_map_new_file`, `aeron_map_readonly_file`, `aeron_unmap`
- `AeronPublication`: `image_location`
- `SockaddrStorage`: `aeron_e_cmp`, `aeron_is_addr_multicast`, `aeron_is_wildcard_addr`, `aeron_is_wildcard_port`, `aeron_set_ipv4_wildcard_host_and_port`, `aeron_set_ipv6_wildcard_host_and_port`

## Removed callback slots

The `..Slot` types, which let you replace a callback while it was in use, are gone. Pass a closure to each poll or offer. For a callback that Aeron keeps, change what is inside the `SharedHandler` that the setter returned.

`AeronArchiveCredentialsChallengeSupplierFuncSlot`, `AeronArchiveCredentialsEncodedCredentialsSupplierFuncSlot`, `AeronArchiveCredentialsFreeFuncSlot`, `AeronArchiveDelegatingInvokerFuncSlot`, `AeronArchiveRecordingDescriptorConsumerFuncSlot`, `AeronArchiveRecordingSignalConsumerFuncSlot`, `AeronArchiveRecordingSubscriptionDescriptorConsumerFuncSlot`, `AeronDriverTerminationHookFuncSlot`, `AeronDriverTerminationValidatorFuncSlot`, `AeronAgentCloseFuncSlot`, `AeronAgentDoWorkFuncSlot`, `AeronAgentStartFuncSlot`, `AeronAvailableCounterSlot`, `AeronAvailableImageSlot`, `AeronBlockHandlerSlot`, `AeronCloseClientSlot`, `AeronCongestionControlStrategyInitialWindowLengthFuncSlot`, `AeronCongestionControlStrategyMaxWindowLengthFuncSlot`, `AeronCongestionControlStrategyRttmFuncSlot`, `AeronCongestionControlStrategyRttmSentFuncSlot`, `AeronCongestionControlStrategyShouldMeasureRttFuncSlot`, `AeronControlledFragmentHandlerSlot`, `AeronCountersReaderForeachCounterFuncSlot`, `AeronCountersReaderForeachMetadataFuncSlot`, `AeronDutyCycleTrackerMeasureAndUpdateFuncSlot`, `AeronDutyCycleTrackerUpdateFuncSlot`, `AeronEndOfLifeResourceFreeSlot`, `AeronErrorHandlerSlot`, `AeronErrorLogReaderFuncSlot`, `AeronFlowControlStrategyErrorFuncSlot`, `AeronFlowControlStrategyIdleFuncSlot`, `AeronFlowControlStrategyMaxRetransmissionLengthFuncSlot`, `AeronFlowControlStrategySetupFuncSlot`, `AeronFlowControlStrategySmFuncSlot`, `AeronFlowControlStrategyTriggerSendSetupFuncSlot`, `AeronFprintfHandlerSlot`, `AeronFragmentHandlerSlot`, `AeronIdleStrategyFuncSlot`, `AeronIfaddrFuncSlot`, `AeronInt64CounterMapForEachFuncSlot`, `AeronInt64CounterMapPredicateFuncSlot`, `AeronInt64ToPtrHashMapForEachFuncSlot`, `AeronInt64ToPtrHashMapPredicateFuncSlot`, `AeronInt64ToTaggedPtrHashMapForEachFuncSlot`, `AeronInt64ToTaggedPtrHashMapPredicateFuncSlot`, `AeronLossGeneratorShouldDropFrameDetailedFuncSlot`, `AeronLossGeneratorShouldDropFrameSimpleFuncSlot`, `AeronLossReporterReadEntryFuncSlot`, `AeronNewPublicationSlot`, `AeronNewSubscriptionSlot`, `AeronNotificationSlot`, `AeronPortManagerFreeManagedPortFuncSlot`, `AeronPortManagerGetManagedPortFuncSlot`, `AeronPublicationErrorFrameHandlerSlot`, `AeronQueueDrainFuncSlot`, `AeronRbControlledHandlerSlot`, `AeronRbHandlerSlot`, `AeronReceiveChannelLossSupplierFuncSlot`, `AeronReservedValueSupplierSlot`, `AeronRetransmitHandlerResendFuncSlot`, `AeronSendChannelLossSupplierFuncSlot`, `AeronStrToPtrHashMapForEachFuncSlot`, `AeronTermGapScannerGapDetectedFuncSlot`, `AeronUnavailableCounterSlot`, `AeronUnavailableImageSlot`, `AeronUriHostnameResolverFuncSlot`, `AeronUriParseCallbackSlot`, `CallbackSlot`.

## Low-level calls that now require unsafe

| rusteron 0.3.8 | Safe | ergo-aeron | Safe | What to do |
|---|---|---|---|---|
| `AeronDriverContext::aeron_driver_fill_cnc_metadata(&self)` | safe | `AeronDriverContext::aeron_driver_fill_cnc_metadata(&self)` | unsafe | Needs `internals`. Needs a mapped CnC file. The driver fills it itself. |
| `Ifaddrs::aeron_frees(&self)` | safe | `Ifaddrs::aeron_frees(&self)` | unsafe | Needs `internals`. Free the matching list exactly once. Prefer Aeron::lookup_interfaces. |
| `AeronMappedFile::aeron_is_driver_active_with_cnc(&self, i64, i64, log callback) -> bool` | safe | `AeronMappedFile::aeron_is_driver_active_with_cnc(&self, i64, i64, log callback) -> bool` | unsafe | Keep the whole CnC file mapped and pass a non-null logger. Prefer Aeron::is_driver_active. |
