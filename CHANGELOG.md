# Changelog

## Unreleased

## 0.1.3+aeron.1.54.4 - 2026-12-30

### Added

- **`header.start_position()`** is where a message starts. `position()` is where it ends.
  - From an assembler, both are of the whole message.
- **`header.flags()`** reads the flags in place, without the copy that `get_values()` makes.
- **`client.error_count()`** says how many errors the client has reported.
  - A loop that remembers the count sees new errors, and needs no error handler.
- **`Aeron::check_driver(dir, timeout)`** says why no media driver runs in a directory.
  - No driver yet, or an old heartbeat: the kind is `ClientErrorDriverTimeout`, so look again later.
  - A file that you may not read, or another version: any other kind. Waiting does not help.
- **`client.do_work()`** runs the conductor of a client in invoker mode.
  - With a conductor thread it only looks whether the client is open, so one loop serves both.
  - When the client has closed, its error says why.
- **`StreamCounterKey::from_key(counter_type, key)`** reads which stream a counter belongs to.
  - It gives the session ID, the stream ID and the registration ID.
- **`AeronCError::driver_code()`** says why the media driver refused a request.
  - For example `UnknownHost` or `StorageSpace`.
  - A local URI parse error has no driver code, even when its native code is `-1`.
- **The prelude also has** `cformat!`, `SourceLocation` and `ControlMode`.
- **The [`continue_recording`][continue_recording] example** stops a recording and continues it.
  - A fresh session can continue at the stop position with the same initial term ID, term length
    and MTU.
  - The example retries only transient failures and a session ID clash.

### Changed

- **`AeronErrorHandlerLogger` writes to the log at `error` level.** It was `info`.
- **Embedded drivers refuse `AERON_DIR_DELETE_ON_SHUTDOWN` when enabled.**
  - Unset it and call `context.set_dir_delete_on_shutdown(true)?` after creating the context.
  - The `media_driver` program still accepts the setting and applies it after context creation.

### Fixed

- **A refused media driver could delete the directory of the driver that still runs.**
  - It happened after `AeronDriver::new` failed with `set_dir_delete_on_shutdown(true)`.
  - A bad setting could also trigger deletion while C was creating the context.
  - A context now deletes only a directory that its own driver made.
- **A stream could not be added just after the last one on its address had gone.**
  - The driver needs some milliseconds to close an address, and refuses it until then.
  - `add_subscription` and the other calls that wait now try again until their timeout.
    So does `AeronArchiveContext::connect`.
  - `is_retryable()` is now `true` for this error, so a loop that asks it needs a deadline.
- **The docs left out what these do.**
  - After the Archive refuses or fails to record, it can stay subscribed and never read.
    The publisher then stands still. `archive.try_stop_recording_subscription(id)` ends that.
  - In a loop, use `archive.proxy().stop_recording_subscription(correlation_id, id)`.
    The original subscription ID protects a replacement recording on the same stream.
  - With an error handler on the Archive context, `archive.do_work()` returns no late errors.
  - A subscriber that is killed can hold an IPC publisher for 10 seconds.
  - Aeron ignores a channel setting that it does not know.

[continue_recording]: https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/continue_recording.rs

## 0.1.2+aeron.1.54.4 - 2026-12-25

### Added

- **The guide [Send SBE messages][send_sbe]** writes a message straight into Aeron's log.
  - It uses `try_claim` with codecs from ergo-sbe, and decodes in the poll handler.
  - Its code is a test in `samples/sbe`. ergo-aeron itself still needs only Rust 1.95.
- **The guide [Debug and monitor][debug_and_monitor]** finds what goes wrong on a running system.
  - It goes from the question, such as who holds a publisher back, to the command.
  - `just monitor` opens the terminal view of `ergo-aeron-tools` in a checkout.

### Fixed

- **A listing that the Archive refuses gives the Archive's error code,** such as `ActiveListing`.
  - It was `Unknown`, and only the message said what had happened.
  - This also holds for the `poll` of a descriptor poller.
