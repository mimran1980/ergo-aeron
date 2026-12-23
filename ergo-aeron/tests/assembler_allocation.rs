//! A reserved assembler reads its first fragmented message without allocating, even when that is
//! the first poll on its thread.
//!
//! This binary counts both allocators: Rust's global one, and Aeron's `aeron_alloc.c`, which
//! every allocation in Aeron's C client goes through.

use ergo_aeron::bindings::aeron_controlled_fragment_handler_action_t::{self, AERON_ACTION_CONTINUE};
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ffi::{c_int, c_void};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const MTU: usize = 1408;
const FRAGMENTS: usize = 73;
/// Exactly the reserved capacity: 100,448 bytes. Aeron's smallest buffer is 4,096 bytes, so a
/// message that fits it would not show whether the reservation reached the size asked for
const MESSAGE: usize = FRAGMENTS * (MTU - bindings::AERON_DATA_HEADER_LENGTH);
const LARGER: usize = 2 * MESSAGE;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn count_allocation() {
    ALLOCATIONS.with(|count| count.set(count.get() + 1));
}

/// Allocations and reallocations this thread makes, in Rust and in Aeron C, while `f` runs
fn allocations_during(f: impl FnOnce()) -> usize {
    let before = ALLOCATIONS.with(Cell::get);
    f();
    ALLOCATIONS.with(Cell::get) - before
}

struct CountingAllocator;

// SAFETY: every call goes to the system allocator unchanged
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static RUST_ALLOCATOR: CountingAllocator = CountingAllocator;

/// The four functions of `aeron_alloc.c`. The linker finds them here first, so it leaves that file
/// out of this binary.
mod aeron_c_allocator {
    use super::*;

