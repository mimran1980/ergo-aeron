//! Fails when a call that a loop or a message makes runs more instructions in ergo-aeron than in
//! Aeron's C API, or when it allocates or frees memory. Run it with `just check-instructions`: it
//! needs Linux and valgrind.
//!
//! Each row has a loop over the C function and a loop over the ergo-aeron method, on the same live
//! IPC streams. The program starts itself under callgrind, counts both loops and compares them. A
//! row may cost its allowance more than C, for the reason beside it. A count does not depend on the
//! machine's speed or load.

use ergo_aeron::bindings::*;
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::error::Error;
use std::ffi::{CString, c_void};
use std::hint::black_box;
use std::process::{Command, ExitCode};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::time::{Duration, Instant};

const PASSES: usize = 200;
/// The conductor's work depends on the time, so the cheapest of these runs of a loop counts
const RUNS: usize = 3;
const PAYLOAD: [u8; 32] = [7; 32];
const LARGE: [u8; 1376] = [7; 1376]; // fills a short log quickly
const TIMEOUT: Duration = Duration::from_secs(60);
/// A poll adds the bytes of each message and one to the sum
const MESSAGE: u64 = PAYLOAD.len() as u64 + 1;

// Why a row may cost more than C. A new allowance needs a reason that you have seen in the listing.
const CAPTURE: &str = "the closure's variable: one store per poll, one load per message";
const PANIC: &str = "checks for a panic in the handler, to raise it here";
const COUNTER: &str = "checks the counter id, as a failed lookup gives -1";
const DECODES: &str = "a call out of line decodes it, so that a successful call pays nothing for it";
const WAITS: &str = "checks allocation only, as the loop waits for the driver";
/// What allocates or frees in glibc. A Rust allocation ends in one of these too
const HEAP: &str = "malloc calloc realloc free cfree aligned_alloc memalign posix_memalign";

struct Row {
    name: &'static str,
    /// Messages that each pass receives
    messages: usize,
    /// What each pass adds to the sum, which proves that the call did its work
    expect: u64,
    allowance: f64,
    reason: &'static str,
    c: fn(&mut Rig, usize) -> u64,
    rust: fn(&mut Rig, usize) -> u64,
}

type Pair = (AeronPublication, AeronExclusivePublication);
struct Rig {
    /// No subscriber
    unheard: Pair,
    /// The subscriber does not read
    full: Pair,
    /// A short log, so an offer often meets the end of a term
    short: Pair,
    reader: AeronSubscription,
    publication: AeronPublication,
    exclusive: AeronExclusivePublication,
    subscription: AeronSubscription,
    /// Six images, with nothing to read
    six: AeronSubscription,
    assembler: FragmentAssembler<Bytes>,
    c_assembler: *mut aeron_fragment_assembler_t,
    counter: i32,
    client: Aeron,
    /// Its conductor runs in the loop
    invoker: Aeron,
}

struct Bytes(u64);
impl AeronFragmentHandlerCallback for Bytes {
    #[inline]
    fn handle_aeron_fragment_handler(&mut self, message: &[u8], _: &AeronHeader) {
        self.0 += message.len() as u64;
    }
}

// The handlers of the C loops. `sum` is the loop's `u64`.
unsafe extern "C-unwind" fn c_bytes(sum: *mut c_void, _: *const u8, length: usize, _: *mut aeron_header_t) {
    unsafe { *sum.cast::<u64>() += length as u64 };
}
unsafe extern "C-unwind" fn c_position(sum: *mut c_void, _: *const u8, length: usize, header: *mut aeron_header_t) {
    unsafe { *sum.cast::<u64>() += length as u64 + u64::from(aeron_header_position(header) < 0) };
}

