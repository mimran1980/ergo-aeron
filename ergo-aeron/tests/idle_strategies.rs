//! Idle strategies as an application that forbids `unsafe` chooses them and reads them back.
#![forbid(unsafe_code)]

use ergo_aeron::extensions::IdleStrategy;
use ergo_aeron::testing::EmbeddedDriver;
use ergo_aeron::{
    AERON_IPC_STREAM, Aeron, AeronCError, AeronContext, AeronDriverContext, AeronThreadingMode, DriverIdleStrategies,
    IdleStrategyRole, IntoCString, NativeIdleStrategy,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

const ROLES: [IdleStrategyRole; 6] = [
    IdleStrategyRole::Conductor,
    IdleStrategyRole::Sender,
    IdleStrategyRole::Receiver,
    IdleStrategyRole::SharedNetwork,
    IdleStrategyRole::Shared,
    IdleStrategyRole::NativeResourceAgent,
];

const STRATEGIES: [NativeIdleStrategy; 7] = [
    NativeIdleStrategy::NoOp,
    NativeIdleStrategy::BusySpin,
    NativeIdleStrategy::Yielding,
    NativeIdleStrategy::Sleeping(Duration::from_micros(50)),
    NativeIdleStrategy::Sleeping(Duration::from_millis(1)),
    NativeIdleStrategy::DEFAULT_BACKOFF,
    NativeIdleStrategy::Backoff {
        max_spins: 5,
        max_yields: 7,
        min_park: Duration::from_micros(50),
        max_park: Duration::from_micros(200),
    },
];

/// Sends one message over IPC, which needs the client's conductor and the driver's threads
fn round_trip(client: &Aeron) {
    let publication = client.add_publication(AERON_IPC_STREAM, 1001, TIMEOUT).unwrap();
    let subscription = client.add_subscription(AERON_IPC_STREAM, 1001, TIMEOUT).unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    while publication.offer(b"idle").is_err() {
        assert!(std::time::Instant::now() < deadline, "no offer succeeded");
        std::thread::yield_now();
    }
    while subscription.poll_fragments(|_, _| {}, 1).unwrap() == 0 {
        assert!(std::time::Instant::now() < deadline, "no message arrived");
        std::thread::yield_now();
    }
}

#[test]
fn a_client_starts_with_each_strategy_and_reads_it_back() {
    let driver = EmbeddedDriver::launch().unwrap();
    for strategy in STRATEGIES {
        let context = AeronContext::with_idle_strategy(strategy).unwrap();
        assert_eq!(context.get_idle_strategy(), Some(strategy));
        context.set_dir(&driver.dir().into_c_string()).unwrap();
        let client = Aeron::new(&context).unwrap();
        client.start().unwrap();
        assert_eq!(client.context().get_idle_strategy(), Some(strategy));
        round_trip(&client);
    }
}

#[test]
fn a_new_client_context_sleeps_for_aerons_default() {
    with_environment("a_new_client_context_sleeps_for_aerons_default", &[], || {
        assert_eq!(
            AeronContext::new().unwrap().get_idle_strategy(),
            Some(NativeIdleStrategy::Sleeping(Duration::from_millis(16)))
        );
    });
}

#[test]
fn a_driver_starts_with_each_strategy_in_every_role_and_reads_it_back() {
    for strategy in STRATEGIES {
        for mode in [AeronThreadingMode::Dedicated, AeronThreadingMode::SharedNetwork] {
            let strategies = ROLES
                .into_iter()
                .fold(DriverIdleStrategies::default(), |all, role| all.with(role, strategy));
            let context = AeronDriverContext::with_idle_strategies(strategies).unwrap();
            context.set_threading_mode(mode).unwrap();
            let driver = EmbeddedDriver::launch_with_context(context).unwrap();
            for role in ROLES {
                assert_eq!(driver.context().get_idle_strategy(role), Some(strategy), "{role:?}");
            }
            round_trip(&Aeron::connect_dir(driver.dir()).unwrap());
        }
    }
}

/// Runs `check` in a second run of `test`, whose process has only these Aeron variables and none of
/// the developer's. C reads the environment, so changing it here would race the other tests.
fn with_environment(test: &str, variables: &[(&str, &str)], check: impl FnOnce()) {
    const CHILD: &str = "ERGO_AERON_IDLE_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return check();
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("AERON_") {
            command.env_remove(name);
        }
    }
    let output = command
        .args(["--exact", test])
        .env(CHILD, "1")
        .envs(variables.iter().copied())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && text.contains("1 passed"), "{text}");
}

