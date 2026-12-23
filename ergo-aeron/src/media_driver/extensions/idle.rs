use super::*;
use crate::{NativeIdleStrategy, ResourceStorage};

/// The driver thread that an idle strategy belongs to. The threading mode decides which run:
///
/// | Mode | Roles |
/// |---|---|
/// | `Dedicated` | `Conductor`, `Sender`, `Receiver`, `NativeResourceAgent` |
/// | `SharedNetwork` | `Conductor`, `SharedNetwork`, `NativeResourceAgent` |
/// | `Shared`, `Invoker` | `Shared` |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleStrategyRole {
    Conductor,
    Sender,
    Receiver,
    /// The one thread that sends and receives
    SharedNetwork,
    /// The one thread that does everything
    Shared,
    /// Runs slow calls, such as name lookups, for the conductor
    NativeResourceAgent,
}

/// Your own idle strategy for a driver thread. Pass it to [`DriverIdleStrategies::with`].
///
/// The thread calls `idle` after each cycle of work. Return at once when `work_count` is positive.
/// Each role owns its value, so calls never overlap. A closure `FnMut(i32) + Send + 'static`
/// implements this trait.
pub trait IdleStrategy: Send + 'static {
    /// Set this to `true` when `idle` never sleeps, yields or parks, so that
    /// [`AeronDriverContext::busy_spins`] reports it. It changes nothing else, and is `false` for a
    /// closure.
    const BUSY_SPIN: bool = false;

    /// Runs after each cycle of work. Return promptly: closing the driver waits for this thread, so
    /// a wait with no timeout hangs the shutdown.
    fn idle(&mut self, work_count: i32);
}

impl<F: FnMut(i32) + Send + 'static> IdleStrategy for F {
    #[inline]
    fn idle(&mut self, work_count: i32) {
        self(work_count);
    }
}

struct IdleOwner<T>(UnsafeCell<T>);
// Only one runner accesses this cell. Context dependency access never exposes
// it, and native shutdown joins the runner before dropping the owner.
unsafe impl<T: IdleStrategy> Sync for IdleOwner<T> {}

const fn inline_state<T>() -> bool {
    !std::mem::needs_drop::<T>() && std::mem::align_of::<T>() <= std::mem::align_of::<*mut T>()
}

unsafe extern "C" fn idle<T: IdleStrategy>(state: *mut c_void, work: i32) {
    // Aeron can free inline values without a destructor. Other values stay in
    // Rust-owned storage. This choice is constant for each callback type.
    let value = if inline_state::<T>() {
        state.cast::<T>()
    } else {
        unsafe { *state.cast::<*mut T>() }
    };
    unsafe { &mut *value }.idle(work);
}

/// The strategy of one driver thread: a [`NativeIdleStrategy`], or a value of your own type that
/// implements [`IdleStrategy`]. [`DriverIdleStrategies::with`] converts either.
pub struct DriverIdleStrategy(Install);

/// Puts the strategy into a context that no driver uses. This runs once, so its dynamic call costs
/// nothing later: C calls `idle::<T>` directly.
type Install = Box<dyn FnOnce(&AeronDriverContext, IdleStrategyRole) -> Result<(), AeronCError> + Send>;

impl From<NativeIdleStrategy> for DriverIdleStrategy {
    fn from(strategy: NativeIdleStrategy) -> Self {
        // SAFETY: `with_idle_strategies` calls this before any driver can use the context.
        Self(Box::new(move |context, role| unsafe {
            context.set_native_idle_strategy(role, strategy)
        }))
    }
}

impl<T: IdleStrategy> From<T> for DriverIdleStrategy {
    fn from(strategy: T) -> Self {
        // SAFETY: `with_idle_strategies` calls this before any driver can use the context.
        Self(Box::new(move |context, role| unsafe {
            context.set_idle_strategy(role, strategy)
        }))
    }
}

/// The idle strategies of the media driver's threads, for
/// [`AeronDriverContext::with_idle_strategies`].
///
/// A role that you leave out keeps the strategy from its environment variable, such as
/// `AERON_SENDER_IDLE_STRATEGY`, or Aeron's default.
#[derive(Default)]
#[must_use]
pub struct DriverIdleStrategies(Vec<(IdleStrategyRole, DriverIdleStrategy)>);