    unsafe extern "C" {
        fn calloc(count: usize, size: usize) -> *mut c_void;
        fn realloc(pointer: *mut c_void, size: usize) -> *mut c_void;
        fn posix_memalign(out: *mut *mut c_void, alignment: usize, size: usize) -> c_int;
        fn free(pointer: *mut c_void);
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn aeron_alloc(out: *mut *mut c_void, size: usize) -> c_int {
        count_allocation();
        // SAFETY: Aeron passes a writable output pointer
        unsafe {
            *out = calloc(1, size);
            if (*out).is_null() { -1 } else { 0 }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn aeron_alloc_aligned(
        out: *mut *mut c_void,
        offset: *mut usize,
        size: usize,
        alignment: usize,
    ) -> c_int {
        count_allocation();
        // SAFETY: Aeron passes writable output pointers and a power-of-two alignment
        unsafe {
            if posix_memalign(out, alignment, size) != 0 {
                return -1;
            }
            (*out).write_bytes(0, size);
            *offset = 0;
        }
        0
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn aeron_reallocf(pointer: *mut *mut c_void, size: usize) -> c_int {
        count_allocation();
        // SAFETY: Aeron passes null or a pointer from this allocator, and never a zero size
        unsafe {
            *pointer = realloc(*pointer, size);
            if (*pointer).is_null() { -1 } else { 0 }
        }
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn aeron_free(pointer: *mut c_void) {
        // SAFETY: Aeron passes null or a pointer from this allocator
        unsafe { free(pointer) }
    }
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

/// A callback that stores the length of each message that arrives whole
fn record(delivered: &Cell<usize>) -> impl Fn(&[u8], &AeronHeader) + '_ {
    |message, _| {
        if message
            .iter()
            .enumerate()
            .all(|(index, &byte)| byte == (index % 251) as u8)
        {
            delivered.set(message.len());
        }
    }
}

fn record_controlled(
    delivered: &Cell<usize>,
) -> impl Fn(&[u8], &AeronHeader) -> aeron_controlled_fragment_handler_action_t + '_ {
    let record = record(delivered);
    move |message, header| {
        record(message, header);
        AERON_ACTION_CONTINUE
    }
}

/// One poll of up to [`FRAGMENTS`] fragments
type Poll<'a> = Box<dyn FnMut() -> Result<i32, AeronCError> + 'a>;
/// Builds an assembler for a session. The cell gets the length of each message it delivers
type Create = for<'a> fn(&'a AeronSubscription, i32, &'a Cell<usize>) -> Poll<'a>;

/// Creates an assembler on a new thread, sends it a fragmented message, and counts the allocations
/// of the poll that delivers it, which is the first poll of that thread.
fn first_poll_allocations(client: &Aeron, stream_id: i32, create: Create) -> usize {
    let publication = client.add_publication(AERON_IPC_STREAM, stream_id, TIMEOUT).unwrap();
    let subscription = client.add_subscription(AERON_IPC_STREAM, stream_id, TIMEOUT).unwrap();
    let session_id = publication.session_id();
    let deadline = Instant::now() + TIMEOUT;
    let (ready, is_ready) = std::sync::mpsc::channel();
    let (sent, is_sent) = std::sync::mpsc::channel();

    let poller = std::thread::spawn(move || {
        while subscription.image_by_session_id(session_id).is_none() {
            assert!(Instant::now() < deadline, "the subscription sees the publisher");
            std::thread::yield_now();
        }
        let delivered = Cell::new(0);
        let mut poll = create(&subscription, session_id, &delivered);
        ready.send(()).unwrap();
        is_sent.recv().unwrap();

        let allocations = allocations_during(|| assert_eq!(poll().unwrap() as usize, FRAGMENTS));
        assert_eq!(delivered.get(), MESSAGE);

        // A message over the reserved capacity still arrives whole
        while delivered.get() != LARGER {
            assert!(Instant::now() < deadline, "the larger message arrives");
            poll().unwrap();
        }
        allocations
    });

    is_ready.recv().unwrap();
    for length in [MESSAGE, LARGER] {
        let message = pattern(length);
        while publication.offer(&message).is_err() {
            assert!(Instant::now() < deadline, "the publication accepts the message");
            std::thread::yield_now();
        }
    }
    sent.send(()).unwrap();
    poller.join().unwrap()
}

fn driver(name: &str) -> EmbeddedDriver {
    let directory = std::env::temp_dir().join(format!("ergo-aeron-{name}-allocation-{}", std::process::id()));
    EmbeddedDriver::launch_with(|context| {
        context.set_ipc_mtu_length(MTU)?;
        context
            .set_dir(&directory.to_string_lossy().into_c_string())
            .map(|_| ())
    })
    .unwrap()
}

#[test]
fn gathering_offers_do_not_allocate() {
    let driver = driver("gather");
    let client = Aeron::connect_dir(driver.dir()).unwrap();
    let publication = client.add_publication(AERON_IPC_STREAM, 9601, TIMEOUT).unwrap();
    let exclusive = client
        .add_exclusive_publication(AERON_IPC_STREAM, 9602, TIMEOUT)
        .unwrap();
    let subscriptions = [9601, 9602].map(|stream| client.add_subscription(AERON_IPC_STREAM, stream, TIMEOUT).unwrap());
    let deadline = Instant::now() + TIMEOUT;
    // Whole messages, then fragmented ones
    for part in [vec![7; 16], vec![7; MTU]] {
        for count in [1, 2, MAX_OFFER_PARTS] {
            let parts = vec![part.as_slice(); count];
            let mut stamp = 0;
            type Offer<'a> = &'a mut dyn FnMut() -> Result<i64, AeronOfferError>;
            let offers: [Offer; 4] = [
                &mut || publication.offer_parts(&parts),
                &mut || exclusive.offer_parts(&parts),
                &mut || publication.offer_parts_with_supplier(&parts, |_| 5),
                &mut || {
                    exclusive.offer_parts_with_supplier(&parts, |_| {
                        stamp += 1;
                        stamp
                    })
                },
            ];
            for offer in offers {
                // Every attempt counts, refused ones too
                let mut sent = false;
                while !sent {
                    assert!(Instant::now() < deadline, "the publication accepts the message");
                    let allocations = allocations_during(|| sent = offer().is_ok());
                    assert_eq!(allocations, 0, "{count} parts of {} bytes", part.len());
                    for subscription in &subscriptions {
                        subscription.poll_fragments(|_, _| (), FRAGMENTS).unwrap();
                    }
                }
            }
        }
    }
}

#[test]
fn a_reserved_assembler_reads_its_first_fragmented_message_without_allocating() {
    let driver = driver("assembler");
    let client = Aeron::connect_dir(driver.dir()).unwrap();

    // Without a reservation the message allocates its buffer in C, so the count sees C
    let unreserved = first_poll_allocations(&client, 9500, |subscription, _, delivered| {
        let mut assembler = FragmentAssembler::new(record(delivered)).unwrap();
        Box::new(move || assembler.poll(subscription, FRAGMENTS))
    });
    assert_ne!(unreserved, 0);

    let reserved: [(&str, Create); 6] = [
        ("FragmentAssembler", |subscription, session_id, delivered| {
            let mut assembler = FragmentAssembler::new(record(delivered)).unwrap();
            assembler.reserve_session_buffer(session_id, MESSAGE).unwrap();
            Box::new(move || assembler.poll(subscription, FRAGMENTS))
        }),
        ("ControlledFragmentAssembler", |subscription, session_id, delivered| {
            let mut assembler = ControlledFragmentAssembler::new(record_controlled(delivered)).unwrap();
            assembler.reserve_session_buffer(session_id, MESSAGE).unwrap();
            Box::new(move || assembler.poll(subscription, FRAGMENTS))
        }),
        (
            "AeronFragmentClosureAssembler",
            |subscription, session_id, delivered| {
                let mut assembler = AeronFragmentClosureAssembler::new().unwrap();
                assembler.reserve_session_buffer(session_id, MESSAGE).unwrap();
                Box::new(move || assembler.poll(subscription, record(delivered), FRAGMENTS))
            },
        ),
        (
            "AeronControlledFragmentClosureAssembler",
            |subscription, session_id, delivered| {
                let mut assembler = AeronControlledFragmentClosureAssembler::new().unwrap();
                assembler.reserve_session_buffer(session_id, MESSAGE).unwrap();
                Box::new(move || assembler.poll(subscription, record_controlled(delivered), FRAGMENTS))
            },
        ),
        ("AeronImageFragmentAssembler", |subscription, session_id, delivered| {
            let image = subscription.image_by_session_id(session_id).unwrap();
            let mut assembler = AeronImageFragmentAssembler::with_capacity(record(delivered), MESSAGE).unwrap();
            Box::new(move || assembler.poll(&image, FRAGMENTS))
        }),
        (
            "AeronImageControlledFragmentAssembler",
            |subscription, session_id, delivered| {
                let image = subscription.image_by_session_id(session_id).unwrap();
                let mut assembler =
                    AeronImageControlledFragmentAssembler::with_capacity(record_controlled(delivered), MESSAGE)
                        .unwrap();
                Box::new(move || assembler.poll(&image, FRAGMENTS))
            },
        ),
    ];
    for (stream_id, (name, create)) in (9501..).zip(reserved) {
        assert_eq!(first_poll_allocations(&client, stream_id, create), 0, "{name}");
    }
}