#[test]
fn the_default_backoff_is_what_aeron_uses_for_the_driver() {
    with_environment("the_default_backoff_is_what_aeron_uses_for_the_driver", &[], || {
        assert_eq!(
            NativeIdleStrategy::DEFAULT_BACKOFF,
            NativeIdleStrategy::Backoff {
                max_spins: 10,
                max_yields: 20,
                min_park: Duration::from_micros(1),
                max_park: Duration::from_millis(1),
            }
        );
        let context = AeronDriverContext::new().unwrap();
        for role in ROLES {
            // The native resource agent only runs commands such as name lookups
            let expected = match role {
                IdleStrategyRole::NativeResourceAgent => NativeIdleStrategy::Sleeping(Duration::from_millis(1)),
                _ => NativeIdleStrategy::DEFAULT_BACKOFF,
            };
            assert_eq!(context.get_idle_strategy(role), Some(expected), "{role:?}");
        }
    });
}

/// A trading application's setup: only the roles that carry its messages spin, and which those
/// are depends on the threading mode it reads at run time
fn spinning_context(mode: AeronThreadingMode) -> Result<AeronDriverContext, AeronCError> {
    let spin = NativeIdleStrategy::NoOp;
    let strategies = DriverIdleStrategies::default();
    let context = AeronDriverContext::with_idle_strategies(match mode {
        AeronThreadingMode::Dedicated => strategies
            .with(IdleStrategyRole::Sender, spin)
            .with(IdleStrategyRole::Receiver, spin),
        AeronThreadingMode::SharedNetwork => strategies.with(IdleStrategyRole::SharedNetwork, spin),
        _ => strategies.with(IdleStrategyRole::Shared, spin),
    })?;
    context.set_threading_mode(mode)?;
    Ok(context)
}

#[test]
fn an_application_picks_roles_from_the_threading_mode_and_refuses_a_driver_that_would_sleep() {
    use IdleStrategyRole::{Receiver, Sender, Shared, SharedNetwork};
    const NAME: &str = "an_application_picks_roles_from_the_threading_mode_and_refuses_a_driver_that_would_sleep";
    with_environment(NAME, &[], || {
        for (mode, spinning) in [
            (AeronThreadingMode::Dedicated, &[Sender, Receiver][..]),
            (AeronThreadingMode::SharedNetwork, &[SharedNetwork]),
            (AeronThreadingMode::Shared, &[Shared]),
            (AeronThreadingMode::Invoker, &[Shared]),
        ] {
            let context = spinning_context(mode).unwrap();
            for role in ROLES {
                assert_eq!(
                    context.busy_spins(role),
                    spinning.contains(&role),
                    "{role:?} in {mode:?}"
                );
            }
            let driver = EmbeddedDriver::launch_with_context(context).unwrap();
            round_trip(&Aeron::connect_dir(driver.dir()).unwrap());
        }
    });
}

/// Counts its calls, to show that the driver's thread runs it
struct CountedSpin(Arc<AtomicUsize>);
impl IdleStrategy for CountedSpin {
    const BUSY_SPIN: bool = true;