impl DriverIdleStrategies {
    /// Choose the strategy of one role: a [`NativeIdleStrategy`], or your own [`IdleStrategy`].
    pub fn with(mut self, role: IdleStrategyRole, strategy: impl Into<DriverIdleStrategy>) -> Self {
        self.0.push((role, strategy.into()));
        self
    }
}

/// The name that C keeps for a Rust strategy, which tells whether it busy-spins.
const RUST_BUSY_SPIN: &CStr = c"ergo-aeron-spin";
const RUST: &CStr = c"ergo-aeron";

/// C's two text setters for one role
type SetText = unsafe extern "C" fn(*mut aeron_driver_context_t, *const std::ffi::c_char) -> i32;

/// Where a context keeps one role's strategy
struct RoleFields {
    idle: *mut aeron_idle_strategy_func_t,
    state: *mut *mut c_void,
    name: *mut *const std::ffi::c_char,
    set_arguments: SetText,
    set_strategy: SetText,
}

impl IdleStrategyRole {
    /// # Safety
    /// `context` is live.
    unsafe fn fields(self, context: *mut aeron_driver_context_t) -> RoleFields {
        macro_rules! fields {
            ($idle:ident, $state:ident, $name:ident, $set_arguments:ident, $set_strategy:ident) => {
                RoleFields {
                    idle: &raw mut (*context).$idle,
                    state: &raw mut (*context).$state,
                    name: &raw mut (*context).$name,
                    set_arguments: $set_arguments,
                    set_strategy: $set_strategy,
                }
            };
        }
        match self {
            Self::Conductor => fields!(
                conductor_idle_strategy_func,
                conductor_idle_strategy_state,
                conductor_idle_strategy_name,
                aeron_driver_context_set_conductor_idle_strategy_init_args,
                aeron_driver_context_set_conductor_idle_strategy
            ),
            Self::Sender => fields!(
                sender_idle_strategy_func,
                sender_idle_strategy_state,
                sender_idle_strategy_name,
                aeron_driver_context_set_sender_idle_strategy_init_args,
                aeron_driver_context_set_sender_idle_strategy
            ),
            Self::Receiver => fields!(
                receiver_idle_strategy_func,
                receiver_idle_strategy_state,
                receiver_idle_strategy_name,
                aeron_driver_context_set_receiver_idle_strategy_init_args,
                aeron_driver_context_set_receiver_idle_strategy
            ),
            Self::SharedNetwork => fields!(
                shared_network_idle_strategy_func,
                shared_network_idle_strategy_state,
                shared_network_idle_strategy_name,
                aeron_driver_context_set_sharednetwork_idle_strategy_init_args,
                aeron_driver_context_set_sharednetwork_idle_strategy
            ),
            Self::Shared => fields!(
                shared_idle_strategy_func,
                shared_idle_strategy_state,
                shared_idle_strategy_name,
                aeron_driver_context_set_shared_idle_strategy_init_args,
                aeron_driver_context_set_shared_idle_strategy
            ),
            Self::NativeResourceAgent => fields!(
                native_resource_agent_idle_strategy_func,
                native_resource_agent_idle_strategy_state,
                native_resource_agent_idle_strategy_name,
                aeron_driver_context_set_native_resource_agent_idle_strategy_init_args,
                aeron_driver_context_set_native_resource_agent_idle_strategy
            ),
        }
    }
}

impl<S: ResourceStorage<aeron_driver_context_t>> AeronDriverContext<S> {
    /// The strategy that the role's thread waits with, from [`Self::with_idle_strategies`], its
    /// environment variable or Aeron's default. `None` means one that Aeron did not supply: your own
    /// [`IdleStrategy`], or a C function that the environment variable names.
    #[must_use]
    pub fn get_idle_strategy(&self, role: IdleStrategyRole) -> Option<NativeIdleStrategy> {
        // SAFETY: the context is live, and C keeps each function with its own state. This reads the
        // function because C keeps the default's name when an environment variable sets another.
        unsafe {
            let fields = role.fields(self.get_inner());
            NativeIdleStrategy::from_native(*fields.idle, *fields.state)
        }
    }

