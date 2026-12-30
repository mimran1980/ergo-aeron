# Threads and cost

> The code samples come from tested source files. GitHub shows them as include lines, so read this page in the [book](https://mimran1980.github.io/ergo-aeron/docs/thread-safety.html).

This page says which handles can cross threads, and which calls are cheap enough for a busy loop.

## Which handles can cross threads

| Handle | Move it to another thread | Use it from several threads at once |
| --- | --- | --- |
| `Aeron`, `AeronPublication`, `AeronCounter`, `AeronCountersReader` | Yes | Yes. Clone it or put it in an `Arc` |
| `AeronSubscription` | Yes | No |
| All others, such as `AeronExclusivePublication`, `AeronImage`, `AeronArchive` and the assemblers | No. Create it on the thread that uses it | No |

The compiler checks this table, and [`thread_safety.rs`](../code-gen/src/thread_safety.rs) is the list that it uses.
Here four threads send on one publication, and the subscription moves to a fifth:

```rust,ignore
{{#include ../ergo-aeron/tests/book_snippets.rs:share_publication}}
```

The compiler cannot check these rules:

- Never poll an image while another thread polls its subscription. Both move the same position.
- <a id="nested-polls"></a>Never poll a subscription or image inside its own fragment callback, and never offer on an
  exclusive publication inside its own `offer_with_supplier` closure. The inner call starts from the old position, so
  the same messages are delivered or written twice.
- Never call the Archive from one of its own callbacks.
- In [invoker mode](#client-agent-invoker), make every client call on one thread.

## What sending and polling cost

Sending and polling take no lock and change no reference count. Only an assembler can allocate.

| Call | What happens for each message |
| --- | --- |
| `offer`, `offer_parts`, `offer_reserved` | Aeron copies the message into the log |
| `offer_with_supplier` | The same, and your closure runs once for each fragment |
| `try_claim`, `try_claim_with` | You write into the log. Nothing is copied |
| `poll_fragments` | Your closure gets a view into the log. Nothing is copied |
| Assemblers | A message in one fragment is not copied. A longer one is copied into a [buffer](client-guide.md#reserving-assembler-buffers) |

An `AeronPublication` takes its place in the log with one atomic add, because threads can share it. An
`AeronExclusivePublication` does not need that.

Keep the state of a poll callback on the polling thread, in plain variables. These calls cost more than they
look, so keep them out of a busy loop:

| Call | Cost of each call | In a loop, use |
| --- | --- | --- |
| `image_at_index`, `image_by_session_id` | Two allocations | A handle that you keep |
| `for_each_image`, `with_image_by_session_id` | Two atomic updates for each image they lend | A handle that you keep |
| `client.last_error`, `client.error_count` | A lock | `client.check_open` |
| `counters.get_counter_value` | Looks the counter up again | `counters.addr_atomic(id)` once, then load it. Once its owner has closed the counter, another one can take the place |
| `publication.get_archive_position` | A lock and a scan of every counter | [`RecordingProgress::check`](archive-guide.md#waiting-for-a-recording) |
| `archive.do_work`, `archive.poll_for_error` | A lock in Aeron | `archive.check_open()`. Call `do_work` while you wait for the answer to a request, and else every few seconds |
| `ps.poll_messages` on a persistent subscription | Polls its Archive connection as well | A plain subscription, if you need no replay |
| `handler.lock()` | A lock | An atomic that you share with the callback |

`BackoffIdleStrategy` sleeps for up to 1 ms. On a core of its own, use
[`BusySpinIdleStrategy`](client.md#a-loop-for-a-dedicated-core).

## Client agent invoker

By default, each client has a [conductor thread](client-guide.md#the-conductor-thread). In invoker mode it has none,
and your loop does that work with `client.main_do_work()`. Use it when you want no extra thread beside your trading
thread.

**Turning it on is `unsafe`, because one rule is yours to keep: make every client call, and drop every client
resource, on the thread that calls `main_do_work`.** That includes offers, polls and Archive calls. The compiler
does not catch a mistake, because publications can still cross threads. A publication that another thread drops
while your loop runs can corrupt memory. Set the mode before `Aeron::new`, and never change it on that context again.

```rust,ignore
{{#include ../ergo-aeron/examples/client_invoker.rs:run_invoker}}
```

- Poll all your subscriptions in this loop. Give the idle strategy the work of the polls and of `main_do_work` together.
- Calls that wait, such as `add_publication`, run the conductor themselves. After an `async_` call, `poll()` gets no
  answer until your loop calls `main_do_work`.
- A library that is given a client calls `client.do_work()` on each pass. It works for a client of either mode, and when
  the client has closed, its error says why.
- **Do not call `main_idle_strategy` in a trading loop.** With default settings it sleeps for 16 ms whenever its work count
  is 0. Use an idle strategy of your own, as above. Outside this mode, never call it.

### Running the conductor less often

`main_do_work` takes about half of a pass that finds nothing. With one subscription such a pass took 76 ns, and 39 ns
when the loop called `main_do_work` on every 64th pass (x86-64, AWS `c6i.4xlarge`). A loop that never sleeps can do
the same. Messages do not wait for the conductor, but these do:

- New streams and new publishers appear up to 64 passes later.
- `check_open()` reports a lost driver up to 64 passes later.
- The driver hears from the client less often. After 10 seconds without a call, by default, the client closes itself.

Polling a persistent subscription runs the conductor too, so that loop needs no `main_do_work`. Call
`client.check_open()` on every pass that finds no work, unless the loop has a time limit, because the work
count of that poll can hide the failure of a lost client.
