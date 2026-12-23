# ergo-aeron-code-gen

`ergo-aeron-code-gen` reads the raw bindings in `ergo-aeron-sys` and generates
the wrappers and callback traits in `ergo-aeron`. Applications depend on
`ergo-aeron`. The generator runs only when a contributor regenerates code.

## Changing generated code

1. Edit the generator, argument classification or shared helpers.
2. Review native ownership, callback lifetimes and the thread-safety allowlist.
   What Aeron's headers do not say about a C function or type goes into `c_facts.rs`, the only
   file besides `thread_safety.rs` that treats one by its name. `scripts/check-rules.py names` checks this.
3. Run `cargo run -p ergo-aeron-regen -- --wrappers`. The test
   `committed_wrappers_match_the_generator` compares the result with the checked-in files.
4. Test a rule on made-up C declarations (`declared` in `test_bindings.rs`). `METHODS` in
   `generator/safety_tests.rs` lists Aeron's own methods that must stay safe or `unsafe`.
5. Run generator tests, native integration tests and ownership compile checks.

The driver bindings include the agents and queues used by Aeron's C threads.
`generate_driver_wrappers` keeps the client API and the reviewed driver types
(`DriverPublic` in `c_facts.rs`). Internal records needed by public fields or callbacks
stay opaque. The generator retains the type graph for ownership checks and
generates allocation tests even for records with no public methods.

Wrappers of C functions and types that Aeron does not declare in its public headers get
`#[cfg(feature = "internals")]`. `internals.rs` names the public headers, and the other headers
whose wrappers every program gets, each with its reason. Aeron's headers decide the rest, so a new
version needs no list. Hand-written code must build without the feature.

Storage is selected through a sealed type parameter. New native resource types
stay local until their thread-safety contracts have been reviewed.
See the [client guide](https://github.com/mimran1980/ergo-aeron/blob/main/docs/client-guide.md)
and [thread safety](https://github.com/mimran1980/ergo-aeron/blob/main/docs/thread-safety.md).

Handwritten methods with the generated name and owner replace the generated ones.
`parse_custom_methods` finds them in the common and crate-specific custom code.
A handwritten method with another name says which C function it replaces, with
`#[doc(alias = "aeron_...")]`.

Use the generator for repeated wrappers. `convenience.rs` generates Duration
accessors from native getter and setter pairs, and destination helpers from the
native operations of each handle. URI method names come from native string
constants with the `AERON_URI_`, `AERON_URI_STRING_BUILDER_` or `AERON_UDP_CHANNEL_`
prefix and the `_KEY` suffix. The generator strips these parts and lower-cases the
rest. Explicit rules keep the boolean, numeric, enum and nanosecond value types.
Other keys accept `&str`. New keys get methods when the bindings are regenerated,
with no runtime lookup. Constants that define values, such as `reserved`, get no
setters. One Archive descriptor-poller template retains callbacks and rejects
borrowed pollers.

`constant_enums.rs` generates enums and integer conversions from these native
families. Each enum keeps its own namespace.

| Native constants | Rust enum |
| --- | --- |
| `AERON_COUNTER_*_TYPE_ID` | `AeronCounterTypeId` |
| `AERON_COUNTER_RECORD_*` | `AeronCounterState` |
| `AERON_ERROR_CODE_*` | `AeronDriverErrorCode` |
| `AERON_ARCHIVE_ERROR_CODE_*`, `AERON_ARCHIVE_CLIENT_ERROR_*` | `AeronArchiveErrorCode` |
| `AERON_SYSTEM_COUNTER_ID_*` | `AeronSystemCounterType`, generated in `convenience.rs` |

The first three enums have `from_code()` and `code()` methods, plus `From`
conversions for `i32`, and keep unrecognised values as `Unknown(i32)`. The driver
enum takes the protocol value without changing its sign. Archive errors keep their
wire-code and signed native-code conversions.

The [client guide](https://github.com/mimran1980/ergo-aeron/blob/main/docs/client-guide.md#driver-diagnostics) shows how to read the type and state of a counter.

The raw integer methods still work. `AeronErrorType` and `AeronOfferError` also
hold Rust-specific errors and retry rules, so they stay separate. Sizes, offsets
and combinable flags stay as constants.

`native_enums.rs` also generates `TryFrom` and `From` conversions for native enum
declarations, from each enum's integer representation and variants. Rust allows
these impls only in the crate that defines the enums, so `ergo-aeron-regen` appends
them to the raw bindings checked in to `ergo-aeron-sys`. `TryFrom`
returns `Err(value)` for an unknown integer. It uses a checked match, with no
`transmute` or allocation. Type aliases share these conversions.

The Archive recording-signal helper uses this conversion and still returns `None`
for the native null signal. Direct conversion returns the null variant. These
conversions run only when called, so they add no work to polling or publishing.

The same generator adds Rust names such as
`AeronControlledFragmentHandlerAction::Continue` and `AeronThreadingMode::Shared`.
It strips C type suffixes and the shared constant prefix. Each Rust type name
re-exports the native enum. Each value name is an associated constant of the
native enum type, defined in `ergo-aeron-sys` with the conversions. Both pass directly to existing methods and callbacks.

The Archive includes `aeron_archive_replay_params.h` for `copy_from` and
`is_bounded`, and `aeron_archive_configuration.h` for protocol-version queries.
These methods use the regular generator. Copy methods keep their source as a
separate borrowed argument, including when it has the same type as the receiver.

Keep custom code for rules that C signatures cannot express, such as claim
lifetimes, retained parent handles and borrowed buffers. Text that cannot change is borrowed. Text that a
setter can change gets three getters: `x_owned`, `with_x` and the `unsafe` `x`.

Give each custom behaviour unit tests for
its results and error cases, compile-fail tests for lifetime restrictions and
native integration tests for cleanup and callbacks. Test both generated variants
when a template supports more than one handle.

## Contributing and license

See [CONTRIBUTING.md](https://github.com/mimran1980/ergo-aeron/blob/main/CONTRIBUTING.md).
Dual-licensed under MIT or Apache-2.0.