/// The whole message is one fragment, so its header has both flags
const ONLY: u8 = AERON_DATA_HEADER_UNFRAGMENTED;
unsafe extern "C-unwind" fn c_flags(sum: *mut c_void, _: *const u8, length: usize, header: *mut aeron_header_t) {
    let mut values = std::mem::MaybeUninit::<aeron_header_values_t>::uninit();
    unsafe {
        aeron_header_values(header, values.as_mut_ptr());
        *sum.cast::<u64>() += length as u64 + u64::from(values.assume_init_ref().frame.flags != ONLY);
    }
}
unsafe extern "C-unwind" fn c_start(sum: *mut c_void, _: *const u8, length: usize, header: *mut aeron_header_t) {
    let mut values = std::mem::MaybeUninit::<aeron_header_values_t>::uninit();
    unsafe {
        aeron_header_values(header, values.as_mut_ptr());
        let taken = aeron_header_next_term_offset(header) - values.assume_init_ref().frame.term_offset;
        *sum.cast::<u64>() += length as u64 + u64::from(aeron_header_position(header) - i64::from(taken) < 0);
    }
}

/// Writes the two loops of each row as functions of their own, so that neither shares code
macro_rules! rows {
    ($($name:literal, $messages:literal => $expect:expr, +$allowance:literal $reason:expr,
        |$rig:ident, $sum:ident| c $c:block rust $rust:block)*) => {
        vec![$({
            #[inline(never)]
            fn c($rig: &mut Rig, passes: usize) -> u64 {
                let mut $sum = 0u64;
                // SAFETY: the rig and `sum` outlive the loop, and C keeps no pointer to them. A
                // `C` handler and a `C-unwind` handler are called alike
                for _ in 0..passes { unsafe { $c } }
                $sum
            }
            #[inline(never)]
            fn rust($rig: &mut Rig, passes: usize) -> u64 {
                let mut $sum = 0u64;
                for _ in 0..passes $rust
                $sum
            }
            Row { name: $name, messages: $messages, expect: $expect, allowance: $allowance.into(), reason: $reason, c, rust }
        }),*]
    };
}
/// Adds what a success is worth, or notes an error and carries on, as a loop does
macro_rules! add {
    ($sum:ident, $result:expr, $ok:pat => $worth:expr) => {
        match $result {
            Ok($ok) => $sum += $worth,
            Err(_) => FAILED.store(true, Relaxed),
        }
    };
}
static FAILED: AtomicBool = AtomicBool::new(false);
/// How a C caller tells a position or a count from an error
#[inline]
fn check(result: impl Into<i64>) -> Result<i64, ()> {
    let result = result.into();
    if result >= 0 { Ok(result) } else { Err(()) }
}
macro_rules! c_offer {
    ($offer:ident, $to:expr, $message:expr) => {
        $offer($to.get_inner(), $message.as_ptr(), $message.len(), None, null_mut())
    };
}
macro_rules! c_claim {
    ($try_claim:ident, $to:expr, $message:expr) => {{
        let mut claim = std::mem::MaybeUninit::<aeron_buffer_claim_t>::uninit();
        let position = $try_claim($to.get_inner(), $message.len(), claim.as_mut_ptr());
        if position >= 0 {
            let data = claim.assume_init_ref().data;
            data.copy_from_nonoverlapping($message.as_ptr(), $message.len());
            aeron_buffer_claim_commit(claim.as_mut_ptr());
        }
        position
    }};
}
/// Publishes until the end of a term refuses it, which is an admin action. Reads along for room
#[inline]
fn fill_term(reader: &AeronSubscription, mut publish: impl FnMut() -> Result<i64, AeronOfferError>) -> u64 {
    loop {
        match publish() {
            Ok(_) => _ = reader.poll_fragments(|_, _| {}, 100),
            Err(AeronOfferError::BackPressured) => std::thread::yield_now(),
            refused => return u64::from(refused == Err(AeronOfferError::AdminAction)),
        }
    }
}
macro_rules! c_poll {
    ($sum:ident, $target:expr, $handler:expr, $clientd:expr, $limit:literal) => {
        let polled = aeron_subscription_poll($target.get_inner(), Some($handler), $clientd.cast(), $limit);
        add!($sum, check(polled), count => count as u64)
    };
}

