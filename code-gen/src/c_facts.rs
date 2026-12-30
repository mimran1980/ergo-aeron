//! What Aeron's headers do not say about its C functions and types, found by reading the C source.
//!
//! This is the only place that names a C function or type to treat it in its own way, except for the
//! handles in `thread_safety.rs`. The generating code asks for a property, such as
//! `method.failure()`.
//!
//! A new Aeron version has a function whose wrapper comes out wrong. Take the first that fits:
//!
//! 1. A rule. What makes the function different is often in its signature, its argument names or its
//!    docs already. Write the rule where the generator makes the decision. It also covers the next
//!    function of that kind.
//! 2. A hand-written method, when no other function behaves like it. Put it in `aeron_custom.rs`,
//!    `aeron_custom_archive.rs` or `ergo-aeron/src/media_driver`. It replaces the generated method of
//!    the same name. If its name differs, give it `#[doc(alias = "aeron_...")]` with the C name.
//! 3. A fact here, when only the C source says it. State what Aeron does, not what the generator should
//!    print, and say in a comment why it is true if that is not plain. A `*` in a row's name stands
//!    for the part that differs within a family. Only a fact that makes a wrapper `unsafe` or adds to
//!    its docs may have one, because a later Aeron can add a function to the family.
//!
//! A few rows are not facts but decisions of ours, such as a better name. They come last in each list.

use crate::string_views::StringView;
use crate::{CHandler, CWrapper, Method};
use FnFact::*;
use TypeFact::*;