    /// Whether the role's thread keeps a core busy: [`NativeIdleStrategy::NoOp`],
    /// [`NativeIdleStrategy::BusySpin`], or your own strategy with [`IdleStrategy::BUSY_SPIN`] set.
    /// Check it to refuse a driver that would sleep.
    #[must_use]
    pub fn busy_spins(&self, role: IdleStrategyRole) -> bool {
        match self.get_idle_strategy(role) {
            Some(strategy) => matches!(strategy, NativeIdleStrategy::NoOp | NativeIdleStrategy::BusySpin),
            // SAFETY: the context is live and always holds a name for each role.
            None => unsafe { CStr::from_ptr(*role.fields(self.get_inner()).name) == RUST_BUSY_SPIN },
        }
    }
}

impl AeronDriverContext {
    /// Create a context that uses `strategies`. They cannot change later, because the driver's
    /// threads use them.
    ///
    /// ```
    /// #![forbid(unsafe_code)]
    /// use ergo_aeron::{AeronDriverContext, DriverIdleStrategies, IdleStrategyRole, NativeIdleStrategy};
    ///
    /// let context = AeronDriverContext::with_idle_strategies(
    ///     DriverIdleStrategies::default()
    ///         .with(IdleStrategyRole::Sender, NativeIdleStrategy::NoOp)
    ///         .with(IdleStrategyRole::Receiver, NativeIdleStrategy::NoOp),
    /// )?;
    /// assert!(context.busy_spins(IdleStrategyRole::Sender));
    /// # Ok::<(), ergo_aeron::AeronCError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// C could not create the context, or a [`NativeIdleStrategy::Backoff`] setting has more than
    /// 16 digits. C holds a sleep in nanoseconds.
    pub fn with_idle_strategies(strategies: DriverIdleStrategies) -> Result<Self, AeronCError> {
        let context = Self::new()?;
        for (role, DriverIdleStrategy(install)) in strategies.0 {
            install(&context, role)?;
        }
        Ok(context)
    }

    /// Create a context for a driver that other drivers know as `name`, with
    /// [`Self::with_idle_strategies`] for the rest. Pass [`DriverIdleStrategies::default`] to keep
    /// Aeron's strategies.
    ///
    /// Channels can then use the name as their endpoint. That also needs
    /// [`Self::set_native_name_resolver`] with [`NativeNameResolver::Driver`], and
    /// [`Self::set_resolver_interface`]. The name cannot change later, because the driver's threads
    /// read it.
    ///
    /// # Errors
    ///
    /// As for [`Self::with_idle_strategies`].
    // C's setter frees a value that a driver copied the pointer of when it was created. Every other
    // context setter with a wrapper frees only what C has finished with
    #[doc(alias = "aeron_driver_context_set_resolver_name")]
    pub fn new_with_resolver_name(name: &CStr, strategies: DriverIdleStrategies) -> Result<Self, AeronCError> {
        let context = Self::with_idle_strategies(strategies)?;
        // SAFETY: no driver uses the new context. C copies the name.
        check(unsafe { aeron_driver_context_set_resolver_name(context.get_inner(), name.as_ptr()) })?;
        Ok(context)
    }

    /// # Safety
    /// No driver uses this context. C frees the role's old strategy.
    pub(super) unsafe fn set_native_idle_strategy(
        &self,
        role: IdleStrategyRole,
        strategy: NativeIdleStrategy,
    ) -> Result<(), AeronCError> {
        let context = self.get_inner();
        // SAFETY: the context is live, and the caller keeps drivers away from it.
        unsafe {
            let fields = role.fields(context);
            strategy.set_on(context, fields.set_arguments, fields.set_strategy)
        }
    }