#[rustfmt::skip]
#[allow(clippy::missing_transmute_annotations)]
fn rows() -> Vec<Row> {
    use std::mem::transmute;
    rows! {
        "offer", 0 => 1, +0 "", |r, sum|
            c { add!(sum, check(c_offer!(aeron_publication_offer, r.publication, PAYLOAD)), _ => 1); }
            rust { add!(sum, r.publication.offer(&PAYLOAD), _ => 1); }
        "exclusive offer", 0 => 1, +0 "", |r, sum|
            c { add!(sum, check(c_offer!(aeron_exclusive_publication_offer, r.exclusive, PAYLOAD)), _ => 1); }
            rust { add!(sum, r.exclusive.offer(&PAYLOAD), _ => 1); }
        "try_claim and commit", 0 => 1, +0 "", |r, sum|
            c { add!(sum, check(c_claim!(aeron_publication_try_claim, r.publication, PAYLOAD)), _ => 1); }
            rust { add!(sum, r.publication.try_claim(32), mut claim => { claim.data().copy_from_slice(&PAYLOAD); claim.commit(); 1 }); }
        "exclusive try_claim and commit", 0 => 1, +0 "", |r, sum|
            c { add!(sum, check(c_claim!(aeron_exclusive_publication_try_claim, r.exclusive, PAYLOAD)), _ => 1); }
            rust { add!(sum, r.exclusive.try_claim(32), mut claim => { claim.data().copy_from_slice(&PAYLOAD); claim.commit(); 1 }); }
        "offer, not connected", 0 => 1, +17 DECODES, |r, sum|
            c { sum += u64::from(c_offer!(aeron_publication_offer, r.unheard.0, PAYLOAD) == AERON_PUBLICATION_NOT_CONNECTED); }
            rust { sum += u64::from(matches!(r.unheard.0.offer(&PAYLOAD), Err(AeronOfferError::NotConnected))); }
        "exclusive try_claim, not connected", 0 => 1, +15 DECODES, |r, sum|
            c { sum += u64::from(c_claim!(aeron_exclusive_publication_try_claim, r.unheard.1, PAYLOAD) == AERON_PUBLICATION_NOT_CONNECTED); }
            rust { sum += u64::from(matches!(r.unheard.1.try_claim(32), Err(AeronOfferError::NotConnected))); }
        "offer, back pressured", 0 => 1, +19 DECODES, |r, sum|
            c { sum += u64::from(c_offer!(aeron_publication_offer, r.full.0, PAYLOAD) == AERON_PUBLICATION_BACK_PRESSURED); }
            rust { sum += u64::from(matches!(r.full.0.offer(&PAYLOAD), Err(AeronOfferError::BackPressured))); }
        "exclusive try_claim, back pressured", 0 => 1, +17 DECODES, |r, sum|
            c { sum += u64::from(c_claim!(aeron_exclusive_publication_try_claim, r.full.1, PAYLOAD) == AERON_PUBLICATION_BACK_PRESSURED); }
            rust { sum += u64::from(matches!(r.full.1.try_claim(32), Err(AeronOfferError::BackPressured))); }
        "offers up to an admin action", 0 => 1, +1_000_000 WAITS, |r, sum|
            c { sum += fill_term(&r.reader, || AeronOfferError::from_position(c_offer!(aeron_publication_offer, r.short.0, LARGE))); }
            rust { sum += fill_term(&r.reader, || r.short.0.offer(&LARGE)); }
        "exclusive claims up to an admin action", 0 => 1, +1_000_000 WAITS, |r, sum|
            c { sum += fill_term(&r.reader, || AeronOfferError::from_position(c_claim!(aeron_exclusive_publication_try_claim, r.short.1, LARGE))); }
            rust { sum += fill_term(&r.reader, || r.short.1.try_claim(LARGE.len()).map(|claim| claim.commit())); }
        "poll, no message", 0 => 0, +1 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_bytes, &raw mut sum, 10); }
            rust { add!(sum, r.subscription.poll_fragments(|m, _| sum += m.len() as u64, 10), count => count as u64); }
        "poll 6 images, no message", 0 => 0, +1 CAPTURE, |r, sum|
            c { c_poll!(sum, r.six, c_bytes, &raw mut sum, 10); }
            rust { add!(sum, r.six.poll_fragments(|m, _| sum += m.len() as u64, 10), count => count as u64); }
        "poll, 1 message", 1 => MESSAGE, +2 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_bytes, &raw mut sum, 1); }
            rust { add!(sum, r.subscription.poll_fragments(|m, _| sum += m.len() as u64, 1), count => count as u64); }
        "poll, 10 messages", 10 => 10 * MESSAGE, +11 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_bytes, &raw mut sum, 10); }
            rust { add!(sum, r.subscription.poll_fragments(|m, _| sum += m.len() as u64, 10), count => count as u64); }
        "poll, 10 messages and header positions", 10 => 10 * MESSAGE, +1 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_position, &raw mut sum, 10); }
            rust { add!(sum, r.subscription.poll_fragments(|m, h| sum += m.len() as u64 + u64::from(h.position() < 0), 10), count => count as u64); }
        "poll, 10 messages and header flags", 10 => 10 * MESSAGE, +1 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_flags, &raw mut sum, 10); }
            rust { add!(sum, r.subscription.poll_fragments(|m, h| sum += m.len() as u64 + u64::from(h.flags() != ONLY), 10), count => count as u64); }
        "poll, 10 messages and start positions", 10 => 10 * MESSAGE, +1 CAPTURE, |r, sum|
            c { c_poll!(sum, r.subscription, c_start, &raw mut sum, 10); }
            rust { add!(sum, r.subscription.poll_fragments(|m, h| sum += m.len() as u64 + u64::from(h.start_position() < 0), 10), count => count as u64); }
        "assembler, no message", 0 => 0, +3 PANIC, |r, sum|
            c { c_poll!(sum, r.subscription, transmute(aeron_fragment_assembler_handler as *const ()), r.c_assembler, 10); }
            rust { add!(sum, r.assembler.poll(&r.subscription, 10), count => count as u64); }
        "assembler, 10 messages", 10 => 10, +3 PANIC, |r, sum|
            c { c_poll!(sum, r.subscription, transmute(aeron_fragment_assembler_handler as *const ()), r.c_assembler, 10); }
            rust { add!(sum, r.assembler.poll(&r.subscription, 10), count => count as u64); }
        "counter value", 0 => 1, +4 COUNTER, |r, sum|
            c { sum += u64::from(AtomicI64::from_ptr(aeron_counters_reader_addr(aeron_counters_reader(r.client.get_inner()), r.counter)).load(Acquire) >= 0); }
            rust { add!(sum, r.client.counters_reader().get_counter_value(r.counter), value => u64::from(value >= 0)); }
        "publication is_connected", 0 => 1, +0 "", |r, sum|
            c { sum += u64::from(aeron_publication_is_connected(r.publication.get_inner())); }
            rust { sum += u64::from(r.publication.is_connected()); }
        "client check_open", 0 => 1, +0 "", |r, sum|
            c { if aeron_is_closed(r.client.get_inner()) { FAILED.store(true, Relaxed) } else { sum += 1 } }
            rust { add!(sum, r.client.check_open(), () => 1); }
        "client main_do_work", 0 => 0, +0 "", |r, sum|
            c { sum += u64::from(aeron_main_do_work(r.invoker.get_inner()) < 0); }
            rust { sum += u64::from(r.invoker.main_do_work().is_err()); }
        "client do_work, invoker mode", 0 => 0, +0 "", |r, sum|
            c { sum += u64::from(aeron_context_get_use_conductor_agent_invoker(aeron_context(r.invoker.get_inner())) && aeron_main_do_work(r.invoker.get_inner()) < 0); }
            rust { sum += u64::from(r.invoker.do_work().is_err()); }
        "client do_work, conductor thread", 0 => 0, +0 "", |r, sum|
            c { sum += u64::from(aeron_context_get_use_conductor_agent_invoker(aeron_context(r.client.get_inner())) || aeron_is_closed(r.client.get_inner())); }
            rust { sum += u64::from(r.client.do_work().is_err()); }
    }
}

