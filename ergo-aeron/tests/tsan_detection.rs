//! Negative control for the ThreadSanitizer job. Ordinary test runs skip it.
use ergo_aeron::extensions::IdleStrategy;
use ergo_aeron::{
    AeronDriver, AeronDriverContext, AeronThreadingMode, DriverIdleStrategies, IdleStrategyRole, IntoCString,
};
use std::cell::UnsafeCell;
use std::sync::Arc;
use std::time::Duration;

struct DeliberateRace(UnsafeCell<u64>);

// Intentionally unsound. Only the ignored negative control uses this type.
// TSan must reject its shared mutable state inside a Rust callback from C.
unsafe impl Sync for DeliberateRace {}

impl DeliberateRace {
    #[inline(never)]
    fn tsan_rust_callback_write(&self) {
        // Deliberate data race for TSan's negative control, guarded by the test's
        // sanitizer-build assertion. Never copy this into an extension.
        unsafe {
            let value = self.0.get().read_volatile();
            self.0.get().write_volatile(value.wrapping_add(1));
        }
    }
}

struct RacyIdle(Arc<DeliberateRace>);
impl IdleStrategy for RacyIdle {
    const BUSY_SPIN: bool = true;

    fn idle(&mut self, _: i32) {
        self.0.tsan_rust_callback_write();
    }
}

#[test]
#[ignore = "deliberately races; scripts/test-tsan.sh requires a TSan report"]
fn rust_callback_race_is_detected() {
    assert_eq!(option_env!("ERGO_AERON_SYS_SANITIZE"), Some("thread"));
    let shared = Arc::new(DeliberateRace(UnsafeCell::new(0)));
    let context = AeronDriverContext::with_idle_strategies(
        DriverIdleStrategies::default()
            .with(IdleStrategyRole::Sender, RacyIdle(shared.clone()))
            .with(IdleStrategyRole::Receiver, RacyIdle(shared)),
    )
    .unwrap();
    let directory = std::env::temp_dir().join(format!("ergo-aeron-tsan-negative-{}", std::process::id()));
    context.set_dir(&directory.to_string_lossy().into_c_string()).unwrap();
    context.set_dir_delete_on_start(true).unwrap();
    context.set_dir_delete_on_shutdown(true).unwrap();
    context.set_threading_mode(AeronThreadingMode::Dedicated).unwrap();
    let driver = AeronDriver::new(&context).unwrap().start().unwrap();
    std::thread::sleep(Duration::from_millis(250));
    drop(driver);
    panic!("ThreadSanitizer failed to report the deliberate callback race");
}

#[test]
#[ignore = "deliberately races; scripts/test-tsan.sh requires a TSan report"]
fn native_race_is_detected() {
    assert_eq!(option_env!("ERGO_AERON_SYS_SANITIZE"), Some("thread"));
    let context = AeronDriverContext::new().unwrap();
    let address = context.get_inner() as usize;
    // One racing pair goes unreported in up to 70% of runs when a single CPU runs the two
    // threads in turn (measured), so race many pairs: TSan halts at the first report.
    for _ in 0..100 {
        std::thread::scope(|scope| {
            for value in [true, false] {
                scope.spawn(move || {
                    for _ in 0..1_000 {
                        // Deliberate C data race. The context stays allocated through the join.
                        // Safe context handles forbid this sharing; the negative control bypasses it.
                        unsafe {
                            ergo_aeron::bindings::aeron_driver_context_set_dir_delete_on_shutdown(
                                address as *mut _,
                                value,
                            );
                        }
                    }
                });
            }
        });
    }
    panic!("ThreadSanitizer failed to report the deliberate native race");
}