/// A fact about a C function
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FnFact {
    // What it returns
    /// It fails only for a null argument, which the wrappers never pass (a test checks the C
    /// source). A busy loop or a message handler calls it, so its error keeps C's raw status: with
    /// code there that copies C's message and frees it, the compiler stopped inlining the loop
    /// around a poll. An `_init` with this fact also gives its type a `default()`.
    NeverFails,
    /// It returns -1 for text that it cannot parse, or for a counter ID out of range, and sets no
    /// error, so C's message would be that of an earlier failure
    FailsSilently,
    /// For a refused request its error code is the number in the Archive's answer, 0 to 16, which C
    /// does not map to its codes from 200. A replay merge's response poller still holds that
    /// answer. A listing has no other failure with a code in that range
    SetsAnswerNumber,
    /// It writes its output whenever it succeeds, so the wrapper need not zero it first. Other calls
    /// can succeed without an output, such as the lookup of a parameter that a URI does not have
    WritesOutput,
    /// Its output is this C constant when there is no value, which its docs do not say
    NullOutput(&'static str),
    /// It returns NULL in ordinary use. Nothing in the header tells it from a pointer that is always
    /// there
    NullResult,
    /// How long the text that it returns lives. Without this, the wrapper copies the text
    Text(StringView),
    /// It cuts text that does not fit, and nothing says how long the whole text is. aeron_custom.rs
    /// has the forms that try a larger buffer
    CutsText,

    // What it does with its arguments and callbacks
    /// A panic of its handler may pass through it: it saves the position only after the handler
    /// returns, so the next poll delivers again from the last saved position. Any other function
    /// gets a callback that catches the panic. A missing entry is safe but adds a catch
    Unwinds,
    /// It only reads what the Archive has sent already. Every other call of the
    /// [`TypeFact::ArchiveRequests`] type that returns a status waits for an answer
    SendsNothing,
    /// It neither reads nor keeps its pointer argument
    IgnoresPointer,
    /// It replaces the addresses in the mapping record that it gets before it uses them. It may read
    /// the requested length, but never follows the previous address
    SetsAddresses,
    /// C closes its partial context on failure and can delete another driver's directory
    DeletesDirectoryOnInitFailure,
    /// Safe on the client conductor thread while another thread polls. Image callbacks lend their
    /// subscription and image to that thread, and any other safe method of a lent type exists only
    /// on the owning handle: polls and `reject` read the subscriber position without
    /// synchronisation, and `is_connected` and `image_count` move the image list on, which lets
    /// the conductor free a list the polling thread may still be reading. Each function with this
    /// fact reads only fields fixed at creation, counters or acquire loads. A missing entry is
    /// safe, as the method then needs the owning handle
    ConductorSafe,
    /// It does not check this argument, and breaks if it is not so. The wrapper checks it first,
    /// which covers all that the rules about lengths and arrays would otherwise ask of the caller
    Needs(&'static str, Need),

    // What it asks of the caller: the `# Safety` text
    /// It trusts its input beyond what the wrapper can check, though its signature is that of a
    /// safe call
    Trusts(&'static str),
    /// It has a raw pointer argument with this contract
    RawPointer(&'static str),
    /// It ends the life of something that the owning handle also ends, which its name does not
    /// show. A safe form tracks the ownership
    EndsLife(&'static str),

    // What is wrong with its docs
    /// Its docs leave this out. A safe call has a contract the wrapper cannot check, and breaking it
    /// needs a caller working against the documented use. Or the call is slower than it looks:
    /// `Cost:`
    Undocumented(&'static str),
    /// Its docs in the header do not match the source. These do. A row goes when Aeron corrects them
    WrongDocs(&'static str),

    // Not facts about Aeron but decisions of ours, which its source cannot prove
    /// Its name without the C prefix would mislead. This one does not
    MisleadingName(&'static str),
    /// Every program gets it, though its header is mostly of use to Aeron itself (see `internals.rs`)
    ForPrograms,
}

/// What a C function needs of an argument. Every check is a length, alignment or `None` test, or a
/// scan of a buffer that C then walks anyway; none is on a hot path
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// C writes at `length - 1` without a check, so an empty buffer is written outside
    NotEmpty,
    /// Room for `AERON_MAX_PATH` bytes, which C writes without a check
    RoomForPath,
    /// C calls the callback without a check
    Callback,
    /// An address with an optional `/prefix`. Delimiters out of order make C copy past the
    /// destination
    AddressWithPrefix,
}

/// A fact about a C type
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypeFact {
    // A callback
    /// C calls it only inside the call that takes it, such as a poll's fragment handler, so a `_fn`
    /// form can take a closure on the stack. C keeps any other callback and calls it later, for
    /// example on the conductor thread, so that one needs a `Handler` that the handle keeps alive
    CalledInside,
    /// A panic may pass from it through C, so it is `extern "C-unwind"`. A test checks that these
    /// are the types that [`FnFact::Unwinds`] functions take
    PanicsThrough,

    // Its fields and empty values
    /// This field, or argument of a callback, holds nothing in ordinary use: a pointer is NULL, and a
    /// number is `AERON_NULL_VALUE`
    CanBeNull(&'static str),
    /// The struct is private to Aeron: its fields are not part of the C API and change between
    /// versions. It gets no field getters. `get_inner_ref` still reads any field
    PrivateFields,
    /// Its C functions accept an empty value. The layout alone cannot tell an optional pointer from
    /// one that C follows without a check
    EmptyIsValid,
    /// A caller allocates it empty, and another handle's call fills it with views into memory that
    /// it does not keep alive. Its own methods then follow those pointers, so they are `unsafe`. The
    /// headers do not separate it from a struct that fills itself, such as a mapped file, or from a
    /// record to read. A test finds each new struct that looks like one, for a review
    OutputSlot,
    /// How long the text in this field lives. Without this, the wrapper copies the text, unless the
    /// record has no functions that could change it
    TextField(&'static str, StringView),
    /// What replaces its text, so what a caller must not do while the text is borrowed: inside the
    /// closure, and with the unsafe form. For these getters, or for all when there are none
    TextChanges(&'static [&'static str], &'static str, &'static str),

    // Its life and its threads
    /// Its agent threads change its fields while they run, so a by-value copy or a pointer follow
    /// can race them. A context is listed with the object that takes it
    RunsThreads,
    /// A C setter takes ownership and C frees it, so `self` must not keep it too. The setter is
    /// `unsafe`, and the getter returns `Option`, as C holds NULL until the setter runs
    FreedByC,
    /// Its close function also frees the objects that it created, whoever still holds them. That of
    /// any other object frees only the object. So a handle closes it only once nothing else uses it
    OwnsChildren,

    // Its functions
    /// Each sends a request to the Archive and waits for the answer, except for
    /// [`FnFact::SendsNothing`]. An error in it has the Archive's own code. The other calls of the
    /// Archive client fail with Aeron's codes
    ArchiveRequests,

    // Not facts about Aeron but decisions of ours, which its source cannot prove
    /// Only the driver has it, and its calls keep the usual rules: the public API in `aeronmd.h`,
    /// and values that Rust extensions and counter readers use. Without this, a type that only the
    /// driver has is one of its internals (see `mark_driver_internals`)
    DriverPublic,
    /// An application has no use for it, so it gets no wrapper
    Unwrapped,
}

const ADDRESS_SPLIT: &str =
    "Supply a well-formed address because out-of-order delimiters can make C copy past the destination.";

const CONTROL_CHANNEL: &str = "Keep the context open throughout the borrow, including inside the closure.
These calls can rewrite both control channels. Avoid them on this context and its clones, even when reconnecting.

- Do not call a setter.
- Do not call `conclude()`.
- Do not connect with `connect()`.
- Do not start a connection with `async_connect()`.";

const ERROR_LOG: &str = "Pass the complete error log of the driver, 8-byte aligned. C trusts the length in each entry, so any other bytes can make it read past the end of the buffer. `AeronCnc` reads the log of a running driver without `unsafe`.";

const FREE: &str =
    "Pass null or the base of a live Aeron allocation as `ptr`. Free it exactly once after all users finish.";

const LOCAL_SOCKADDRS: &str = "C writes each address and a NUL into an iovec's `iov_base`, trusting `iov_len` as its size. Every iovec up to the count must point to `iov_len` writable bytes. `local_addresses` returns the same addresses as text.";

// The Archive keeps the subscription after `startRecordingSession` refuses an image. Without auto stop,
// it also does so in `extendRecordingSession` and after a write error, in `closeRecordingSession`
// (ArchiveConductor.java). Nothing polls the image then, so the driver holds the publisher
const RECORDING_REQUEST: &str = "`Ok` means that the Archive took the request. It starts to record when it sees the publication, and can still refuse at that point. [`Self::do_work`] then returns the reason, or the context's error handler gets it if you set one. So call `do_work` and [`Self::poll_for_recording`] on each pass of your loop, before any other request.

**After such a refusal, and when the recording fails later, call [`Self::try_stop_recording_subscription`]** with the ID that this call returned. Otherwise the Archive can stay a subscriber that never reads, and the publisher gets back pressure.";

const REPLAY_CHANNEL: &str = "Keep the context open throughout the borrow, including inside the closure.

- Do not call a setter on this context or a clone.
- Do not pass this context or a clone to `AeronArchivePersistentSubscription::create()`. Aeron rewrites the replay channel to add `rejoin=false`.";

const RESPONSE: &str = "Keep the poller open throughout the borrow, including inside the closure.
Avoid any call that polls the same response buffer, even through another handle.

- Do not call the poller's `poll()`.
- Do not call `AeronArchive::do_work()`.
- Do not call `poll_for_recording_signals()`.
- Do not call `poll_for_error()`, `poll_for_error_response()` or `poll_for_error_response_as_string()`.
- Do not call `check_for_error_response()`.
- Do not send an archive request that waits for a reply, such as `get_recording_position()`.
- Do not call `AeronArchiveReplayMerge::do_work()` on this archive.
- Do not call the merge's `poll()`.
- Do not call the merge's `poll_fragments()`.";

/// Sorted by name
const FUNCTIONS: &[(&str, &[FnFact])] = &[
    ("aeron_*_local_sockaddrs", &[Trusts(LOCAL_SOCKADDRS)]),
    ("aeron_archive_check_for_error_response", &[SendsNothing]),
    ("aeron_archive_client_version_git_sha", &[Text(StringView::Static)]),
    ("aeron_archive_client_version_text", &[Text(StringView::Static)]),
    // An archive context has no client until `set_aeron`
    ("aeron_archive_context_get_aeron", &[NullResult]),
    (
        "aeron_archive_context_idle",
        &[Trusts(
            "Call this only when the context has an idle strategy. A new context has none until `conclude` or `set_idle_strategy`, and C calls it without a check.",
        )],
    ),
    (
        "aeron_archive_context_invoke_error_handler",
        &[Trusts(
            "Call this only when the context has an error handler, because C calls it without a check.",
        )],
    ),
    (
        "aeron_archive_context_set_credentials_supplier",
        &[Trusts(
            "Each supplier must accept the registered state and return null or credentials that remain valid until `on_free`, since C reads them after the callback returns. Prefer `set_credentials_supplier_handler`.",
        )],
    ),
    // C runs the next three while a request waits for its answer. Its lock is recursive, so it lets
    // them send a request, but the handler's std Mutex is not: the callback cannot run again inside
    // that request. The invoker runs in every wait, so it always does; the others only when an error
    // or a signal arrives during the wait
    (
        "aeron_archive_context_set_delegating_invoker",
        &[Undocumented(
            "Do not send an Archive request from this callback: the program hangs.",
        )],
    ),
    (
        "aeron_archive_context_set_error_handler",
        &[Undocumented(
            "With a handler, [`AeronArchive::do_work`] no longer returns late errors, such as a refusal to record. Only the handler gets them, so print or store them there.

Do not send an Archive request from this callback: the program can hang.",
        )],
    ),
    (
        "aeron_archive_context_set_recording_signal_consumer",
        &[Undocumented(
            "Do not send an Archive request from this callback: the program can hang.",
        )],
    ),
    // The header asks for the initial position on "the channel". The Archive drops it from the channel of
    // this request (`strippedChannelBuilder`): the publication needs it
    (
        "aeron_archive_extend_recording",
        &[
            WrongDocs(
                "Continue a recording that has stopped.

On the new **publication**, call [`AeronUriStringBuilder::set_initial_position`] with the recording's stop position, initial term ID and term length. Keep the same MTU with [`AeronUriStringBuilder::mtu_length`].

The new publication can have a fresh session ID. Use that publication's session ID in this request, as in the `continue_recording` example.

The Archive refuses a publication that went on in the meantime. Record that one with [`Self::start_recording`], as a new recording.

@param subscription_id_p out param set to the ID of this request, for [`Self::stop_recording_subscription`]
@param recording_id the recording to continue, from [`Self::find_recording`]
@param recording_channel the channel of the publication, with its `session-id`. Without that, the Archive also tries the other publishers of the stream and refuses them, which ends this recording (`Enabled`) or stops those publishers (`Disabled`)
@param recording_stream_id the stream ID of the publication
@param source_location `Local` for a publication on the Archive's own driver, else `Remote`
@param auto_stop use `Enabled`: the Archive then also ends this request when it refuses the publication",
            ),
            Undocumented(RECORDING_REQUEST),
        ],
    ),
    (
        "aeron_archive_find_last_matching_recording",
        &[NullOutput("AERON_NULL_VALUE")],
    ),
    (
        "aeron_archive_get_recording_position",
        &[
            NullOutput("AERON_NULL_POSITION"),
            Undocumented("`None` when the recording is not running. `get_stop_position` then has its end."),
        ],
    ),
    (
        "aeron_archive_get_stop_position",
        &[
            NullOutput("AERON_NULL_POSITION"),
            Undocumented("`None` while the recording is running. `get_recording_position` then has its progress."),
        ],
    ),
    // A listing's descriptor poller keeps the Archive's number as the error code
    // (aeron_archive_recording_descriptor_poller.c and its subscription twin)
    ("aeron_archive_list_recording", &[SetsAnswerNumber]),
    ("aeron_archive_list_recording_subscriptions", &[SetsAnswerNumber]),
    ("aeron_archive_list_recordings", &[SetsAnswerNumber]),
    ("aeron_archive_list_recordings_for_uri", &[SetsAnswerNumber]),
    (
        "aeron_archive_persistent_subscription_*poll",
        &[Undocumented(
            "Cost: every call polls the subscription's own Archive client before it reads messages, and reads the native pointer with an acquire load. The first message that spans fragments, and a larger one, allocates a buffer that you cannot reserve. When you need neither replay nor the join to live, poll a plain subscription with a reserved assembler.\n\nUse `poll_messages` or `controlled_poll_messages`, never both on one subscription: each has its own buffer for a long message.",
        )],
    ),
    (
        "aeron_archive_persistent_subscription_context_set_listener",
        &[
            RawPointer("`listener` must point to a readable, initialised listener while C copies it."),
            EndsLife(
                "Keep the copied callbacks and state alive through subscription close. Use `PersistentSubscriptionBuilder::listener` to retain the listener.",
            ),
        ],
    ),
    (
        "aeron_archive_poll_for_error_response",
        &[
            SendsNothing,
            Undocumented(
                "Cost: every call takes a mutex in Aeron C. The `_as_string` and `_into` forms also clear the whole buffer on every call, and `_as_string` allocates it. Use `poll_for_error` in a loop.",
            ),
        ],
    ),
    ("aeron_archive_poll_for_recording_signals", &[SendsNothing]),
    ("aeron_archive_replay_merge_do_work", &[SetsAnswerNumber]),
    // A replay merge has no image until it finds the replay's (aeron_archive_replay_merge.c)
    (
        "aeron_archive_replay_merge_image",
        &[
            NullResult,
            Undocumented("`None` until the merge finds the replay's image, which takes several polls."),
        ],
    ),
    ("aeron_archive_replay_merge_poll", &[SetsAnswerNumber, Unwinds]),
    (
        "aeron_archive_replay_params_init",
        &[
            NeverFails,
            Undocumented(
                "The defaults replay from the start of the recording and follow it while it is still recording. `AeronArchiveReplayParams::builder()` stops at what is recorded.",
            ),
        ],
    ),
    ("aeron_archive_start_recording", &[Undocumented(RECORDING_REQUEST)]),
    // aeron_client.c accepts both counter types
    (
        "aeron_async_add_counter_cancel",
        &[WrongDocs(
            "Cancel a pending regular or static counter request. On success the conductor frees the request. Cancelling leaves any static counter in the driver.",
        )],
    ),
    ("aeron_cnc_filename", &[Text(StringView::Borrowed)]),
    ("aeron_cnc_map_existing_file_and_load_metadata", &[SetsAddresses]),
    ("aeron_cnc_map_readonly_file_and_load_metadata", &[SetsAddresses]),
    (
        "aeron_cnc_resolve_filename",
        &[Needs("filename_buffer", Need::NotEmpty)],
    ),
    // On `Aeron` the name would read as a call of the client
    ("aeron_connect", &[MisleadingName("socket_connect")]),
    (
        "aeron_context_set_dir",
        &[Undocumented(
            "The directory of the media driver to connect to. Keep nothing else in it, because each start of that driver deletes everything there.",
        )],
    ),
    (
        "aeron_context_set_pre_touch_mapped_memory",
        &[Undocumented(
            "Touch a new log buffer's memory when the stream is added, so that the first messages do not pay for it. Cost: adding a stream then takes longer.",
        )],
    ),
    // Invoker mode runs conductor commands on the caller, also in `Drop`
    (
        "aeron_context_set_use_conductor_agent_invoker",
        &[Trusts(
            "Set this before `Aeron::new`, and never change it on this context afterwards, because the running client reads it again. In invoker mode, every client call and every drop or close of a client resource must happen on the thread that calls `main_do_work`.",
        )],
    ),
    ("aeron_counters_reader_counter_label", &[FailsSilently]),
    ("aeron_counters_reader_counter_owner_id", &[FailsSilently, WritesOutput]),
    (
        "aeron_counters_reader_counter_reference_id",
        &[FailsSilently, WritesOutput],
    ),
    (
        "aeron_counters_reader_counter_registration_id",
        &[FailsSilently, WritesOutput],
    ),
    ("aeron_counters_reader_counter_state", &[FailsSilently, WritesOutput]),
    ("aeron_counters_reader_counter_type_id", &[FailsSilently, WritesOutput]),
    (
        "aeron_counters_reader_foreach_metadata",
        &[Trusts(
            "Pass the complete mapping of the driver's counters metadata, 8-byte aligned. C trusts the label length in each 512-byte record, so any other bytes can make it read past the end of the buffer.",
        )],
    ),
    (
        "aeron_counters_reader_free_for_reuse_deadline_ms",
        &[FailsSilently, WritesOutput],
    ),
    (
        "aeron_driver_context_apply_cpuset_affinity",
        &[RawPointer(
            "`cpus` must point to an aligned array of `cpu_count` readable C integers.",
        )],
    ),
    // Its setter has `neighbor`
    (
        "aeron_driver_context_get_resolver_bootstrap_resolution_interval_ns",
        &[MisleadingName("get_resolver_bootstrap_neighbor_resolution_interval_ns")],
    ),
    (
        "aeron_driver_context_init",
        &[
            DeletesDirectoryOnInitFailure,
            Undocumented(
                "Leave `AERON_DIR_DELETE_ON_SHUTDOWN` off. This call refuses it because a failed initialisation in C can delete a live driver's directory. Call [`Self::set_dir_delete_on_shutdown`] on the new context instead.",
            ),
        ],
    ),
    // Logs the driver's settings at start-up
    ("aeron_driver_context_print_configuration", &[ForPrograms]),
    (
        "aeron_driver_context_run_storage_checks",
        &[Trusts(
            "Call this only with the context of a driver that is initialised. C writes a warning to its error log without a check.",
        )],
    ),
    // aeron_driver_ensure_dir_is_recreated in aeron_driver.c, also without `dirs_delete_on_start`
    (
        "aeron_driver_context_set_dir",
        &[Undocumented(
            "Give the driver a directory that holds nothing else. Each start of a driver deletes the directory with everything in it, unless another driver is running there. With `aeron.dir.delete.on.start` it does not check for one.",
        )],
    ),
    (
        "aeron_driver_context_set_dir_delete_on_shutdown",
        &[Undocumented(
            "Whether the last clone of this context deletes the directory as it closes. It deletes only a directory that its own driver made, also if that driver never started. A context whose driver was refused, or that never had one, leaves the directory alone.",
        )],
    ),
    // aeron_retransmit_handler.c allocates `max_resend` entries for a stream with several receivers
    // and writes the first one without a check. The URI and environment paths allow only 1 to 256
    (
        "aeron_driver_context_set_max_resend",
        &[Undocumented(
            "Use 1 to 256. Zero does not turn retransmits off: Aeron does not check it, and the driver corrupts its memory on the first NAK for a multicast or multi-destination publication.",
        )],
    ),
    // The `test-loss` feature drops packets with it
    ("aeron_driver_context_set_receive_channel_loss_supplier", &[ForPrograms]),
    (
        "aeron_driver_context_set_udp_channel_transport_bindings",
        &[
            RawPointer("`value` must point to an initialised transport table."),
            Trusts(
                "Keep the transport table, its metadata texts, callbacks and state valid until the last clone of this context closes, because the context reads the table after the driver has gone too. Use `set_native_transport_bindings` to retain the table.",
            ),
        ],
    ),
    (
        "aeron_driver_fill_cnc_metadata",
        &[Trusts(
            "Call this only when the context has mapped its CnC file, because C writes to that address without a check.",
        )],
    ),
    (
        "aeron_driver_init",
        &[Undocumented(
            "Set every option on the context first. A later change has no reliable effect: the driver copies most settings here, and its threads read the rest while they run.",
        )],
    ),
    ("aeron_driver_termination_validator_default_allow", &[IgnoresPointer]),
    ("aeron_driver_termination_validator_default_deny", &[IgnoresPointer]),
    // Names a setting in a log
    (
        "aeron_driver_threading_mode_to_string",
        &[Text(StringView::Static), ForPrograms],
    ),
    ("aeron_driver_uri_get_offset_info", &[Text(StringView::Static)]),
    ("aeron_driver_version_git_sha", &[Text(StringView::Static)]),
    ("aeron_driver_version_text", &[Text(StringView::Static)]),
    ("aeron_error_code_str", &[Text(StringView::Static)]),
    ("aeron_error_log_exists", &[Trusts(ERROR_LOG)]),
    ("aeron_error_log_read", &[Trusts(ERROR_LOG)]),
    (
        "aeron_exclusive_publication_append_padding",
        &[Undocumented(
            "The record is `length` plus a 32-byte header, rounded up to 32 bytes: a `length` of 64 moves the position by 96.",
        )],
    ),
    (
        "aeron_exclusive_publication_offer_block",
        &[Trusts(
            "Supply a 4-byte aligned block of complete data frames because C and subscribers trust the frame lengths. Use `offer` for a message payload.",
        )],
    ),
    (
        "aeron_exclusive_publication_revoke",
        &[EndsLife(
            "Revoke only the last owner and prevent a second close through `Drop`, since revocation frees the publication. Use `revoke_with_handler` to check ownership.",
        )],
    ),
    ("aeron_file_resolve", &[Needs("buffer", Need::NotEmpty)]),
    (
        "aeron_find_interface",
        &[
            RawPointer(
                "C writes the address to `if_addr` and an unsigned integer through `if_index`. Provide exclusive, aligned storage for both.",
            ),
            Trusts(ADDRESS_SPLIT),
        ],
    ),
    (
        "aeron_find_unicast_interface",
        &[
            RawPointer(
                "C writes the address to `interface_addr` and an unsigned integer through `interface_index`. Provide exclusive, aligned storage for both.",
            ),
            Trusts(ADDRESS_SPLIT),
        ],
    ),
    (
        "aeron_format_date",
        &[Undocumented(
            "C ignores a `localtime_r` failure, so a timestamp whose year does not fit the C `int` of `struct tm` formats as garbage.",
        )],
    ),
    (
        "aeron_format_number_to_locale",
        &[Undocumented(
            "C calls `setlocale`, which races any other thread using the locale; call it while no other thread changes the locale.",
        )],
    ),
    (
        "aeron_fprintf",
        &[RawPointer(
            "`stream` must be an open, writable C stream for the whole call.",
        )],
    ),
    ("aeron_free", &[RawPointer(FREE), EndsLife(FREE)]),
    (
        "aeron_freeifaddrs",
        &[Trusts(
            "Free a list returned by the matching `getifaddrs` exactly once because all entry pointers dangle afterwards. Use `Aeron::lookup_interfaces` to manage the list.",
        )],
    ),
    (
        "aeron_ftell",
        &[RawPointer("`stream` must be an open C stream for the whole call.")],
    ),
    (
        "aeron_getsockopt",
        &[RawPointer(
            "`optlen` must point to a writable `socklen_t` initialised to the capacity of `optval` in bytes. Both outputs must be exclusively writable.",
        )],
    ),
    ("aeron_header_values", &[NeverFails]),
    // These idle functions have no state
    ("aeron_idle_strategy_busy_spinning_idle", &[IgnoresPointer]),
    ("aeron_idle_strategy_noop_idle", &[IgnoresPointer]),
    ("aeron_idle_strategy_yielding_idle", &[IgnoresPointer]),
    ("aeron_image_active_transport_count", &[ConductorSafe]),
    ("aeron_image_block_poll", &[NeverFails, Unwinds]),
    ("aeron_image_bounded_controlled_poll", &[NeverFails, Unwinds]),
    ("aeron_image_bounded_poll", &[NeverFails, Unwinds]),
    ("aeron_image_constants", &[ConductorSafe]),
    ("aeron_image_controlled_poll", &[NeverFails, Unwinds]),
    ("aeron_image_end_of_stream_position", &[ConductorSafe]),
    ("aeron_image_is_closed", &[ConductorSafe]),
    ("aeron_image_is_end_of_stream", &[ConductorSafe]),
    ("aeron_image_is_publication_revoked", &[ConductorSafe]),
    ("aeron_image_poll", &[NeverFails, Unwinds]),
    // An acquire load of the closed flag, then the final position or one aligned 8-byte load of the
    // position counter. A replay's unavailable handler is the last place that sees its image
    (
        "aeron_image_position",
        &[
            ConductorSafe,
            Undocumented("In an image callback this is the position now. The polling thread may still move it."),
        ],
    ),
    (
        "aeron_interface_parse_and_resolve",
        &[Needs("interface_str", Need::AddressWithPrefix)],
    ),
    (
        "aeron_is_driver_active_with_cnc",
        &[Trusts(
            "Keep a complete CnC file mapped and pass a non-null log function because C reads the mapping and calls the function unchecked. Use [`Aeron::is_driver_active`] to let Aeron open the file.",
        )],
    ),
    ("aeron_local_sockaddr_find_addrs", &[Trusts(LOCAL_SOCKADDRS)]),
    ("aeron_lookup_interfaces", &[Needs("func", Need::Callback)]),
    ("aeron_lookup_interfaces_from_ifaddrs", &[Needs("func", Need::Callback)]),
    (
        "aeron_loss_reporter_read",
        &[Trusts(
            "Pass the complete mapping of the driver's `loss-report.dat`, 8-byte aligned. C trusts the lengths in each entry, so any other bytes can make it read past the end of the buffer.",
        )],
    ),
    (
        "aeron_loss_reporter_resolve_filename",
        &[Needs("filename_buffer", Need::NotEmpty)],
    ),
    (
        "aeron_main_idle_strategy",
        &[
            Undocumented(
                "Blocks the thread for 16 ms, by default, when `work_count` is 0. In a loop that must not wait, use an idle strategy of your own, such as [`BusySpinIdleStrategy`], and give it the work of `main_do_work` and of your polls together.",
            ),
            Undocumented(
                "Call this only in agent-invoker mode, from the thread that calls `main_do_work`. In the default mode the background conductor uses the same idle strategy, so your call can make it wait for the wrong time.",
            ),
        ],
    ),
    ("aeron_map_existing_file", &[SetsAddresses]),
    ("aeron_map_new_file", &[SetsAddresses]),
    ("aeron_map_readonly_file", &[SetsAddresses]),
    // The operating system checks the mapping and reports a bad range as an error
    ("aeron_msync", &[IgnoresPointer]),
    (
        "aeron_mutex_destroy",
        &[RawPointer(
            "Keep `mutex` in stable, aligned storage until destruction completes.",
        )],
    ),
    ("aeron_parse_duration_ns", &[FailsSilently]),
    ("aeron_parse_get_line", &[Needs("line", Need::NotEmpty)]),
    ("aeron_parse_size64", &[FailsSilently]),
    (
        "aeron_poll",
        &[Trusts(
            "C passes the array to `poll` with `nfds` as its length, so `nfds` must not exceed the number of `pollfd` entries starting at this one.",
        )],
    ),
    (
        "aeron_properties_*load",
        &[Undocumented(
            "C sets each property with `setenv`, which races any other thread reading or writing the environment, so load properties during start-up, before other threads run.",
        )],
    ),
    ("aeron_publication_channel", &[Text(StringView::Borrowed)]),
    (
        "aeron_res_header_entry_length",
        &[RawPointer(
            "`res` must point to `remaining` readable bytes aligned for the resolution header. C reads the type and name length.",
        )],
    ),
    // As for `aeron_connect`
    (
        "aeron_send",
        &[
            MisleadingName("socket_send"),
            RawPointer("`buf` must point to `len` readable bytes for the send."),
        ],
    ),
    (
        "aeron_set_getifaddrs",
        &[Trusts(
            "Install a matching, non-null allocation and free pair while no lookup is running, since C stores both globally and calls them unchecked. Use `lookup_interfaces` for normal interface discovery.",
        )],
    ),
    (
        "aeron_set_thread_affinity_on_start",
        &[
            RawPointer("Exclude concurrent changes to the affinity fields in `state`."),
            Trusts(
                "Pass a live driver context as `state` because C reads the agent affinity fields through that pointer.",
            ),
        ],
    ),
    (
        "aeron_setsockopt",
        &[RawPointer(
            "`optval` must point to `optlen` readable bytes for the selected option.",
        )],
    ),
    (
        "aeron_start",
        &[Undocumented(
            "Call this once, after `Aeron::new`. `Aeron::connect_dir` and `Aeron::connect_default` call it for you. A second start of the conductor thread returns an error from C.",
        )],
    ),
    ("aeron_subscription_block_poll", &[NeverFails, Unwinds]),
    ("aeron_subscription_channel_status", &[ConductorSafe]),
    ("aeron_subscription_constants", &[ConductorSafe]),
    (
        "aeron_subscription_controlled_poll",
        &[
            NeverFails,
            Unwinds,
            Undocumented(
                "`ABORT` and `BREAK` stop one image, which is the stream of one publisher. The same poll goes on with the next image, so return `ABORT` there too if you want to stop.",
            ),
        ],
    ),
    ("aeron_subscription_image_count", &[NeverFails]),
    // Only increments the image's atomic reference count
    (
        "aeron_subscription_image_retain",
        &[
            ConductorSafe,
            Undocumented(
                "This increments the image reference count. Each extra retain needs one matching release or the image stays allocated. Prefer the owning image returned by `image_at_index` or `image_by_session_id`.",
            ),
        ],
    ),
    ("aeron_subscription_is_closed", &[ConductorSafe]),
    ("aeron_subscription_local_sockaddrs", &[ConductorSafe]),
    ("aeron_subscription_poll", &[NeverFails, Unwinds]),
    ("aeron_subscription_resolved_endpoint", &[ConductorSafe, CutsText]),
    (
        "aeron_subscription_try_resolve_channel_endpoint_port",
        &[ConductorSafe, CutsText],
    ),
    // `strncpy` writes no NUL when the text fills the buffer, and C then calls `strlen` on it
    ("aeron_temp_filename", &[Needs("filename", Need::RoomForPath)]),
    (
        "aeron_thread_get_affinity",
        &[RawPointer(
            "`cpu_affinity` must point to a writable byte for the selected CPU index.",
        )],
    ),
    // POSIX returns constant text; Windows writes into this bounded buffer
    ("aeron_tmpdir", &[Text(StringView::Argument("path"))]),
    (
        "aeron_uri_find_param_value",
        &[RawPointer(
            "Keep `uri_params`, its full parameter array and the NUL-terminated keys and values readable throughout the lookup.",
        )],
    ),
    (
        "aeron_uri_get_ats",
        &[RawPointer(
            "`uri_ats_status` must point to writable, aligned storage for one ATS status, even on a parse error.",
        )],
    ),
    (
        "aeron_uri_parse_decimal",
        &[
            FailsSilently,
            RawPointer(
                "`value` must point to writable, aligned storage for one `long long`. C writes the result on success.",
            ),
        ],
    ),
    // `with_get` would not say what it reads
    ("aeron_uri_string_builder_get", &[MisleadingName("param")]),
    (
        "aeron_uri_string_builder_set_initial_position",
        &[Undocumented(
            "Make a publication on this channel start at `position` instead of 0. To continue a stopped recording, take all three from its `RecordingDescriptor`: `stop_position`, `initial_term_id` and `term_buffer_length`. See `AeronArchive::extend_recording`.",
        )],
    ),
    ("aeron_version_full", &[Text(StringView::Static)]),
    ("aeron_version_gitsha", &[Text(StringView::Static)]),
    ("aeron_version_text", &[Text(StringView::Static)]),
];

/// Sorted by name
const TYPES: &[(&str, &[TypeFact])] = &[
    // Aeron's agent runner and the callbacks that only it takes. An application runs its own loop
    ("aeron_agent_do_work_func_t", &[Unwrapped]),
    ("aeron_agent_on_close_func_t", &[Unwrapped]),
    ("aeron_agent_runner_t", &[Unwrapped]),
    (
        "aeron_archive_context_t",
        &[
            PrivateFields,
            TextChanges(
                &["control_request_channel", "control_response_channel"],
                CONTROL_CHANNEL,
                CONTROL_CHANNEL,
            ),
        ],
    ),
    (
        "aeron_archive_control_response_poller_t",
        &[
            // None until a response brings one
            CanBeNull("recording_id"),
            CanBeNull("subscription_id"),
            CanBeNull("position"),
            // The buffer is zero padded to its capacity
            TextField(
                "encoded_challenge_buffer",
                StringView::Bytes("encoded_challenge.length"),
            ),
            TextChanges(&[], RESPONSE, RESPONSE),
        ],
    ),
    // The archive connect passes `on_free` the initial credentials, which are null when the supplier
    // gave none (aeron_archive_async_connect.c)
    ("aeron_archive_credentials_free_func_t", &[CanBeNull("credentials")]),
    // The Archive checks each callback for null before it calls it
    ("aeron_archive_credentials_supplier_t", &[EmptyIsValid]),
    (
        "aeron_archive_persistent_subscription_context_t",
        &[TextChanges(&["replay_channel"], REPLAY_CHANNEL, REPLAY_CHANNEL)],
    ),
    ("aeron_archive_persistent_subscription_listener_t", &[EmptyIsValid]),
    ("aeron_archive_recording_descriptor_consumer_func_t", &[CalledInside]),
    // A DELETE signal has no subscription and no position
    (
        "aeron_archive_recording_signal_t",
        &[CanBeNull("subscription_id"), CanBeNull("position")],
    ),
    (
        "aeron_archive_recording_subscription_descriptor_consumer_func_t",
        &[CalledInside],
    ),
    // Null until something sets it. Only `init` changes the texts
    (
        "aeron_archive_replication_params_t",
        &[
            CanBeNull("encoded_credentials"),
            TextField("live_destination", StringView::Borrowed),
            TextField("replication_channel", StringView::Borrowed),
            TextField("src_response_channel", StringView::Borrowed),
        ],
    ),
    ("aeron_archive_t", &[PrivateFields, OwnsChildren, ArchiveRequests]),
    ("aeron_block_handler_t", &[CalledInside, PanicsThrough]),
    // `try_claim_raw` stores pointers into the term buffer, which the claim neither keeps open nor
    // locks
    ("aeron_buffer_claim_t", &[OutputSlot]),
    (
        "aeron_context_t",
        &[
            // The conductor reads and writes the client's context
            RunsThreads,
            TextChanges(
                &[],
                "Do not call a setter on this object inside the closure.",
                "The `&str` is valid until you call a setter on this object or a clone of it, pass it to `Aeron::new`, or drop it.",
            ),
        ],
    ),
    ("aeron_controlled_fragment_handler_t", &[CalledInside, PanicsThrough]),
    ("aeron_counter_t", &[FreedByC]),
    ("aeron_counters_reader_foreach_counter_func_t", &[CalledInside]),
    ("aeron_counters_reader_foreach_metadata_func_t", &[CalledInside]),
    (
        "aeron_driver_context_t",
        &[
            DriverPublic,
            PrivateFields,
            // The driver's agents read and write its context
            RunsThreads,
            TextChanges(
                &[],
                "Do not call a setter on this object inside the closure.",
                "The `&str` is valid until you call a setter on this object or a clone of it, pass it to `AeronDriver::new`, or drop it.",
            ),
        ],
    ),
    // `start` runs the driver's conductor, sender and receiver agents
    ("aeron_driver_t", &[DriverPublic, PrivateFields, RunsThreads]),
    ("aeron_duty_cycle_tracker_t", &[DriverPublic]),
    ("aeron_error_log_reader_func_t", &[CalledInside]),
    // C reads the callback as an option
    (
        "aeron_flow_control_strategy_supplier_func_table_entry_t",
        &[EmptyIsValid],
    ),
    // The name points into the options text and has no NUL
    (
        "aeron_flow_control_tagged_options_t",
        &[TextField(
            "strategy_name",
            StringView::BorrowedWithLength("strategy_name_length"),
        )],
    ),
    ("aeron_fragment_handler_t", &[CalledInside, PanicsThrough]),
    // The standalone idle functions take their own state and never call a record's callbacks
    ("aeron_idle_strategy_t", &[EmptyIsValid]),
    // `aeron_lookup_interfaces` passes each record's `ifa_netmask`, which some interfaces lack
    ("aeron_ifaddr_func_t", &[CanBeNull("netmask")]),
    // Null some time after the stream has ended
    ("aeron_image_constants_t", &[CanBeNull("subscription")]),
    ("aeron_loss_reporter_read_entry_func_t", &[CalledInside]),
    // Map calls fill an empty destination. Unmapping one, and reading a raw CnC mapping, have
    // contracts of their own
    ("aeron_mapped_file_t", &[EmptyIsValid]),
    ("aeron_mapped_raw_log_t", &[EmptyIsValid]),
    ("aeron_port_manager_t", &[DriverPublic]),
    ("aeron_position_t", &[DriverPublic]),
    ("aeron_reserved_value_supplier_t", &[CalledInside]),
    ("aeron_str_to_ptr_hash_map_for_each_func_t", &[CalledInside]),
    // The key points into the caller's text and has no NUL
    (
        "aeron_str_to_ptr_hash_map_key_t",
        &[TextField("str_", StringView::BorrowedWithLength("str_length"))],
    ),
    // C fills the callbacks
    ("aeron_subscription_constants_t", &[EmptyIsValid]),
    ("aeron_system_counter_t", &[DriverPublic]),
    // `start` runs the client conductor
    ("aeron_t", &[RunsThreads, OwnsChildren]),
    // A struct only on Windows. A wrapper would take the `aeron_thread_*` functions from `Aeron`
    ("aeron_thread_t", &[Unwrapped]),
    ("aeron_udp_channel_interceptor_bindings_t", &[FreedByC]),
    // A lookup stops at length zero without following the array
    ("aeron_uri_params_t", &[EmptyIsValid]),
    ("aeron_uri_parse_callback_t", &[CalledInside]),
    (
        "aeron_uri_string_builder_t",
        &[TextChanges(
            &[],
            "Do not modify or reinitialise this builder inside the closure.",
            "The `&str` is valid until you modify or reinitialise this builder or drop it.",
        )],
    ),
    // Only heap storage has `parse`, and printing skips absent fields
    ("aeron_uri_t", &[EmptyIsValid]),
    // An interface lookup skips an entry with no address. Freeing the list is unsafe
    (
        "ifaddrs",
        &[
            EmptyIsValid,
            TextChanges(
                &[],
                "Keep the interface list live until the closure returns.",
                "The `&str` is valid until you free or change the interface list.",
            ),
        ],
    ),
];

/// Aeron's naming conventions. A rule that covers a family of names asks here
pub(crate) mod family {
    /// Aeron's own, rather than the operating system's
    pub(crate) fn is_aeron(name: &str) -> bool {
        name.starts_with("aeron_")
    }

    /// A function or type of the Archive client
    pub(crate) fn is_archive(name: &str) -> bool {
        name.starts_with("aeron_archive_")
    }

    /// The type of a context, which holds the settings of a client, a driver or an archive
    pub(crate) fn is_context(type_name: &str) -> bool {
        type_name.ends_with("_context_t")
    }

    /// The type of a request that polls complete, such as `aeron_async_add_publication_t`
    pub(crate) fn is_async_request(type_name: &str) -> bool {
        type_name.starts_with("aeron_async_") || type_name.starts_with("aeron_archive_async_")
    }

    /// The type of a record of a mapped file
    pub(crate) fn is_mapping(type_name: &str) -> bool {
        type_name.starts_with("aeron_mapped_")
    }

    /// The type of a handler that gets one fragment. A native fragment assembler can stand in for it: a
    /// poll then passes the assembler's own C callback and skips the Rust one
    pub(crate) fn is_fragment_handler(type_name: &str) -> bool {
        type_name.ends_with("_fragment_handler_t")
    }

    /// The type of a native fragment assembler
    pub(crate) fn is_fragment_assembler(type_name: &str) -> bool {
        type_name.ends_with("_fragment_assembler_t")
    }

    /// A type of the driver that gets no wrapper, because it does not follow the naming convention or
    /// takes callbacks that the generator does not support
    pub(crate) fn is_unwrapped(type_name: &str) -> bool {
        [
            "aeron_command",
            "aeron_executor",
            "aeron_name_resolver",
            "aeron_thread",
            "aeron_udp_channel_transport",
            "aeron_udp_transport",
        ]
        .iter()
        .any(|start| type_name.starts_with(start))
    }

    /// A callback of the driver's UDP transport, which the generator does not support
    pub(crate) fn is_transport_callback(type_name: &str) -> bool {
        type_name.starts_with("aeron_udp_channel") || type_name.starts_with("aeron_udp_transport")
    }
}

/// The C functions that a panic may pass through, and the callback types that they take
pub fn unwinding_names() -> impl Iterator<Item = &'static str> {
    let functions = FUNCTIONS.iter().filter(|(_, facts)| facts.contains(&Unwinds));
    let types = TYPES.iter().filter(|(_, facts)| facts.contains(&PanicsThrough));
    functions.map(|(name, _)| *name).chain(types.map(|(name, _)| *name))
}

/// Whether a row's name, which can have one `*`, covers this name
fn covers(row: &str, name: &str) -> bool {
    match row.split_once('*') {
        Some((start, end)) => name.strip_prefix(start).is_some_and(|rest| rest.ends_with(end)),
        None => row == name,
    }
}

fn facts_of<T>(table: &'static [(&str, &[T])], name: &str) -> impl Iterator<Item = &'static T> {
    let rows = table.iter().filter(move |(row, _)| covers(row, name));
    rows.flat_map(|(_, facts)| facts.iter())
}

/// The content of the fact with this shape, if there is one
macro_rules! content {
    ($facts:expr, $fact:pat $(if $condition:expr)? => $content:expr) => {
        $facts.find_map(|fact| match *fact {
            $fact $(if $condition)? => Some($content),
            _ => None,
        })
    };
}

/// See [`FnFact::WrongDocs`]
pub(crate) fn docs(function: &str) -> Option<&'static str> {
    content!(facts_of(FUNCTIONS, function), WrongDocs(right) => right)
}

/// See [`FnFact::ForPrograms`]
pub(crate) fn is_for_programs(function: &str) -> bool {
    facts_of(FUNCTIONS, function).any(|fact| *fact == ForPrograms)
}

/// See [`FnFact::MisleadingName`]
pub(crate) fn rust_name(function: &str) -> Option<&'static str> {
    content!(facts_of(FUNCTIONS, function), MisleadingName(better) => better)
}

/// Whether a C type, which can be a callback or have no wrapper, has this fact
pub(crate) fn type_has(name: &str, fact: TypeFact) -> bool {
    facts_of(TYPES, name).any(|held| *held == fact)
}

/// See [`TypeFact::CanBeNull`]
pub(crate) fn can_be_null(type_name: &str, member: &str) -> bool {
    content!(facts_of(TYPES, type_name), CanBeNull(name) if name == member => ()).is_some()
}

/// What a negative status of a C function means
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// It failed, and C has set this thread's error
    SetsError,
    /// See [`FnFact::FailsSilently`]
    Silent,
    /// See [`FnFact::NeverFails`]
    Never,
}

impl Method {
    fn facts(&self) -> impl Iterator<Item = &'static FnFact> {
        facts_of(FUNCTIONS, &self.fn_name)
    }

    pub(crate) fn has(&self, fact: FnFact) -> bool {
        self.facts().any(|held| *held == fact)
    }

    pub(crate) fn failure(&self) -> Failure {
        if self.has(NeverFails) {
            Failure::Never
        } else if self.has(FailsSilently) {
            Failure::Silent
        } else {
            Failure::SetsError
        }
    }

    /// See [`FnFact::NullOutput`]
    pub(crate) fn null_output(&self) -> Option<&'static str> {
        content!(self.facts(), NullOutput(constant) => constant)
    }

    /// See [`FnFact::Text`]
    pub(crate) fn text(&self) -> Option<StringView> {
        content!(self.facts(), Text(view) => view)
    }

    /// See [`FnFact::Needs`]
    pub(crate) fn need(&self) -> Option<(&'static str, Need)> {
        content!(self.facts(), Needs(argument, need) => (argument, need))
    }

    /// See [`FnFact::Trusts`]
    pub(crate) fn trusts(&self) -> Option<&'static str> {
        content!(self.facts(), Trusts(text) => text)
    }

    /// See [`FnFact::RawPointer`]
    pub(crate) fn raw_pointer(&self) -> Option<&'static str> {
        content!(self.facts(), RawPointer(text) => text)
    }

    /// See [`FnFact::EndsLife`]
    pub(crate) fn ends_life(&self) -> Option<&'static str> {
        content!(self.facts(), EndsLife(text) => text)
    }

    /// See [`FnFact::Undocumented`]
    pub(crate) fn undocumented(&self) -> impl Iterator<Item = &'static str> {
        self.facts().filter_map(|fact| match *fact {
            Undocumented(text) => Some(text),
            _ => None,
        })
    }
}