/// Asks callgrind to start or stop collecting (2), or to write the counts under a label (3).
/// Outside valgrind these instructions do nothing.
#[rustfmt::skip]
fn callgrind(request: usize, label: *const u8) {
    let request = [0x4354_0000 + request, label as usize, 0, 0, 0, 0];
    // SAFETY: the request sequence of valgrind.h, which only reads `request`
    unsafe {
        #[cfg(target_arch = "x86_64")]
        std::arch::asm!("rol rdi, 3", "rol rdi, 13", "rol rdi, 61", "rol rdi, 51", "xchg rbx, rbx",
            in("rax") request.as_ptr(), inout("rdx") 0usize => _);
        #[cfg(target_arch = "aarch64")]
        std::arch::asm!("ror x12, x12, #3", "ror x12, x12, #13", "ror x12, x12, #51", "ror x12, x12, #61", "orr x10, x10, x10",
            in("x4") request.as_ptr(), inout("x3") 0usize => _);
    }
}

fn count() -> Result<(), Box<dyn Error>> {
    let driver = EmbeddedDriver::launch_with(|context| {
        context.set_client_liveness_timeout(TIMEOUT)?;
        context.set_image_liveness_timeout(TIMEOUT)?;
        context.set_publication_unblock_timeout(TIMEOUT * 2)?;
        Ok(())
    })?;
    let connect = |invoker: bool| -> Result<Aeron, AeronCError> {
        let context = AeronContext::new()?;
        context.set_dir(&driver.dir().into_c_string())?;
        context.set_driver_timeout(TIMEOUT)?;
        // SAFETY: only this thread uses the client
        unsafe { context.set_use_conductor_agent_invoker(invoker)? };
        let client = Aeron::new(&context)?;
        client.start()?;
        Ok(client)
    };
    let client = connect(false)?;
    // Half a term holds everything that a stream sends here, so nothing refuses an offer
    let ipc = c"aeron:ipc?term-length=8m";
    let small = c"aeron:ipc?term-length=64k";
    // Without one of these, the wait below fails
    let _silent = [(); 6].map(|()| client.add_exclusive_publication(small, 3, TIMEOUT));
    let _unread = [2, 5].map(|stream| client.add_subscription(ipc, stream, TIMEOUT));
    let pair = |stream| -> Result<Pair, AeronCError> {
        let exclusive = client.add_exclusive_publication(small, stream, TIMEOUT)?;
        Ok((client.add_publication(small, stream, TIMEOUT)?, exclusive))
    };
    let mut rig = Rig {
        unheard: pair(4)?,
        full: pair(5)?,
        short: pair(6)?,
        reader: client.add_subscription(ipc, 6, TIMEOUT)?,
        publication: client.add_publication(ipc, 1, TIMEOUT)?,
        subscription: client.add_subscription(ipc, 1, TIMEOUT)?,
        exclusive: client.add_exclusive_publication(ipc, 2, TIMEOUT)?,
        six: client.add_subscription(ipc, 3, TIMEOUT)?,
        counter: AeronSystemCounterType::BytesSent as i32,
        assembler: FragmentAssembler::new(Bytes(0))?,
        c_assembler: null_mut(),
        client: client.clone(),
        invoker: connect(true)?,
    };
    // The driver opens half a term to a publisher, and no more while nobody reads
    let deadline = Instant::now() + TIMEOUT;
    while rig.publication.position_limit().min(rig.exclusive.position_limit()) <= 0
        || rig.full.0.position().min(rig.full.1.position()) < 32 * 1024
        || rig.six.image_count()? < 6
    {
        assert!(Instant::now() < deadline, "the streams never got ready");
        _ = (rig.full.0.offer(&PAYLOAD), rig.full.1.offer(&PAYLOAD));
        std::thread::yield_now();
    }
    let mut assembled = 0u64;
    // SAFETY: `assembled` lives as long as every poll with the assembler
    unsafe { aeron_fragment_assembler_create(&mut rig.c_assembler, Some(c_bytes), (&raw mut assembled).cast()) };
    for (index, row) in rows().iter().enumerate() {
        for (side, run) in [("c", row.c), ("rust", row.rust)] {
            let label = CString::new(format!("{index} {side}"))?;
            for _ in 0..RUNS {
                for _ in 0..PASSES * row.messages {
                    rig.publication.offer(&PAYLOAD)?;
                }
                // Not counted: the conductor's first pass after a pause does its periodic work
                run(&mut rig, usize::from(row.messages == 0));
                callgrind(2, std::ptr::null());
                let sum = run(&mut rig, PASSES);
                callgrind(2, std::ptr::null());
                assert_eq!(sum, PASSES as u64 * row.expect, "wrong sum: {} ({side})", row.name);
                assert!(!FAILED.load(Relaxed), "a call failed: {} ({side})", row.name);
                callgrind(3, label.as_ptr().cast());
                while rig.subscription.poll_fragments(|_, _| {}, 1000)? > 0 {}
            }
        }
    }
    // The assembler rows add up what the poll returns, so ask the handlers what reached them
    let handled = [black_box(assembled), rig.assembler.handler_mut().0];
    let sent = (RUNS * PASSES * 10 * PAYLOAD.len()) as u64;
    assert_eq!(handled, [sent; 2], "messages missed the assembler's handler");
    // Proves in every run that an allocation shows up
    for _ in 0..RUNS {
        callgrind(2, std::ptr::null());
        drop(black_box(Box::new(1u64)));
        callgrind(2, std::ptr::null());
        callgrind(3, c"heap".as_ptr().cast());
    }
    Ok(())
}

