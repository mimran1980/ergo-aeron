# Changelog

## Unreleased

## 0.1.1+aeron.1.54.4 - 2026-12-23

### Added

- Windows on x86-64 (`x86_64-pc-windows-msvc`): the client, the Archive client, the media driver and the three driver
  programs, with prebuilt Aeron libraries. See [what differs
  there](https://mimran1980.github.io/ergo-aeron/BUILD.html#supported-targets).
- `archive.poll_for_recording(stream_id, session_id)` looks once for a running recording and returns its
  `RecordingProgress`, or `None`. It never waits, so call it on each pass of your loop. `poll_for_recording_id` does it by
  recording ID.
- The [`non_blocking_recording`](https://github.com/mimran1980/ergo-aeron/blob/main/ergo-aeron/examples/non_blocking_recording.rs)
  example, a state machine for a service: it connects to an Archive on its own host, records and publishes in one loop.
  No step of the loop waits for an answer. Creating the client blocks, so the example does it before the loop.
- `archive.check_open()` says whether the connection to the Archive still lives. It never waits and takes no answer off the
  connection, so call it on each pass of your loop, as you call `client.check_open()`.
- [When something fails](https://mimran1980.github.io/ergo-aeron/docs/failure-recovery.html): what to make again and what to
  keep after each failure. The
  [`failure_recovery`](https://github.com/mimran1980/ergo-aeron/tree/main/ergo-aeron/examples/failure_recovery) example is a
  service that does it in one loop, also while it connects again. No step waits for an answer. The one that creates a
  client takes some milliseconds.
- For your tests, `testing::wait_for_recording(&archive, stream_id, session_id, timeout)` waits until the Archive records
  a stream. `wait_for_recording_id` does it by recording ID. If there is no recording, the error says why when time permits.
- `RecordingPos::find_counter_id_by_stream` finds a recording by its stream ID and session ID.
- `OutgoingPacket::not_sent()` drops a batch in an outgoing interceptor and tells Aeron that it was not sent. If the
  channel has one destination, Aeron sends the data again by itself. With several, a destination that missed it can have
  to ask with a NAK.
- `MessageTooLong::new` is public, so that you can make an `AeronOfferError::MessageTooLong` in your own tests.
- `extensions::STRATEGY_COUNTER_TYPE_ID` is the type ID of a flow control strategy's counter, so that a monitor can find
  it.
- In a checkout, `just benchmark-embedded-ping-pong-rust-profiler` (macOS) and `just benchmark-ipc-throughput-rust-profiler`
  (Linux) run a benchmark for a profiler. The embedded Rust benchmarks start their own media driver by
  default.

### Changed

- The methods and types for C functions that Aeron does not declare in its public headers need the new `internals`
  feature: sockets, files, URI parsing, text and number parsing, threads and idle strategies, and setting an error.
  Examples are `Aeron::lookup_interfaces`, `Aeron::parse_size64`, `Aeron::nano_sleep`, `AeronUri` and
  `AeronArchiveContext::conclude`. 0.1.0 had them by default. To keep them, add `features = ["internals"]`.
  `AeronUriStringBuilder` reads a channel without it, with `"aeron:ipc".parse()`. The Archive proxy and pollers, the CnC
  file, the loss report, the error log, the counters and the driver's settings stay as they are.
- `AeronArchiveContext::idle` and `invoke_error_handler`, now of the `internals` feature, are `unsafe`: C calls a
  callback that a new context does not have.
- `Aeron::error_log_read`, `error_log_read_fn` and `error_log_exists` are `unsafe`, because C trusts the lengths in the
  buffer. `AeronCnc::error_log_read_fn` reads a running driver's log and stays safe.
- `Aeron::is_driver_active` looks once and never waits, so you can call it in a loop before you create a client, which
  blocks while no driver runs. It no longer needs the `media-driver` feature, and it works where the driver's directory is
  read-only.
- The [`failure_recovery`](https://github.com/mimran1980/ergo-aeron/tree/main/ergo-aeron/examples/failure_recovery) example
  replaces `reconnect`. The writer of the Docker ticker sample connects again in its loop, and waits for no answer there. The
  other examples wait with an idle strategy, not with a sleep.
- `AeronImageConstants::subscription()` returns an `Option`. It is `None` in constants that you read after the stream of
  the image has ended.
- `OutgoingInterceptor::send` returns `SendResult<'a>`, not `i32`. Return what `next.send(packet)`,
  `packet.drop_as_sent()` or `packet.not_sent()` gives you. A wrong number, such as a count of bytes, made the media
  driver read past the end of an array.
- `on_notification` of `OutgoingInterceptor` and `IncomingInterceptor` returns nothing: remove `-> i32` and the returned
  number. A negative number for a removal made the media driver use memory that it had freed.
- `AeronContext::set_publication_error_frame_handler` takes the handler, not an `Option`, and returns its
  `SharedHandler`: remove `Some(..)`, and drop a call that passed `None`. `None` crashed the program when an error frame
  arrived.

### Fixed

- On Windows, `Aeron::realpath` says why a path has no absolute form. It gave the text of an unrelated error.
- `AeronCountersReader` names a counter ID that is out of range in its error. The error had the message of whatever
  failed before.
- A request through your own `AeronArchiveProxy` no longer crashes when the publication refuses it and the context has no
  idle strategy. The context gets Aeron's default one.
- `AeronImage::reject` returns an error when the stream has ended. It crashed the program. `subscription()` on the constants
  of such an image panicked.
- `publication.get_archive_position()` and `get_archive_position_with` check the stream too. They returned another stream's
  position if both streams had the same session ID. If two channels match, they return an error.
- A persistent subscription always gives a failure reason. It gave code 0 and no text when its recording had stopped
  while the live stream went on.
- `Aeron::connect_dir` returns an error for a directory with a NUL inside. It panicked.
- A replay merge that the Archive refuses gives the Archive's error code, such as `UnknownRecording`. It gave the code of
  a system error, such as 5 for an I/O error.
- `AeronArchiveReplayParams::default()` asked for a replay of length 0. It gives Aeron's defaults: a replay from the
  start that follows the recording. `builder()` stops at what is recorded.
- The tests of the crate from crates.io compile and run with `cargo test --all-features`.

## 0.1.0+aeron.1.54.4 - 2026-12-23

The first release of ergo-aeron, a Rust library over Aeron's client, Archive client and media driver. It is an
independent fork of [rusteron](https://github.com/gsrxyz/rusteron) and contains Aeron 1.54.4.

### What it does

- Publications and subscriptions over shared memory (IPC) and UDP, with sends that copy nothing (`try_claim`) and
  polls that take no lock.
- Recording, replay and replication with the Aeron Archive, and persistent subscriptions that follow a recording into live
  messages.
- A media driver inside your program, with flow control, idle strategies, interceptors and transports of your own in Rust.
- Three programs in `ergo-aeron-driver`: `aeronmd`, `media_driver` and `aeron-stat`, which reads a driver's counters,
  errors and losses.
- Prebuilt Aeron libraries for Apple silicon, x86-64 Linux (glibc and musl) and ARM64 Linux (glibc). A build needs no
  CMake, C compiler or Java. The `vendored` feature compiles Aeron from source instead.
- A media driver, a Java Archive and controlled packet loss for your tests, in `ergo_aeron::testing`.
- A tested [guide](https://mimran1980.github.io/ergo-aeron/docs/client-guide.html#driver-failure-and-reconnecting) and
  example for connecting again after a driver or Archive crash without losing messages.

### What differs from rusteron

ergo-aeron grew out of rusteron. The [migration
guide](https://mimran1980.github.io/ergo-aeron/docs/migrating_from_rusteron.html)
lists every changed call that people use, and the changes that the compiler does not show.

- One crate, `ergo-aeron`, replaces the client, archive and media driver crates.
- When the driver stops, the client closes and your program goes on. `AeronContext::exit_on_error` ends the process,
  as before.
- An error names its cause: `AeronCError::kind()` for every failed call, and `AeronOfferError::MessageTooLong` for a
  message that is too long.
- Calls that can have no answer return an `Option`, and fixed choices are enums, not text or numbers.
- Everything on the common paths is safe Rust, also for a driver that you run on your own thread.
- A poll that takes a closure says what the closure gets: `poll_fragments`, `poll_messages` or `poll_block`.
- `AeronArchiveContext` has no `set_aeron_directory_name`, which had no effect. Connect your client to the directory.
- `AeronArchiveReplayParams` ends a replay at what is recorded now, unless you ask for `ReplayLimit::FollowLive`.

### Known issues

These are bugs in Aeron 1.54.4. ergo-aeron takes the fixes with the next Aeron release that has them.

- A replay over a response channel that the Archive rejects leaks its subscription
  ([aeron#2313](https://github.com/real-logic/aeron/pull/2313)).
- `channel_status()` of IPC and spy streams reads -1 instead of active, which is `ChannelStatus::NoStatus`
  ([aeron#2307](https://github.com/real-logic/aeron/pull/2307)).
