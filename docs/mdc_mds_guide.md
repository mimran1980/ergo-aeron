# Several receivers or several sources

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/mdc_mds_guide.html).

Over IPC, any number of subscriptions can read one publication. Over UDP, a plain channel has one receiver.
These modes give a UDP stream several receivers, or let one subscription read several addresses. A **destination**
is a UDP address and port. Use the same stream ID at both ends. Aeron's own page on
[multi-destination cast](https://aeron.io/docs/aeron/multi-destination-cast/) says more.

| You want | Mode | Channel setting |
| --- | --- | --- |
| Receivers that register themselves with a publication | Dynamic multi-destination cast (MDC) | `control-mode=dynamic` |
| To list the receivers yourself | Manual MDC | `control-mode=manual` |
| One subscription that reads several addresses | Multi-destination subscription (MDS) | `control-mode=manual` |

MDC sends each packet once for each destination. By default it goes at the speed of the fastest receiver, so a slow
one can lose data. To go at the speed of the slowest one, add `fc=min` to the publication's channel.

MDS can read one stream over two network paths. Aeron joins the paths only if they carry the same session
and positions, so it must be one publication. Two publishers that send the same orders give you both copies: find
the repeats by order ID.

## Receivers that register themselves

Each receiver's channel has two addresses. `control` is the publisher's address, where the receiver registers.
`endpoint` is the receiver's own, where the data arrives. When a receiver goes silent, the publisher drops it
after 5 seconds.

```rust,ignore
{{#include ../ergo-aeron/examples/dynamic_mdc.rs:dynamic_mdc}}
```

## Destinations that you choose

For MDC, call `publication.add_destination(&uri, timeout)?` for each receiver, with a channel such as
`aeron:udp?endpoint=10.0.0.5:40123`. For MDS, call `subscription.add_destination` for each address that you
listen on:

```rust,ignore
{{#include ../ergo-aeron/examples/multi_destination_subscription.rs:manual_subscription}}
```

To remove a destination, pass the same channel again:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:remove_destination}}
```

These calls wait for the driver. In a loop that may not wait, call `async_add_destination(&uri)?` or
`async_remove_destination(&uri)?`, then `poll()` what it returns on each pass, until `Some(())` or an error.
Dropping it does not undo the change.

To read the history of a stream first, see [replay merge](archive-guide.md#replay-merge).
