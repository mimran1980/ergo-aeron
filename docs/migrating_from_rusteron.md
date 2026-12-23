# Migrating from rusteron

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/migrating_from_rusteron.html).

## Should you move?

ergo-aeron is an independent fork of [rusteron](https://github.com/gsrxyz/rusteron). If rusteron works for you, you can
stay on it. Both generate their Rust code from Aeron's C API in the same way, and most method names and signatures are
the same.

The main difference is how you get Aeron's C libraries:

| | rusteron | ergo-aeron |
| --- | --- | --- |
| Default build | Compiles Aeron with CMake, and needs Java for the Archive | Links prebuilt libraries. Needs no CMake, C compiler or Java |
| Prebuilt libraries | Opt in with the `static` and `precompile` features. The build downloads them | Cargo fetches them from crates.io like any other crate |

- **Stay on rusteron** if CMake and Java cause you no trouble. Think again when the two projects
  start to differ in something you need.
- **Move to ergo-aeron** if you want a build without CMake or Java, or you are starting a new project.

The rest of this page takes you from rusteron 0.3.8 to ergo-aeron in four steps:

1. [Change the dependencies](#1-change-the-dependencies).
2. [Fix what the compiler shows you](#2-fix-what-the-compiler-shows-you).
3. [Look for what the compiler does not show you](#3-look-for-what-the-compiler-does-not-show-you).
4. [Take the waits out of your loop](#4-take-the-waits-out-of-your-loop), and test a failure.

You can move one program at a time. Programs on both libraries can share a media driver and an Archive. We sent
messages both ways over IPC and UDP, and each library replayed a recording that the other had made.

## 1. Change the dependencies

Replace all the rusteron crates together. One `ergo-aeron` then gives the client, the Archive client and the driver
the same Rust types:

```toml
[dependencies]
ergo-aeron = { version = "0.1", features = ["archive", "media-driver"] }
```

| In rusteron | In ergo-aeron |
| --- | --- |
| `rusteron-client` | `ergo-aeron`, imported as `ergo_aeron` |
| `rusteron-archive` | `ergo-aeron` with the `archive` feature |
| `rusteron-media-driver` | `ergo-aeron` with the `media-driver` feature |
| The `media_driver` program of `rusteron-media-driver` | [`ergo-aeron-driver`](media-driver.md#the-aeronmd-and-media_driver-programs). It now takes `-v`, `-Dname=value` and properties files |
| Features `static`, `precompile`, `precompile-rustls`, `native-tls`, `rustls-tls` | Remove them. Prebuilt static libraries are the default, and Aeron is never linked dynamically |
| Features `backtrace`, `extra-logging`, `log-c-bindings`, `strict-lifecycle` | The same names |
| Feature `build-from-source`, or `RUSTERON_BUILD_FROM_SOURCE` | Feature `vendored`, or `ERGO_AERON_SYS_FROM_SOURCE=1` |
| `RUSTERON_C_MARCH` | `ERGO_AERON_SYS_C_MARCH`. It also selects a source build |
| `RUSTERON_C_LTO` | `ERGO_AERON_SYS_C_LTO`, `full` or `thin` |
| `RUSTERON_CLANG` | `CC`. It names the clang for cross-language LTO, and other C code in your build uses it too |
| Feature `sanitize-address`, or `RUSTERON_SANITIZE` | `ERGO_AERON_SYS_SANITIZE=address` or `thread` |

`ergo_aeron::BUILD` says whether the program uses prebuilt or compiled libraries. [Building](../BUILD.md) has the rest.

**A method is not found?** Methods for sockets, files, URI parsing, number parsing and threads, such as
`Aeron::nano_sleep`, need the `internals` feature. They wrap C functions that Aeron keeps to itself, and can change in any
version. Better use Rust's own `std::fs`, `std::net` and `std::thread`, and
[`AeronUriStringBuilder`](client-guide.md#building-channel-uris) to read a channel. [The
list](rusteron-api-changes.md#calls-that-need-the-internals-feature) has them all.

## 2. Fix what the compiler shows you

These are the calls that most programs use. [Every changed call](rusteron-api-changes.md)
has the complete list, with what is safe and what is `unsafe`.

### Client

| In rusteron | In ergo-aeron |
| --- | --- |
| `Aeron::connect(None)`, `connect(Some(dir))` | `Aeron::connect_default()`, `connect_dir(dir)` |
| `Aeron::new_blocking(&context, timeout)` | `context.set_driver_timeout(timeout)?`, then `Aeron::new(&context)`. A running client also closes when its driver is silent for that long. To wait longer only at the start, call `Aeron::new` again until a deadline |
| `client.add_subscription(uri, id, a, b, timeout)` | `add_subscription(uri, id, timeout)`, or `add_subscription_with_handlers` with the two handlers |
| `client.async_add_subscription(uri, id, a, b)` | `async_add_subscription(uri, id)`, or `async_add_subscription_with_handlers` with the two handlers |
| `AeronAsyncAddPublication::new(&client, ..)` and the other request types | `client.async_add_publication(..)` and the matching method |
| `publication.async_add_destination(&client, uri)`, `async_remove_destination`, `async_remove_destination_by_id` | The same calls without the client, then `poll()` until `Some(())` |
| `publication.offer_with_reserved_value(buffer, supplier)` | `offer_with_supplier(buffer, closure)`, or `offer_reserved(buffer, value)` for one value |
| `offer_raw(buffer, None)`, `offerv(iov, count, None)` | `offer_raw(buffer)`, `offerv(iov, count)`. `offerv`, `offerv_fn` and `append_padding` return `Result<i64, AeronOfferError>` |
| `AeronOfferError::Error(error)`, `map_err(AeronOfferError::Error)?` | `AeronOfferError::from(error)`, or `?` alone in a function that returns `AeronOfferError`. `Error` holds a `Box<AeronCError>` |
| `error.kind()` in a `const` or a `const fn` | `kind()` is no longer `const`. Call it when the program runs |
| `offer_raw(buffer) == AERON_PUBLICATION_BACK_PRESSURED as i64`, and casts of Aeron's other constants | Drop the cast. A constant has the type of the values that you compare it with |
| `try_claim_owned(length)?`, then `claim.commit()?` or `claim.abort()?` | `try_claim(length)?`, then `claim.commit()`, which returns the position, or `claim.abort()` |
| The frame header of a claim, to set the frame's flags | `offer_with_supplier(message, closure)`. The closure gets the whole frame |
| `publication.is_ready()` | Offer, and handle the refusal. For a program that must not send yet: `publication.is_connected() && publication.position_limit() > publication.position()`. An offer can still be refused after that |
| `publication.channel_status() == 1` | `channel_status() == ChannelStatus::Active`. IPC and spies always have `NoStatus`: use `is_connected()` there |
| `poll_fn`, `controlled_poll_fn`, `bounded_poll_fn` and `bounded_controlled_poll_fn` on a subscription, an image or a replay merge | `poll_fragments`, `controlled_poll_fragments`, `bounded_poll_fragments` and `bounded_controlled_poll_fragments` |
| `block_poll_fn` | `poll_block` |
| `header.reserved_value()`, `stream_id()`, `term_id()`, `term_offset()` and `session_id()` as an `Option` | The same calls return the plain number |
| `unsafe { context.get_dir() }` | Unchanged. Safe options: `context.with_dir(f)` (no allocation) or `context.get_dir_owned()` (a copy). |
| `context.aeron_dir()` and other fields of the driver, driver context, archive and archive context | The `get_` method of the same setting, such as `get_dir_owned()` for this one. `get_inner_ref()` still reads any field |
| `Aeron::errcode()?`, `Aeron::version_major()?` and its siblings | The same calls return the plain number |
| `Aeron::errmsg()`, `error.get_last_err_message()` | `Aeron::errmsg_owned()`, `error.get_last_err_message_owned()` |
| `builder.session_id("42")`, `session_id("tag:42")` | `builder.session_id(SessionId::Id(42))`, `SessionId::Tag(42)` |
| `builder.fc("min,g:/2")`, `cc("cubic")` | `builder.fc(ChannelFlowControl::Min { group_min_size: Some(2), timeout: None })`, `cc(ChannelCongestionControl::Cubic)` |
| `builder.gtag("7")`, `media_rcv_timestamp_offset("reserved")` | `builder.gtag(7)`, `media_rcv_timestamp_offset(TimestampOffset::Reserved)`, and the same for the two channel offsets |
| `builder.get_owned(key)`, `with_get(key, f)` | `param_owned(key)`, `with_param(key, f)`, which return `None` for a parameter that is not set |
| `builder.prefix("aeron-spy")` | `builder.spy()` |
| `builder.linger_timeout(ns)` and the other URI times | `builder.linger_timeout_ns(ns)`, or `linger_timeout(duration)` |
| `builder.sprint_into(&mut text)`, `sprint_as_string(n)` | `builder.build_into(&mut text)`, `build()` |
| `cnc.get_to_driver_heartbeat_ms()?`, `cnc.to_driver_heartbeat()` | `cnc.driver_heartbeat_ms()`, which is `None` after the driver has shut down |
| `counters.find_by_type_and_registration_id(type_id, id)`, `find_by_counter_type_and_registration_id` | `counters.find_by_stream_registration_id(type_id, id)`, `find_by_counter_type_and_stream_registration_id`. `find_by_type_id_and_registration_id` finds a counter by its own registration ID and returns `Option<i32>` |
| `counters.get_counter_label(id, max)`, `get_counter_key_str(id)` | `get_counter_label_owned(id, max)`, `get_counter_key_str_owned(id)`. The old names are `unsafe` and return a borrowed `&str` |
| `subscription.local_sockaddrs(..)` | `subscription.local_addresses()?`, which returns every address as a `SocketAddr`. Publications have it too |
| `subscription.resolved_endpoint_as_string(max)`, `try_resolve_channel_endpoint_port_as_string(max)` and their `_into` forms | `resolved_endpoint_owned()`, `resolved_channel_owned()`, which return `None` while unresolved |
| `AeronCncMetadata::load_from_file(dir)?`, `read_from_file(..)?` | The same calls take a `&CStr` and return `Option`, which is `None` while the driver is starting |
| `context.set_publication_error_frame_handler(Some(handler))` | The same call with the handler itself, not `Some(..)`. Drop a call that passed `None` |
| `image_constants.subscription()` | The same call returns `Option`, which is `None` in constants that you read after the stream has ended |
| `cnc.client_liveness_timeout()?`, `params.aeron_uri_get_timeout(key)?` as nanoseconds | The first returns a `Duration`, the second an `Option<Duration>`, which is `None` if the channel does not set it. `client_liveness_timeout_ns` and `aeron_uri_get_timeout_ns` return the numbers |

### Archive

| In rusteron | In ergo-aeron |
| --- | --- |
| `AeronArchiveAsyncConnect::new(&ctx)`, `ctx.aeron_archive_connect(timeout)` | `ctx.async_connect()`, `ctx.connect(timeout)` |
| `AeronArchiveAsyncConnect::new_with_aeron(&context, &client)` | `context.set_aeron(&client)?`, then `context.async_connect()?` |
| `archive_context.get_aeron()` | The same call returns `Option`, which is `None` until `set_aeron`. `archive.aeron()` always has the client |
| `context.set_owns_aeron_client(false)` | Drop the call. Rust always owns the client |
| `start_recording(uri, id, SOURCE_LOCATION_LOCAL, true)` | `start_recording(uri, id, SourceLocation::Local, AutoStop::Enabled)`, and the same for `extend_recording`. Both return a `RecordingSubscriptionId`, which `stop_recording_subscription` and `try_stop_recording_subscription` take. `i64::from(id)` and `RecordingSubscriptionId::from(n)` convert |
| `replay_session_id as i32` | `replay_session_id.image_session_id()`. `start_replay` returns the `ReplaySessionId` that `stop_replay` takes |
| `get_recording_position(id)?`, `get_stop_position(id)?` and `find_last_matching_recording(..)?` with `-1` for none | The same calls return `Option<i64>`. `get_max_recorded_position(id)?` still returns a plain number |
| `signal.subscription_id()`, `signal.position()` | The same calls return `Option`. A `Delete` signal has neither |
| `list_recordings_fn(&mut count, from, limit, f)?` | `let count = list_recordings_fn(from, limit, f)?`. `list_recording_fn`, `list_recordings_for_uri_fn` and `list_recording_subscriptions_fn` lose the count argument too |
| `list_recording_subscriptions(from, limit, uri, stream_id, apply_stream_id, f)` | `list_recording_subscriptions(from, limit, uri, Some(stream_id), f)`, or `None` for every stream. The same for the `_fn` form |
| `unsafe { builder.state_counter(&counter) }` | `builder.state_counter(counter)` transfers ownership |
| `replication_params.encoded_credentials("text")` | `encoded_credentials(b"bytes")` |
| `poll_fn` and `controlled_poll_fn` on a persistent subscription | `poll_messages` and `controlled_poll_messages`. Every poll there returns a `WorkCount` |
| `archive.archive_proxy()` | `archive.proxy()` |
| `RecordingPos::find_counter_id_by_session_in_archive(r, id, archive)` | `find_counter_id_by_session(r, id, Some(archive))`, which returns `Option<i32>`. The same for `find_counter_id_by_recording_id_in_archive`. `find_counter_id_by_recording_id(r, id)` takes a third argument, `None` for any Archive |
| `publication.is_archive_position_with(length)` | `archive.poll_for_recording(stream_id, session_id)?` until it returns a `RecordingProgress`, then its `check()?` in your loop |
| `counters.aeron_archive_recording_pos_find_counter_id_by_recording_id(id, archive)` and the raw calls beside it | The same calls return `Option`. `RecordingPos` has the easier ones |
| `RecordingPos::get_recording_id_block` | [`archive.poll_for_recording(stream_id, session_id)?`](archive-guide.md#waiting-for-a-recording) on each pass of your loop, until it returns a `RecordingProgress`. Then `progress.recording_id()`. It does not block |
| `AeronArchiveReplayMerge::new(.., Aeron::epoch_clock(), 10_000)` | `new(.., Duration::from_secs(10))`, or `new_at` with a `ReplayMergeClock` |
| `persistent_subscription_builder()?` | `PersistentSubscriptionBuilder::new()?`. `live_stream_id`, `replay_stream_id`, `recording_id`, `start_position` and `listener` return the builder, not a `Result`: drop the `?` |
| `start_from_live()?`, `start_from_beginning()?`, `start_position(n)?` | `start_position(StartPosition::Live)`, `StartPosition::Beginning`, `StartPosition::At(n)` |

### Media driver and tests

| In rusteron | In ergo-aeron |
| --- | --- |
| `find_unused_udp_port`, `is_udp_port_available` at the crate root | The same names in `ergo_aeron::testing` |
| `context.set_receiver_group_tag(true, tag)` | `set_receiver_group_tag(Some(tag))`, or `None` for no tag |
| `context.apply_cgroup_cpuset_affinity()?`, then `set_thread_affinity_on_start()` | `set_thread_affinity_on_start()?` alone, after you set the CPUs. Both now fail when a thread cannot run on its CPU |
| `Aeron::is_driver_active(dir, timeout_ms, Some(log))` | `Aeron::is_driver_active(dir, Duration)`, which returns `bool` and never waits |
| `AeronArchiveContext::set_aeron_directory_name(dir)`, which had no effect on a connection | `Aeron::connect_dir(dir)`, then `set_aeron(&client)` |
| `context.set_resolver_name(name)` | `AeronDriverContext::new_with_resolver_name(name, DriverIdleStrategies::default())` |
| `driver.start(false)?` | `let driver = driver.start()?;` |
| `driver.start(true)?`, then `main_do_work` and `main_idle_strategy` | `let driver = driver.start_manual()?;`, then `driver.idle(driver.do_work()?)` |
| `let (stop, handle) = AeronDriver::launch_embedded(ctx, false)` | `let driver = AeronDriver::launch_embedded(ctx)?`, then `stop_and_join()` or a drop. In place of `handle.join()` use `driver.wait()`, and `driver.stop_flag()` gives the flag to another thread. It installs no Ctrl-C handler: add your own |
| `EmbeddedArchiveMediaDriverProcess::build_and_start(aeron_dir, archive_dir, ..)` | `start_in(driver_root, archive_root, ..)`, which makes its own directory in each. Read their paths with `aeron_dir()` and `archive_dir()` |
| `EmbeddedArchiveMediaDriverProcess::kill_all_java_processes()` | Drop the process value, which stops it |

### Driver extensions

| In rusteron | In ergo-aeron |
| --- | --- |
| `OutgoingInterceptor::send` returns `i32` | It returns `SendResult`. Return what `next.send(packet)`, `packet.drop_as_sent()` or `packet.not_sent()` gives you. [Interceptors](driver-extensions.md#interceptors) says which to choose |
| `on_notification` returns `i32`, in both interceptor traits | It returns nothing. Remove `-> i32` and the number |
| `context.set_unicast_flow_control::<T>()?`, `set_name_resolver::<T>()?`, `set_port_manager(..)?` and the other extension setters | Drop the `?` where the compiler refuses it: those setters return nothing. `set_name_resolver_fn`, `set_name_resolver_instance` and the interceptor calls can still fail |

### Callbacks

Callbacks work as before. `Handler`, `SharedHandler` and `Handlers::NONE` keep their names and their meaning, a setter
still takes a closure and returns a `SharedHandler`, and dropping that does not remove the callback. Three things
differ:

- The types that end in `Slot`, for replacing a callback while it is in use, are gone. Change what is inside
  `handler.lock()`.
- Sends take no handler. Use `offer_with_supplier` or `offer_reserved`.
- ergo-aeron records each client error before your error handler runs, and skips the handler while you hold its lock.

### Idle strategies

You choose Aeron's idle strategies when you create a context, with one enum that holds the settings too. The client
and driver contexts have no setters for it any more, because a running client or driver keeps using its strategy.
`AeronArchiveContext` keeps `set_idle_strategy`, for a callback of your own.

| In rusteron | In ergo-aeron |
| --- | --- |
| `context.set_idle_strategy(c"noop")`, `set_idle_strategy_kind(..)` | `AeronContext::with_idle_strategy(NativeIdleStrategy::NoOp)` |
| `set_sender_idle_strategy(c"noop")` and the setters of the other driver roles | `AeronDriverContext::with_idle_strategies(DriverIdleStrategies::default().with(IdleStrategyRole::Sender, NativeIdleStrategy::NoOp))` |
| `set_idle_strategy_init_args(c"1000000")` | `NativeIdleStrategy::Sleeping(Duration::from_millis(1))` |
| `set_idle_strategy_init_args(c"10-20-1000-1000000")` | `NativeIdleStrategy::DEFAULT_BACKOFF`, or `NativeIdleStrategy::Backoff { .. }` for other settings |
| `get_sender_idle_strategy()` and the other name getters | `context.get_idle_strategy(IdleStrategyRole::Sender)`, which returns `Option<NativeIdleStrategy>` |
| Comparing a name to find a driver that would not spin | `context.busy_spins(IdleStrategyRole::Sender)` |

A driver role that you leave out follows its [environment variable](media-driver.md#idle-strategies). You can no
longer choose a C strategy by its symbol name in Rust code.

### Text and ownership

- Text that a setter can change has [three getters](client-guide.md#text-without-hidden-allocations): `get_dir_owned()`,
  `with_dir(closure)` and the `unsafe` `get_dir()`. Text that cannot change, such as `publication.channel()`, still
  comes as a `&str`.
- Credentials are bytes. `AeronArchiveEncodedCredentials::new` and `AeronArchiveReplicationParams::new` are safe and
  copy what you pass.
- In image callbacks, the image offers only its constants, its state and its `position()`. Copy what you need, and
  poll on the thread that owns the subscription.
- The persistent subscription builder takes its counters by value. Read a counter's ID first if you need it later.
- A claim borrows its publication, so one struct cannot own both. If the publication is in a `RefCell`, borrow it in
  the caller and pass that borrow to the function that claims.
- `AeronArchiveReplayMerge::new` takes `&mut subscription`. Drop the merge before you poll the subscription directly.

### Where unsafe still applies

| Call | What you must ensure |
| --- | --- |
| `context.set_use_conductor_agent_invoker(true)` | You set it before `Aeron::new` and never change it. Every client call and drop happens [on one thread](thread-safety.md#client-agent-invoker). If your crate forbids `unsafe`, put this one call in a small crate of its own |
| `AeronExclusivePublication::offer_block` | The buffer is aligned to 4 bytes and holds complete frames. Each one, the last too, is padded to a multiple of 32 bytes. For a plain message use `offer` |
| `AeronCountersReader::foreach_metadata`, `AeronLossReporter::read`, `Aeron::error_log_read`, `error_log_read_fn`, `error_log_exists` | The memory is the driver's complete file or log. `AeronCnc` reads the loss report and the error log without `unsafe` |
| `local_sockaddrs`, and `Pollfd::aeron_poll` of the `internals` feature | The count is not larger than your array. For addresses, `local_addresses()` is safe |
| `AeronArchiveContext::set_credentials_supplier` | The C functions stay valid. The safe form is `set_credentials_supplier_handler` |
| `close_now()`, `from_ptr` and the methods of `AeronBufferClaim` | No other handle uses the object, and it is still alive. The safe forms are `close()` and `try_claim` |

The driver's internal agents, queues and proxies have no Rust wrapper. Use the
[extension traits](driver-extensions.md), or the raw functions in `ergo_aeron::bindings`.

## 3. Look for what the compiler does not show you

These still compile, and then do something else. Look for each one before you run the program.

| What you had | What happens now | What to do |
| --- | --- | --- |
| `error.kind() == GenericError` or `PublicationError` | **Never matches a failed call.** `kind()` now names the cause, for example `Native(22)` for `EINVAL` | Search for both names. The compiler warns about them in plain code, but not in text. Match the cause. For a message that is too long, match `AeronOfferError::MessageTooLong`. A test that makes the error itself passes either way, so test a call that really fails |
| No error handler, so a lost driver ended the process | **The client closes and the process goes on.** A receive loop without a check or a time limit then polls nothing for ever | Call `client.check_open()` in a receive loop that runs for ever, or `context.exit_on_error()?` before you create the client. The second prints the same line and exits with the same status as before |
| A log search or an alert for `Aeron error -1: GenericError` | It finds nothing. The number and the name are now those of the cause, such as `Aeron error 1000: ClientErrorDriverTimeout` | Search for the new text. In code, compare `kind()` and not text |
| `error == other_error`, or a comparison with an error that you made yourself | The cause must be equal too, not only the code | Compare `kind()` or `code` |
| `context.get_error_handler().is_some()`, to see if you set a handler | Always true, because ergo-aeron records errors itself | Test that your handler runs |
| An error from a context setter that you called too late | No error, and perhaps no effect | Set everything before `Aeron::new` or `AeronDriver::new` |
| A replay from `AeronArchiveReplayParams::builder()` with no length | It ends at what is recorded now. In rusteron it went on with the live recording. An empty recording is an error | Add `.limit(ReplayLimit::FollowLive)` to follow. See [replay limits](archive-guide.md#replay-limits) |
| `AeronArchiveReplayParams::default()` | It replays from the start and follows the live recording. In rusteron it asked for a replay of length 0 | Use `builder()` to choose where it ends |
| A test that records a UDP publication without a receiver, on the test Archive | The publication is not connected, as in production | Add `ssc=true` to its channel |
| The result of a persistent subscription poll, used as a number of messages | It also counts other steps | Count in the closure |
| A blocking `add_publication` or `add_subscription` | One timeout covers everything, and a timeout of zero sends nothing. It tries again only when Aeron's command buffer is full, and returns any other error at once | Check that your timeout is long enough for the whole call |
| Aeron's C code compiled for the CPU of the build machine, with `-march=native` | The C code is compiled for the oldest CPU of the architecture, such as `x86-64`, so that it runs on every host | For the old behaviour, enable `vendored` and set `ERGO_AERON_SYS_C_MARCH=native`. For other hosts, name [the oldest CPU that you deploy on](cross-language-lto.md#cpu-target) |
| A debug build with unoptimised C code | The C code is optimised in debug builds too, so the timing between your program and the driver changes | See the next row. For unoptimised C code, set `ERGO_AERON_SYS_C_DEBUG=1` |
| A `SystemTime` compared with a timestamp from the driver | The driver's clock can be a tick behind `SystemTime`. The driver now starts faster, so its start time can be earlier than a time that you read just before | Read your time with `Aeron::epoch_clock()`, which is the same clock |
| A persistent subscription with another client than its archive context | It was an error. Now it puts its own client on that context | Give each one an archive context of its own, with `PersistentSubscriptionBuilder::new_with_aeron` |
| `build_into` or `get_counter_label_into` with a string that is too small | It was an error, or cut the text. Now the string grows, which allocates | Reserve enough before a busy loop |
| A lint rule or a script that names `rusteron_client` or another old crate | It matches nothing, and passes | Search your `clippy.toml`, scripts and CI for the old names |

Compiling the C code for the CPU changed little: about 3 ns for a call at most, in [our
measurements](../BENCHMARKS.md#c-code-for-any-cpu-or-for-yours) on one x86-64 and one Arm CPU.

## 4. Take the waits out of your loop

Some calls wait for the media driver or the Archive. At the start of a program that is fine. In the loop of a service it
stops all your streams, so call these there:

| Waits | On each pass of your loop |
| --- | --- |
| `Aeron::new` and `connect_dir`, while no driver runs | `Aeron::is_driver_active(dir, timeout)`. Create the client when it returns `true` |
| `add_publication`, `add_subscription`, `add_counter` | `async_add_publication(..)` and its siblings once, then their `poll()` |
| `ctx.connect(timeout)` for the Archive | `ctx.async_connect()` once, then its `poll()`. If the Archive is on your host, set the response channel `aeron:ipc?control-mode=response`, or `async_connect` itself waits for the driver |
| A sleep, or a wait of your own, until the Archive records | `archive.poll_for_recording(stream_id, session_id)`. The waits in `ergo_aeron::testing` are for tests |
| `start_recording`, `extend_recording` and the other Archive requests | `archive.proxy()` has them too, and only sends. `archive.do_work()` returns a refusal |
| `build()` of a persistent subscription | Build it before the loop. In the loop, give it the four counters that you added with [`async_add_counter`](failure-recovery.md#no-step-waits) |

Look for a failure on each pass too. A poll does not show one: on a dead client it returns 0 for ever.

```rust
use ergo_aeron::*;
use std::error::Error;
use std::time::Instant;

fn on_each_pass(
    client: &Aeron,
    archive: &AeronArchive,
    publication: &AeronExclusivePublication,
    recording: &mut Option<RecordingProgress>,
    deadline: Instant,
) -> Result<(), Box<dyn Error>> {
    client.check_open()?; // Fails when the media driver has gone
    archive.check_open()?; // Fails when the Archive has gone
    if recording.is_none() {
        archive.do_work()?; // Returns the refusal of an Archive that cannot record
        *recording = archive.poll_for_recording(publication.stream_id(), publication.session_id())?;
        if recording.is_none() && Instant::now() > deadline {
            return Err("the Archive does not record".into());
        }
    }
    Ok(())
}
```

Then kill the media driver and the Archive in a test, and see what your program does. [When something
fails](failure-recovery.md) says what to make again and what to keep, with an example service that you can copy.