/// The instructions per pass in the cheapest run of one loop, and whether any run used the heap
fn measured(dumps: &[String], label: &str) -> Result<(f64, bool), Box<dyn Error>> {
    let trigger = format!("desc: Trigger: Client Request: {label}\n");
    let runs = dumps.iter().filter(|dump| dump.contains(&trigger));
    let mut totals = Vec::<u64>::new();
    let (mut heap, mut in_heap, mut of_callee) = (false, false, false);
    for line in runs.flat_map(|dump| dump.lines()) {
        if let Some(total) = line.strip_prefix("totals: ") {
            totals.push(total.trim().parse()?);
        } else if let Some(name) = line.strip_prefix("fn=") {
            // Callgrind writes a nested call of `free` as `free'2`
            let name = name.trim_start_matches("__libc_").split('\'').next();
            in_heap = HEAP.split(' ').any(|heap| Some(heap) == name);
        }
        // A line of numbers is an instruction that ran in this function, or after `calls=` in the
        // one it called. On arm64 callgrind also names functions in which nothing ran
        heap |= in_heap && !of_callee && line.starts_with(|c: char| c.is_ascii_digit());
        of_callee = line.starts_with("calls=");
    }
    totals.sort();
    assert!(totals.len() == RUNS && totals[0] > 0, "{label} counted {totals:?}");
    Ok((totals[0] as f64 / PASSES as f64, heap))
}