    /// Install a Rust value without a dynamic symbol or an exported C function.
    ///
    /// A value without a destructor goes straight into the state that C owns, when its alignment
    /// permits. The context owns any other value until it closes, even after a replacement.
    ///
    /// # Safety
    /// No driver uses this context. This frees the role's old strategy.
    pub(super) unsafe fn set_idle_strategy<T: IdleStrategy>(
        &self,
        role: IdleStrategyRole,
        strategy: T,
    ) -> Result<(), AeronCError> {
        let mut state = std::ptr::null_mut();
        let mut name = std::ptr::null_mut();
        let strategy_name = if T::BUSY_SPIN { RUST_BUSY_SPIN } else { RUST };
        let size = if inline_state::<T>() {
            std::mem::size_of::<T>().max(1)
        } else {
            std::mem::size_of::<*mut T>()
        };
        let owner;
        unsafe {
            check(aeron_alloc(&mut state, size))?;
            if let Err(error) = check(aeron_alloc(&mut name, strategy_name.to_bytes_with_nul().len())) {
                aeron_free(state);
                return Err(error);
            }
            owner = if inline_state::<T>() {
                // aeron_alloc uses malloc, which supports pointer alignment. This branch
                // needs no stronger alignment and no Rust destructor at free.
                state.cast::<T>().write(strategy);
                None
            } else {
                let owner = NativeOwned::new(IdleOwner(UnsafeCell::new(strategy)));
                state.cast::<*mut T>().write((*owner.as_ptr()).0.get());
                Some(owner)
            };
            std::ptr::copy_nonoverlapping(
                strategy_name.as_ptr(),
                name.cast(),
                strategy_name.to_bytes_with_nul().len(),
            );
            let fields = role.fields(self.get_inner());
            aeron_free(*fields.state);
            aeron_free((*fields.name).cast_mut().cast());
            (fields.set_arguments)(self.get_inner(), std::ptr::null());
            *fields.idle = Some(idle::<T>);
            *fields.state = state;
            *fields.name = name.cast();
        }
        if let Some(owner) = owner {
            self.inner.add_dependency(owner);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sum(i64);
    impl IdleStrategy for Sum {
        const BUSY_SPIN: bool = true;

        fn idle(&mut self, work: i32) {
            self.0 += i64::from(work);
        }
    }

    /// `print_configuration` shows a role's arguments, and a Rust strategy uses none
    #[test]
    fn a_rust_strategy_clears_the_arguments_of_the_native_one() {
        let context = AeronDriverContext::new().unwrap();
        // SAFETY: no driver uses this context, and C keeps null or NUL-terminated arguments.
        unsafe {
            for role in [IdleStrategyRole::Sender, IdleStrategyRole::NativeResourceAgent] {
                context
                    .set_native_idle_strategy(role, NativeIdleStrategy::DEFAULT_BACKOFF)
                    .unwrap();
                context.set_idle_strategy(role, Sum(0)).unwrap();
            }
            let raw = context.get_inner();
            for arguments in [
                aeron_driver_context_get_sender_idle_strategy_init_args(raw),
                aeron_driver_context_get_native_resource_agent_idle_strategy_init_args(raw),
            ] {
                assert!(arguments.is_null(), "{:?}", CStr::from_ptr(arguments));
            }
        }
    }

    #[test]
    fn busy_spin_marker_tracks_the_installed_strategy_for_every_role() {
        let context = AeronDriverContext::new().unwrap();
        for role in [
            IdleStrategyRole::Conductor,
            IdleStrategyRole::Sender,
            IdleStrategyRole::Receiver,
            IdleStrategyRole::SharedNetwork,
            IdleStrategyRole::Shared,
            IdleStrategyRole::NativeResourceAgent,
        ] {
            for spin in [true, false, true] {
                // SAFETY: no driver uses this context.
                if spin {
                    crate::test_alloc::assert_no_heap_allocation(|| {
                        unsafe { context.set_idle_strategy(role, Sum(0)) }.unwrap();
                    });
                } else {
                    unsafe { context.set_idle_strategy(role, |_| {}) }.unwrap();
                }
                // SAFETY: this context has no running driver. The name stays
                // allocated until the next setter or context close.
                let name = unsafe {
                    let raw = &*context.get_inner();
                    CStr::from_ptr(match role {
                        IdleStrategyRole::Conductor => raw.conductor_idle_strategy_name,
                        IdleStrategyRole::Sender => raw.sender_idle_strategy_name,
                        IdleStrategyRole::Receiver => raw.receiver_idle_strategy_name,
                        IdleStrategyRole::SharedNetwork => raw.shared_network_idle_strategy_name,
                        IdleStrategyRole::Shared => raw.shared_idle_strategy_name,
                        IdleStrategyRole::NativeResourceAgent => raw.native_resource_agent_idle_strategy_name,
                    })
                };
                assert_eq!(name, if spin { c"ergo-aeron-spin" } else { c"ergo-aeron" });
            }
        }
    }

    #[test]
    fn destructor_free_state_runs_inline_for_every_role_without_rust_allocation() {
        assert!(inline_state::<Sum>());
        let context = AeronDriverContext::new().unwrap();
        for role in [
            IdleStrategyRole::Conductor,
            IdleStrategyRole::Sender,
            IdleStrategyRole::Receiver,
            IdleStrategyRole::SharedNetwork,
            IdleStrategyRole::Shared,
            IdleStrategyRole::NativeResourceAgent,
        ] {
            crate::test_alloc::assert_no_heap_allocation(|| {
                // SAFETY: no driver uses this context.
                unsafe { context.set_idle_strategy(role, Sum(7)) }.unwrap();
            });
        }
        unsafe {
            let raw = &*context.get_inner();
            for (callback, state) in [
                (raw.conductor_idle_strategy_func, raw.conductor_idle_strategy_state),
                (raw.sender_idle_strategy_func, raw.sender_idle_strategy_state),
                (raw.receiver_idle_strategy_func, raw.receiver_idle_strategy_state),
                (
                    raw.shared_network_idle_strategy_func,
                    raw.shared_network_idle_strategy_state,
                ),
                (raw.shared_idle_strategy_func, raw.shared_idle_strategy_state),
                (
                    raw.native_resource_agent_idle_strategy_func,
                    raw.native_resource_agent_idle_strategy_state,
                ),
            ] {
                callback.unwrap()(state, -3);
                callback.unwrap()(state, 0);
                callback.unwrap()(state, i32::MAX);
                assert_eq!((*state.cast::<Sum>()).0, 4 + i64::from(i32::MAX));
            }
        }
    }

    #[test]
    fn over_aligned_state_keeps_its_alignment_through_replacement() {
        #[repr(align(128))]
        struct Aligned(u64);
        impl IdleStrategy for Aligned {
            fn idle(&mut self, work: i32) {
                assert_eq!((self as *const Self as usize) % 128, 0);
                self.0 += work as u64;
                assert_eq!(self.0, 12);
            }
        }
        assert!(!inline_state::<Aligned>());
        let context = AeronDriverContext::new().unwrap();
        // SAFETY: no driver uses this context, and the strategy runs only between setter calls.
        unsafe {
            context
                .set_idle_strategy(IdleStrategyRole::Conductor, Aligned(7))
                .unwrap();
            let raw = &*context.get_inner();
            raw.conductor_idle_strategy_func.unwrap()(raw.conductor_idle_strategy_state, 5);
            context.set_idle_strategy(IdleStrategyRole::Conductor, Sum(0)).unwrap();
            context
                .set_native_idle_strategy(IdleStrategyRole::Conductor, NativeIdleStrategy::Yielding)
                .unwrap();
        }
    }

    #[test]
    fn zero_sized_state_uses_a_native_allocation_that_name_setters_can_free() {
        let context = AeronDriverContext::new().unwrap();
        // SAFETY: no driver uses this context, and the strategy runs only between setter calls.
        unsafe {
            context
                .set_idle_strategy(IdleStrategyRole::Conductor, |work| assert_eq!(work, -7))
                .unwrap();
            let raw = &*context.get_inner();
            assert!(!raw.conductor_idle_strategy_state.is_null());
            raw.conductor_idle_strategy_func.unwrap()(raw.conductor_idle_strategy_state, -7);
            context
                .set_native_idle_strategy(IdleStrategyRole::Conductor, NativeIdleStrategy::Yielding)
                .unwrap();
        }
    }
}