impl CWrapper {
    fn facts(&self) -> impl Iterator<Item = &'static TypeFact> {
        facts_of(TYPES, &self.type_name)
    }

    pub(crate) fn has(&self, fact: TypeFact) -> bool {
        type_has(&self.type_name, fact)
    }

    /// See [`TypeFact::TextField`]
    pub(crate) fn text_field(&self, field: &str) -> Option<StringView> {
        content!(self.facts(), TextField(name, view) if name == field => view)
    }

    /// See [`TypeFact::TextChanges`]
    pub(crate) fn text_changes(&self, getter: &str) -> Option<(&'static str, &'static str)> {
        content!(self.facts(), TextChanges(getters, inside, after)
            if getters.is_empty() || getters.contains(&getter) => (inside, after))
    }
}

impl CHandler {
    pub(crate) fn has(&self, fact: TypeFact) -> bool {
        type_has(&self.type_name, fact)
    }
}

/// Each fact about a function, with the name of its row
#[cfg(test)]
pub(crate) fn function_facts() -> impl Iterator<Item = (&'static str, FnFact)> {
    FUNCTIONS
        .iter()
        .flat_map(|(name, facts)| facts.iter().map(move |fact| (*name, *fact)))
}

/// Each fact about a type, with the name of its row
#[cfg(test)]
pub(crate) fn type_facts() -> impl Iterator<Item = (&'static str, TypeFact)> {
    TYPES
        .iter()
        .flat_map(|(name, facts)| facts.iter().map(move |fact| (*name, *fact)))
}

