# Callback panics

> Read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/callback-panics.html).

You need this page only if your program catches panics and carries on.
With `panic = "abort"`, the first panic ends the process.

A panic in your fragment callback reaches the code that called the poll. If you catch it and poll again, some
messages can arrive a second time. The callback may already have sent an order before it panicked,
so check the order ID before you send again.

| You polled with | What arrives again |
| --- | --- |
| A `_fragments` poll on a subscription, image or replay merge | Every fragment since the poll started or last committed, and the one that panicked |
| `poll_block` or `block_poll` | The whole block |
| `FragmentAssembler` or `AeronFragmentClosureAssembler` | Nothing |
| `ControlledFragmentAssembler` or `AeronControlledFragmentClosureAssembler` | The message that panicked |
| `poll` or `poll_messages` on a persistent subscription | Nothing |
| `controlled_poll` or `controlled_poll_messages` on a persistent subscription | The message that panicked |

- Only a controlled callback can commit during a poll, by returning `Commit`.
- Where nothing arrives again, the message that panicked is gone. Your callback may get later messages
  before you see the panic.
- Only the image that panicked repeats. The next poll may start on another image.
- Pass an assembler straight to the poll. If you wrap it in a callback of your own, its panic can wait on the
  thread until a later call.

## Other callbacks

What happens when one of these panics:

| Callback | What happens |
| --- | --- |
| `offer_with_supplier` closure | You get the panic. The message may still have been sent, with 0 in the header field. Check before you retry |
| `for_each_image` visitor | You get the panic after the other images have been visited |
| Persistent subscription listener | You get the panic from the poll. The event does not come again |
| Client error handler | The client catches the panic. The error is still in `client.last_error()` |
| Archive credential supplier | It returns no credentials |
| Image, counter, close and Archive error handlers | ergo-aeron logs the panic and goes on |
| [Driver extension](driver-extensions.md) | The process aborts |

If two callbacks panic during one call, you get the first panic.
