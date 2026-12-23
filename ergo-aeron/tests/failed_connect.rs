//! A client context whose connection attempt failed must leave the process's memory alone.
//!
//! Aeron maps the driver's `cnc.dat` while it connects. These checks give the address it released
//! to another owner, as the allocator does in a process with several threads, and then look
//! whether that memory is still there. Only Linux lists mappings and refuses to replace one.
#![cfg(target_os = "linux")]

use std::error::Error;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ergo_aeron::bindings::{AERON_RB_TRAILER_LENGTH, aeron_cnc_metadata_t, aeron_semantic_version_compose};
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::{Aeron, AeronContext, IntoCString};

type Res<T> = Result<T, Box<dyn Error>>;

const FILE_LEN: usize = 8192;

unsafe extern "C" {
    fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    fn msync(addr: *mut c_void, len: usize, flags: i32) -> i32;
}

/// Writes the `cnc.dat` of a driver that never sent a heartbeat.
fn write_cnc(dir: &Path) -> Res<PathBuf> {
    let metadata = aeron_cnc_metadata_t {
        // SAFETY: the call only packs its arguments into an integer.
        cnc_version: unsafe { aeron_semantic_version_compose(0, 2, 0) },
        to_driver_buffer_length: 1024 + AERON_RB_TRAILER_LENGTH as i32,
        ..Default::default()
    };
    let mut file = vec![0u8; FILE_LEN];
    // SAFETY: the metadata is a packed struct of integers and the file is longer than it.
    unsafe {
        file.as_mut_ptr()
            .cast::<aeron_cnc_metadata_t>()
            .write_unaligned(metadata)
    };
    std::fs::create_dir_all(dir)?;
    let path = dir.join("cnc.dat");
    std::fs::write(&path, file)?;
    Ok(path)
}

/// The start address of every mapping of `file` in this process.
fn mappings(file: &Path) -> Res<Vec<usize>> {
    let maps = std::fs::read_to_string("/proc/self/maps")?;
    let file = file.to_string_lossy();
    maps.lines()
        .filter(|line| line.contains(&*file))
        .map(|line| Ok(usize::from_str_radix(line.split('-').next().ok_or("no address")?, 16)?))
        .collect()
}

fn context(dir: &Path) -> Res<AeronContext> {
    let context = AeronContext::new()?;
    context.set_dir(&dir.to_string_lossy().into_c_string())?;
    context.set_driver_timeout(Duration::from_millis(500))?;
    Ok(context)
}

/// Fails to connect to a driver that never sent a heartbeat, and returns the address where C
/// mapped the file. C keeps it mapped until the timeout, so another thread can see it.
fn fail_to_connect(context: &AeronContext, cnc: &Path) -> Res<usize> {
    std::thread::scope(|scope| {
        let watcher = scope.spawn(|| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::time::Instant::now() < deadline {
                if let Some(address) = mappings(cnc).ok()?.first() {
                    return Some(*address);
                }
                std::thread::yield_now();
            }
            None
        });
        assert!(Aeron::new(context).is_err());
        let address = watcher.join().map_err(|_| "watcher panicked")?;
        assert!(mappings(cnc)?.is_empty(), "C unmaps the file when the attempt fails");
        Ok(address.ok_or("the file was never mapped")?)
    })
}

/// Memory that something else in the process owns, at the address C released.
struct Tenant(*mut c_void);

impl Tenant {
    fn move_in(address: usize) -> Self {
        const PROT_READ_WRITE: i32 = 1 | 2;
        const PRIVATE_ANONYMOUS_FIXED_NOREPLACE: i32 = 0x02 | 0x20 | 0x10_0000;
        let wanted = address as *mut c_void;
        // SAFETY: NOREPLACE makes the call fail rather than touch an existing mapping.
        let got = unsafe {
            mmap(
                wanted,
                FILE_LEN,
                PROT_READ_WRITE,
                PRIVATE_ANONYMOUS_FIXED_NOREPLACE,
                -1,
                0,
            )
        };
        assert_eq!(got, wanted, "the released address is taken");
        Self(got)
    }

    /// `msync` fails on a range that is not mapped, where a read would crash.
    fn is_still_there(&self) -> bool {
        const MS_ASYNC: i32 = 1;
        // SAFETY: C checks the range and writes nothing to it.
        unsafe { msync(self.0, FILE_LEN, MS_ASYNC) == 0 }
    }
}

// One test: a second one in this process could take the released address first.
#[test]
fn a_failed_connect_never_unmaps_memory_it_released() -> Res<()> {
    let root = std::env::temp_dir().join(format!("ergo-aeron-failed-connect-{}", std::process::id()));
    let mut lost = Vec::new();

    // The context is dropped after one failure.
    let dir = root.join("drop");
    let cnc = write_cnc(&dir)?;
    let ctx = context(&dir)?;
    let tenant = Tenant::move_in(fail_to_connect(&ctx, &cnc)?);
    drop(ctx);
    if !tenant.is_still_there() {
        lost.push("dropping the context after a failure");
    }

    // The next attempt with the same context fails before it maps anything.
    let dir = root.join("retry");
    let cnc = write_cnc(&dir)?;
    let ctx = context(&dir)?;
    let tenant = Tenant::move_in(fail_to_connect(&ctx, &cnc)?);
    std::fs::remove_file(&cnc)?;
    assert!(Aeron::new(&ctx).is_err());
    drop(ctx);
    if !tenant.is_still_there() {
        lost.push("dropping the context after a second failure without a file");
    }

    // The next attempt with the same context connects.
    let dir = root.join("connect");
    let cnc = write_cnc(&dir)?;
    let ctx = context(&dir)?;
    let tenant = Tenant::move_in(fail_to_connect(&ctx, &cnc)?);
    let driver = EmbeddedDriver::launch_with(|c| c.set_dir(&dir.to_string_lossy().into_c_string()).map(drop))?;
    let driver_only = mappings(&cnc)?.len();
    let client = Aeron::new(&ctx)?;
    client.start()?;
    client.add_publication(c"aeron:ipc", 1001, Duration::from_secs(10))?;
    assert_eq!(mappings(&cnc)?.len(), driver_only + 1);
    drop(client);
    drop(ctx);
    assert_eq!(mappings(&cnc)?.len(), driver_only, "the client unmaps the file once");
    if !tenant.is_still_there() {
        lost.push("closing a client that connected on the second attempt");
    }
    drop(driver);

    std::fs::remove_dir_all(&root)?;
    assert!(lost.is_empty(), "another owner's memory was unmapped by: {lost:#?}");
    Ok(())
}