    fn idle(&mut self, _work_count: i32) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn a_rust_strategy_installs_beside_aerons_own() {
    let calls = Arc::new(AtomicUsize::new(0));
    let sender_calls = Arc::clone(&calls);
    let context = AeronDriverContext::with_idle_strategies(
        DriverIdleStrategies::default()
            .with(IdleStrategyRole::Receiver, CountedSpin(Arc::clone(&calls)))
            .with(IdleStrategyRole::Sender, move |_work: i32| {
                sender_calls.fetch_add(1, Ordering::Relaxed);
                std::thread::yield_now();
            })
            .with(IdleStrategyRole::Conductor, NativeIdleStrategy::Yielding),
    )
    .unwrap();
    context.set_threading_mode(AeronThreadingMode::Dedicated).unwrap();
    // The enum names only Aeron's own strategies
    assert_eq!(context.get_idle_strategy(IdleStrategyRole::Receiver), None);
    assert_eq!(context.get_idle_strategy(IdleStrategyRole::Sender), None);
    assert!(context.busy_spins(IdleStrategyRole::Receiver));
    assert!(!context.busy_spins(IdleStrategyRole::Sender));
    assert_eq!(
        context.get_idle_strategy(IdleStrategyRole::Conductor),
        Some(NativeIdleStrategy::Yielding)
    );

    let driver = EmbeddedDriver::launch_with_context(context).unwrap();
    round_trip(&Aeron::connect_dir(driver.dir()).unwrap());
    drop(driver);
    assert!(calls.load(Ordering::Relaxed) > 0);
    assert_eq!(Arc::strong_count(&calls), 1, "the context frees both strategies");
}

#[test]
fn a_role_left_out_follows_its_environment_variable() {
    let variables = [
        // The short and long names of one strategy, with and without its arguments
        ("AERON_CONDUCTOR_IDLE_STRATEGY", "sleeping"),
        ("AERON_CONDUCTOR_IDLE_STRATEGY_INIT_ARGS", "1ms"),
        ("AERON_SENDER_IDLE_STRATEGY", "noop"),
        ("AERON_RECEIVER_IDLE_STRATEGY", "aeron_idle_strategy_backoff"),
        ("AERON_RECEIVER_IDLE_STRATEGY_INIT_ARGS", "5-7-50us-2ms"),
        ("AERON_SHAREDNETWORK_IDLE_STRATEGY", "aeron_idle_strategy_sleeping"),
        ("AERON_SHARED_IDLE_STRATEGY", "sleep-ns"),
        ("AERON_SHARED_IDLE_STRATEGY_INIT_ARGS", "50000"),
    ];
    with_environment("a_role_left_out_follows_its_environment_variable", &variables, || {
        let expected = [
            NativeIdleStrategy::Sleeping(Duration::from_millis(1)),
            NativeIdleStrategy::NoOp,
            NativeIdleStrategy::Backoff {
                max_spins: 5,
                max_yields: 7,
                min_park: Duration::from_micros(50),
                max_park: Duration::from_millis(2),
            },
            // Aeron's bare default, which the enum cannot reach by leaving the duration out
            NativeIdleStrategy::Sleeping(Duration::from_nanos(1)),
            NativeIdleStrategy::Sleeping(Duration::from_micros(50)),
            NativeIdleStrategy::Sleeping(Duration::from_millis(1)),
        ];
        let context = AeronDriverContext::new().unwrap();
        for (role, strategy) in ROLES.into_iter().zip(expected) {
            assert_eq!(context.get_idle_strategy(role), Some(strategy), "{role:?}");
        }

        // A role you name takes your choice, and the others still follow the environment
        let context = AeronDriverContext::with_idle_strategies(
            DriverIdleStrategies::default().with(IdleStrategyRole::Receiver, NativeIdleStrategy::Yielding),
        )
        .unwrap();
        for (role, strategy) in ROLES.into_iter().zip(expected) {
            let strategy = match role {
                IdleStrategyRole::Receiver => NativeIdleStrategy::Yielding,
                _ => strategy,
            };
            assert_eq!(context.get_idle_strategy(role), Some(strategy), "{role:?}");
        }
    });
}

/// Aeron's text form holds 16 digits a setting, and C reports the rest
#[test]
fn a_setting_aeron_cannot_hold_is_an_error() {
    let strategy = NativeIdleStrategy::Backoff {
        max_spins: u64::MAX,
        max_yields: 1,
        min_park: Duration::from_micros(1),
        max_park: Duration::from_millis(1),
    };
    assert!(AeronContext::with_idle_strategy(strategy).is_err());
    let strategies = DriverIdleStrategies::default().with(IdleStrategyRole::Sender, strategy);
    assert!(AeronDriverContext::with_idle_strategies(strategies).is_err());
}