- **The docs left out what these do.**
  - Each start of a media driver deletes its whole directory: keep nothing else in `AERON_DIR`.
  - `Aeron::main_idle_strategy` sleeps for 16 ms by default: do not call it in a trading loop.
  - `tether=false` drops a slow reader only after 10 to 12 seconds by default.
    By default it comes back 10 seconds later, unless you add `rejoin=false`.
  - The driver never takes back a claim on an `AeronExclusivePublication`.
  - By default a client that runs as another user than its driver fails with
    `CnC file not created`.

[send_sbe]: https://mimran1980.github.io/ergo-aeron/docs/sbe.html
[debug_and_monitor]: https://mimran1980.github.io/ergo-aeron/docs/debug-and-monitor.html

## 0.1.1+aeron.1.54.4 - 2026-12-24

### Added

- **Windows on x86-64**, with prebuilt Aeron libraries.
  - Covers the client, the Archive client, the media driver and the three driver programs.
  - [What differs on Windows](https://mimran1980.github.io/ergo-aeron/BUILD.html#supported-targets)
- **Archive calls that never wait.** Call them on each pass of your loop.
  - `archive.poll_for_recording(stream_id, session_id)` returns a running recording, or `None`.
  - `archive.poll_for_recording_id(..)` does the same by recording ID.
  - `archive.check_open()` fails once the connection to the Archive has ended.
    - After a crash of the Archive this takes about 10 seconds by default.
    - After a clean stop it takes less than a second.
- **Recovery after a failure.**
  - The guide [When something fails][when_something_fails] says what to make
    again and what to keep.
  - The [`failure_recovery`][failure_recovery] example is a service that recovers in one loop.
    It replaces `reconnect`.
  - The [`non_blocking_recording`][non_blocking_recording] example records and publishes
    in one loop.
- **For your tests.**
  - `testing::wait_for_recording` waits until the Archive records a stream.
  - `testing::wait_for_recording_id` does the same by recording ID.
  - `MessageTooLong::new` is public.
- **For monitors and extensions.**
  - `RecordingPos::find_counter_id_by_stream` finds a recording by its stream ID and session ID.
  - `extensions::STRATEGY_COUNTER_TYPE_ID` is the type ID of a flow control strategy's counter.
  - `OutgoingPacket::not_sent()` drops a batch and tells Aeron that it was not sent.
    - With one destination, Aeron sends the data again.
    - With several, a destination that missed it may have to ask with a NAK.

### Changed

- **Functions outside Aeron's public headers need the `internals` feature.**
  - 0.1.0 had them by default.
  - To keep them, add `features = ["internals"]`.
  - It covers sockets, files, threads, idle strategies, setting an error, and parsing of URIs,
    text and numbers.
  - Examples: `Aeron::lookup_interfaces`, `Aeron::parse_size64`, `Aeron::nano_sleep`, `AeronUri`,
    `AeronArchiveContext::conclude`.
  - To read a channel without the feature, use `"aeron:ipc".parse()` with `AeronUriStringBuilder`.
- **Now `unsafe`,** because C does not check what it is given.
  - `AeronArchiveContext::idle` and `invoke_error_handler`
  - `AeronDriverContext::run_storage_checks` and `aeron_driver_fill_cnc_metadata`
  - `Aeron::error_log_read`, `error_log_read_fn` and `error_log_exists`
    - They return the plain value: remove the `?`.
    - `AeronCnc::error_log_read_fn` reads a running driver's log and stays safe.
- **`Aeron::is_driver_active` looks once and never waits.**
  - Call it in your loop before you create a client, which blocks while no driver runs.
  - It needs no `media-driver` feature, and the driver's directory may be read-only.
- **Interceptors return types, not numbers.** A wrong number could crash the media driver.
  - `OutgoingInterceptor::send` returns `SendResult`.
    Return what `next.send(packet)`, `packet.drop_as_sent()` or `packet.not_sent()` gives you.
  - `on_notification` returns nothing: remove `-> i32` and the number.
- **`AeronImageConstants::subscription()` returns an `Option`.**
  - It is `None` in constants that you read after the image's stream has ended. It panicked.
- **`AeronContext::set_publication_error_frame_handler` takes the handler, not an `Option`.**
  - Remove `Some(..)`, and drop a call that passed `None`, which crashed on the first error frame.
  - It returns the handler's `SharedHandler`.
- **The writer of the Docker ticker sample connects again in its loop.**
  - It starts a new recording when the old one has ended.

### Fixed

- **Crashes and panics**
  - `AeronImage::reject` returns an error when the stream has ended.
  - `Aeron::connect_dir` returns an error for a directory with a NUL inside.
  - A request through your own `AeronArchiveProxy` works without an idle strategy in the context.
- **Wrong results**
  - `publication.get_archive_position()` and `get_archive_position_with` check the stream too.
    - They returned another stream's position if both had the same session ID.
    - If two channels match, they return an error.
  - `AeronArchiveReplayParams::default()` asked for a replay of length 0.
    - It now replays from the start and follows the recording.
    - `builder()` stops at what is recorded.
- **Wrong or missing errors**
  - A persistent subscription always gives a failure reason.
  - A replay merge that the Archive refuses gives the Archive's code, such as `UnknownRecording`.
  - `AeronCountersReader` names a counter ID that is out of range.
- **The published crate's tests** compile and run with `cargo test --all-features`.

[when_something_fails]: https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html
[failure_recovery]: https://github.com/mimran1980/ergo-aeron/tree/main/ergo-aeron/examples/failure_recovery
[non_blocking_recording]: https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/non_blocking_recording.rs

## 0.1.0+aeron.1.54.4 - 2026-12-23

The first release of ergo-aeron, a Rust library over Aeron's client, Archive client and media
driver. It is an independent fork of [rusteron](https://github.com/gsrxyz/rusteron) and contains
Aeron 1.54.4.

### What it does

- **Publications and subscriptions** over shared memory (IPC) and UDP.
  - `try_claim` sends without a copy, and polls take no lock.
- **The Aeron Archive:** recording, replay and replication.
  - Persistent subscriptions follow a recording into live messages.
- **A media driver inside your program.**
  - Write flow control, idle strategies, interceptors and transports of your own in Rust.
- **Three programs** in `ergo-aeron-driver`: `aeronmd`, `media_driver` and `aeron-stat`.
  - `aeron-stat` reads a driver's counters, errors and losses.
- **Prebuilt Aeron libraries,** so a build needs no CMake, C compiler or Java.
  - For Apple silicon, x86-64 Linux (glibc and musl) and ARM64 Linux (glibc).
  - The `vendored` feature compiles Aeron from source instead.
- **Test tools** in `ergo_aeron::testing`.
  - A media driver, a Java Archive and controlled packet loss.
- **A tested [guide][reconnecting]** for connecting again after a crash without losing messages.

### What differs from rusteron

The [migration guide][migrating] lists every changed call that people use, and the changes that
the compiler does not show.

- One crate, `ergo-aeron`, replaces the client, archive and media driver crates.
- When the driver stops, the client closes and your program goes on.
  - `AeronContext::exit_on_error` ends the process, as before.
- An error names its cause.
  - `AeronCError::kind()` works for every failed call.
  - `AeronOfferError::MessageTooLong` is for a message that is too long.
- Calls that can have no answer return an `Option`. Fixed choices are enums, not text or numbers.
- Everything on the common paths is safe Rust, also for a driver that you run on your own thread.
- A poll that takes a closure says what the closure gets.
  - `poll_fragments`, `poll_messages` or `poll_block`
- `AeronArchiveContext` has no `set_aeron_directory_name`, which had no effect.
  - Connect your client to the directory.
- `AeronArchiveReplayParams` ends a replay at what is recorded now.
  - Ask for `ReplayLimit::FollowLive` to go on.

### Known issues

These are bugs in Aeron 1.54.4. ergo-aeron takes the fixes with the next Aeron release that has
them.

- A replay over a response channel that the Archive rejects leaks its subscription
  ([aeron#2313](https://github.com/real-logic/aeron/pull/2313)).
- `channel_status()` of IPC and spy streams reads -1 (`ChannelStatus::NoStatus`) instead of active
  ([aeron#2307](https://github.com/real-logic/aeron/pull/2307)).

[migrating]: https://mimran1980.github.io/ergo-aeron/docs/migrating_from_rusteron.html
[reconnecting]: https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#driver-failure-and-reconnecting
