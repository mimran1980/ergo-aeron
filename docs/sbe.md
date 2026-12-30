# Send SBE messages

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/sbe.html).

[SBE](https://github.com/aeron-io/simple-binary-encoding) (Simple Binary Encoding) is a message format. Aeron's Archive and
Cluster use it for their own messages. You describe your messages in an XML file, the **schema**.
[ergo-sbe](https://crates.io/crates/ergo-sbe) turns it into Rust types that write and read the bytes in place. With
[`try_claim`](client.md#write-a-message-without-a-copy) you write each message once, straight into Aeron's log.

The code on this page is
[one small crate with one test](https://github.com/mimran1980/ergo-aeron/tree/main/samples/sbe). In
[a checkout](../BUILD.md#working-on-this-repository), `just test-sbe` runs it.

## Generate the code

ergo-sbe needs Rust 1.99, which is newer than ergo-aeron itself needs. It runs only while you build, so it is not in your
program:

```toml
[dependencies]
ergo-aeron = "0.1"

[build-dependencies]
ergo-sbe = "0.1.47"
```

This is the whole schema, `orders.xml`. Each schema needs the types `messageHeader` and, for text, one like `text`. The
symbol is text, so its length varies:

```xml
{{#include ../samples/sbe/orders.xml}}
```

`build.rs` generates the code, and your program includes it as a module:

```rust,ignore
{{#include ../samples/sbe/build.rs}}
```

```rust,ignore
{{#include ../samples/sbe/tests/try_claim.rs:include}}
```

## Send

A claim cannot grow or shrink, so you must know the length before you claim. The generated encoder computes it from the
length of the symbol. An order for `BTCUSDT` takes 29 bytes, and one for `1000PEPEUSDT` takes 34.

```rust,ignore
{{#include ../samples/sbe/tests/try_claim.rs:send}}
```

- **A refused claim** has published nothing. After `BackPressured`, `AdminAction` or `NotConnected`, go on with your loop and
  try again on the next turn. [The table of errors](client.md#errors-and-offer-results) says when not to try again.
- **Finish each claim at once.** Readers get nothing after it until you commit it or drop it.
  [Write a message without a copy](client.md#write-a-message-without-a-copy) says what else holds for claims, such as the
  longest message.

## Receive

`message` is a slice of the log, and the decoder reads the fields from it. So does `symbol`: it is a `&str` into the log.
Both are valid only inside the closure.

```rust,ignore
{{#include ../samples/sbe/tests/try_claim.rs:receive}}
```

This is one turn of a loop that sends and receives. No call in it waits:

```rust,ignore
{{#include ../samples/sbe/tests/try_claim.rs:turn}}
```

## Read on

| You want to | Read |
| --- | --- |
| Know the length of groups, or of groups inside groups | [Buffer sizing](https://mimran1980.github.io/ergon/sbe/core-concepts/buffer-sizing.html) |
| Let the generated code check the length and commit | [Aeron try_claim](https://mimran1980.github.io/ergon/sbe/recipes/aeron-try-claim.html) |
| Write and read other kinds of fields | [Encode and decode](https://mimran1980.github.io/ergon/sbe/getting-started/encode-decode.html) |
| Put a price in a message | [Composites](https://mimran1980.github.io/ergon/sbe/recipes/app-types-composites.html) |
| Look up a type or method of ergo-sbe | [API reference](https://docs.rs/ergo-sbe) |
| Send to an Aeron Cluster | [ergo-aeron-cluster](https://mimran1980.github.io/ergon/cluster/overview.html) |
| See the messages of a running system | [Debug and monitor](debug-and-monitor.md#read-the-messages) |