#[cfg(test)]
pub(crate) fn types_with(fact: TypeFact) -> impl Iterator<Item = &'static str> {
    type_facts()
        .filter(move |(_, held)| *held == fact)
        .map(|(name, _)| name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Hand-written code that names a C function which Aeron renamed or dropped replaces nothing
    #[test]
    fn every_replaced_function_is_in_the_bindings() {
        let bindings = include_str!("../../ergo-aeron-sys/src/bindings/aarch64-apple-darwin/aeron.rs");
        let code = [crate::CUSTOM_AERON_CODE, crate::CUSTOM_ARCHIVE_CODE]
            .into_iter()
            .chain(crate::CUSTOM_DRIVER_CODE.iter().copied());
        let replaced: BTreeSet<_> = code.flat_map(crate::parse_replaced_functions).collect();
        assert!(replaced.contains("aeron_errmsg") && replaced.contains("aeron_driver_start"));
        for name in replaced {
            assert!(bindings.contains(&format!("pub fn {name}(")), "{name}");
        }
    }

    /// A row for a function or type that Aeron renamed or dropped does nothing, so it must go. One
    /// row out of order is hard to find
    #[test]
    fn every_row_names_a_real_item_in_order() {
        let mut functions = BTreeSet::new();
        let mut types = BTreeSet::new();
        for file in ["client.rs", "archive.rs", "media_driver.rs"] {
            let path = crate::test_bindings::path(file);
            let source = syn::parse_file(&std::fs::read_to_string(&path).unwrap()).unwrap();
            types.extend(source.items.into_iter().filter_map(|item| match item {
                syn::Item::Type(item) => Some(item.ident.to_string()),
                syn::Item::Struct(item) => Some(item.ident.to_string()),
                syn::Item::Enum(item) => Some(item.ident.to_string()),
                _ => None,
            }));
            let bindings = crate::parse_bindings(&path);
            let methods = bindings.wrappers.into_values().flat_map(|wrapper| wrapper.methods);
            functions.extend(methods.map(|method| method.fn_name));
        }
        let function_rows: Vec<_> = FUNCTIONS.iter().map(|(name, _)| *name).collect();
        let type_rows: Vec<_> = TYPES.iter().map(|(name, _)| *name).collect();
        for (rows, items) in [(function_rows, functions), (type_rows, types)] {
            for row in &rows {
                assert!(
                    items.iter().any(|item| covers(row, item)),
                    "{row} is in no bindings file"
                );
            }
            for pair in rows.windows(2) {
                assert!(pair[0] < pair[1], "{} must come after {}", pair[0], pair[1]);
            }
        }
    }

    /// The safety of a wrapper rests on its facts, so each function and type is checked against the C
    /// source by itself. With a `*`, one that a later Aeron adds would get a fact that nobody checked.
    /// That does no harm for a fact that only makes a wrapper `unsafe` or adds to its docs
    #[test]
    fn only_a_fact_that_warns_may_cover_several_items() {
        let warns = |fact: &FnFact| matches!(fact, Trusts(_) | RawPointer(_) | Undocumented(_));
        let functions = function_facts().filter(|(_, fact)| !warns(fact)).map(|(name, _)| name);
        let rows: Vec<_> = functions
            .chain(type_facts().map(|(name, _)| name))
            .filter(|name| name.contains('*'))
            .collect();
        assert_eq!(rows, [""; 0]);
    }
}