fn main() -> Result<ExitCode, Box<dyn Error>> {
    if std::env::args().nth(1).as_deref() == Some("count") {
        return count().map(|()| ExitCode::SUCCESS);
    }
    let folder = std::env::temp_dir().join(format!("ergo-aeron-instructions-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let status = Command::new("valgrind")
        .args("--tool=callgrind --quiet --fair-sched=yes --collect-atstart=no".split(' '))
        .args(["--compress-strings=no", "--compress-pos=no"])
        .arg(format!("--callgrind-out-file={}/counts", folder.display()))
        .arg(std::env::current_exe()?)
        .arg("count")
        .status()
        .map_err(|error| format!("cannot run valgrind: {error}"))?;
    assert!(status.success(), "the counted run failed: {status}");
    let read = std::fs::read_dir(&folder)?.map(|file| std::fs::read_to_string(file?.path()));
    let dumps = read.collect::<Result<Vec<_>, _>>()?;
    std::fs::remove_dir_all(&folder)?;
    assert!(measured(&dumps, "heap")?.1, "the test allocation did not show");
    let mut code = ExitCode::SUCCESS;
    println!("{:<45}C  ergo-aeron  allowed", "instructions per call");
    for (index, row) in rows().iter().enumerate() {
        let (c, c_heap) = measured(&dumps, &format!("{index} c"))?;
        let (rust, rust_heap) = measured(&dumps, &format!("{index} rust"))?;
        let mut note = row.reason;
        // Half an instruction for what the loop does once
        if rust > c + row.allowance + 0.5 {
            (note, code) = ("TOO MANY", ExitCode::FAILURE);
        }
        if c_heap || rust_heap {
            (note, code) = (if rust_heap { "ALLOCATES" } else { "C ALLOCATES" }, ExitCode::FAILURE);
        }
        let allowed = format!("+{}", row.allowance);
        println!("{:<38}{c:>8.1}{rust:>12.1}{allowed:>9}  {note}", row.name);
    }
    Ok(code)
}
