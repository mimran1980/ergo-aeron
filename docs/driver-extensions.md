# Driver extensions

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/driver-extensions.html).

An extension is your own Rust code inside the media driver, for example to decide how fast a sender may go.
Most programs need none.

1. Enable the `media-driver` feature and start from an [example](../ergo-aeron/examples/extensions/README.md). There
   is one for each kind of extension.
2. Install it on the `AeronDriverContext` before you create the driver. For a driver in its own process, put it in a
   copy of [media_driver](media-driver.md#add-rust-extensions-to-the-program).

Your code runs on the thread of one of the driver's [four
tasks](media_driver_configuration_and_backpressure_guide.md#choose-the-threads).

- **A slow extension delays every stream on its thread.** Do not block, allocate or log while you handle a packet.
- **A panic in an extension aborts the process.**
- The call into your extension adds no lock, allocation or dynamic dispatch.

## Kinds of extension

| You want to | Install with | It runs on |
| --- | --- | --- |
| Limit a sender with one receiver (flow control) | `set_unicast_flow_control::<T>` | Sender and conductor |
| Limit a sender with several receivers | `set_multicast_flow_control::<T>` | Sender and conductor |
| Set how much a receiver asks for (congestion control) | `set_congestion_control::<T>` | Receiver and conductor |
| See or drop outgoing packets | `add_outgoing_interceptor::<T>` | The sending task |
| See or drop incoming packets | `add_incoming_interceptor::<T>` | The receiving task |
| Resolve host names | `set_name_resolver_fn`, or `set_native_name_resolver` for one of Aeron's | Native resource agent |
| Decide how a driver thread waits | [`with_idle_strategies`](#idle-strategies) | That thread |
| Measure how long each pass takes | `add_duty_cycle_tracker` | That thread |
| Choose UDP ports | `set_port_manager` | Conductor. The thread that closes the driver can also release ports |
| Replace the UDP code | [`set_native_transport_bindings`](#native-transports) | Sender, receiver and conductor |

- Multicast flow control also covers [several destinations](mdc_mds_guide.md). A channel with `fc=` in it uses the
  strategy that `fc=` names, not yours.
- `add_duty_cycle_tracker` keeps Aeron's own tracker, so its counters go on. `set_duty_cycle_tracker` replaces it.

## State and errors

- State that one task owns must be `Send`. State that several tasks share must be `Send + Sync`.
- Your state is dropped when the driver closes, or later if you still hold a clone of its context.
- An error from an extension setter has the code and the kind, without Aeron's text. Call
  `error.capture_errmsg()` straight away for the text. The next Aeron call can overwrite it.

## Idle strategies

Pass a closure, a type that implements `extensions::IdleStrategy`, or one of
[Aeron's strategies](media-driver.md#idle-strategies). Choose a role that your threading mode uses.

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:shared_idle_strategy}}
```

It gets the work count after every pass. Start again from the shortest wait when the count is above 0. If a type never
sleeps, set `const BUSY_SPIN: bool = true` on it, and `context.busy_spins(role)` returns true.

## Interceptors

An interceptor borrows a packet for one call. Copy what you keep.

- On send, it gets a batch of packets, and a drop discards the whole batch. It runs before the interceptors that
  Aeron loads from the environment.
- On receive, it gets one packet at a time, after those interceptors.

An outgoing interceptor's `send` returns one of these:

- `next.send(packet)` passes the batch on.
- `packet.drop_as_sent()` drops it as a network would. The receiver asks for lost data again with a NAK.
- `packet.not_sent()` drops it and tells Aeron. Aeron sends the data again by itself, if the channel has one
  destination. With several, one that missed it can have to ask with a NAK. Aeron does not repeat a control packet,
  such as a status message, but sends the next one at the usual time.

To test your application under loss, see [packet_loss](../ergo-aeron/examples/extensions/packet_loss.rs) and
[burst_loss](../ergo-aeron/examples/extensions/burst_loss.rs). The same seed makes the same decisions, but Aeron can
group the packets differently in each run. To drop chosen messages, use [the test-loss
feature](media-driver.md#test-packet-loss).

## Native transports

A native transport replaces the driver's UDP code with a [table of C
functions](media-driver.md#custom-udp-transports-in-c). Start from Aeron's own table,
`NativeTransportBindings::udp().callbacks()`, and replace what you need.
`NativeTransportBindings::from_callbacks(table, keepalive)` is **`unsafe`**. It checks nothing, so these rules are
yours:

- Set every function, and the name and type in the table.
- Match Aeron's C signatures and data layouts. Stay inside the buffers and fill in every output.
- The sender and the receiver can call the table at the same time. Synchronise what they share.
- Release your resources if a setup call fails. Never let a panic leave a callback.
- If you call Aeron's own poller, keep the `poller.bindings_clientd` that it was given.
- Give each packet to the receive callback that you were passed. Otherwise incoming interceptors do not run.
- The library, the functions and their state must outlive the driver and the last clone of its context. `keepalive` is
  dropped when that context closes, so put the shutdown of your C code in its `Drop`.

Install it with `context.set_native_transport_bindings(TransportRole::Data, bindings)`. The
[owned runtime example](../ergo-aeron/examples/extensions/native_transport_owned.rs) shows the whole order.
