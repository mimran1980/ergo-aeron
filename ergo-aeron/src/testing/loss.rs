//! Aeron's receive-side test generators. One supplier creates a generator per endpoint.

use crate::bindings::{AERON_URI_MAX_LENGTH, aeron_loss_generator_t, aeron_receive_channel_endpoint_stct};
use crate::{AeronCError, AeronDriverContext};
use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_int};
use std::ops::Range;
use std::sync::Arc;

// Both Aeron configs begin with four i32 target fields in setter argument order.
#[repr(C)]
struct Config {
    target: [i32; 4],
    skip: [c_char; AERON_URI_MAX_LENGTH],
    enabled: bool,
    dropped: c_int,
}

struct SharedConfig {
    native: UnsafeCell<Config>,
}

// SAFETY: target and skip never change after construction. Aeron uses release
// stores and acquire loads for enabled and dropped. Only the receiver counts drops.
unsafe impl Sync for SharedConfig {}

/// Drop DATA frames in a byte range of one term. Requires the `test-loss` feature.
pub struct DataInRangeLoss(Arc<SharedConfig>);

impl DataInRangeLoss {
    /// Select offsets from `offsets.start` up to but excluding `offsets.end`.
    /// Exempt endpoints whose URI contains `skip`. Pass an empty string to exempt none.
    /// Cost: allocates one shared configuration. Loss starts disabled.
    pub fn new(stream_id: i32, active_term_id: i32, offsets: Range<i32>, skip: &CStr) -> Self {
        Self::configure([stream_id, active_term_id, offsets.start, offsets.end], skip)
    }
}

/// Drop SETUP frames at one join position. Requires the `test-loss` feature.
pub struct SetupAtPositionLoss(Arc<SharedConfig>);

impl SetupAtPositionLoss {
    /// Select the exact stream, initial term, active term and byte offset.
    /// Exempt endpoints whose URI contains `skip`. Pass an empty string to exempt none.
    /// Cost: allocates one shared configuration. Loss starts disabled.
    pub fn new(stream_id: i32, initial_term_id: i32, active_term_id: i32, term_offset: i32, skip: &CStr) -> Self {
        Self::configure([stream_id, initial_term_id, active_term_id, term_offset], skip)
    }
}

macro_rules! loss_generator {
    ($name:ident, $prefix:literal, $count:ident) => {
        impl $name {
            fn configure(target: [i32; 4], skip: &CStr) -> Self {
                unsafe extern "C" {
                    #[link_name = concat!($prefix, "_config_init")]
                    fn init(config: *mut Config);
                    #[link_name = concat!($prefix, "_config_set_target")]
                    fn set_target(config: *mut Config, stream: i32, a: i32, b: i32, c: i32);
                    #[link_name = concat!($prefix, "_config_set_endpoint_skip_substring")]
                    fn set_skip(config: *mut Config, skip: *const c_char);
                }
                let mut config = std::mem::MaybeUninit::<Config>::uninit();
                let [stream, a, b, c] = target;
                // SAFETY: init zeroes the entire config. C copies the substring before returning.
                unsafe {
                    init(config.as_mut_ptr());
                    set_target(config.as_mut_ptr(), stream, a, b, c);
                    set_skip(config.as_mut_ptr(), skip.as_ptr());
                    Self(Arc::new(SharedConfig {
                        native: UnsafeCell::new(config.assume_init()),
                    }))
                }
            }

            /// Install one receive loss supplier before starting the driver.
            /// Cost: Aeron allocates a generator for each receive endpoint.
            pub fn install(&self, context: &AeronDriverContext) -> Result<(), AeronCError> {
                unsafe extern "C" {
                    #[link_name = concat!($prefix, "_generator_create")]
                    fn create(
                        out: *mut *mut aeron_loss_generator_t,
                        config: *mut Config,
                        endpoint: *mut aeron_receive_channel_endpoint_stct,
                    ) -> c_int;
                }
                let config = Arc::clone(&self.0);
                context.set_receive_channel_loss_supplier(Some(
                    move |endpoint: *mut aeron_receive_channel_endpoint_stct| {
                        let mut generator = std::ptr::null_mut();
                        // SAFETY: the driver passes a fresh endpoint and closes its generator on teardown.
                        // The context retains this callback and its config for the driver's lifetime.
                        unsafe {
                            if create(&mut generator, config.native.get(), endpoint) == 0 {
                                (*endpoint).data_loss_generator = generator;
                            } else {
                                log::error!("could not create {}", stringify!($name));
                            }
                        }
                    },
                ))?;
                Ok(())
            }

            /// Start dropping matching frames.
            pub fn enable(&self) {
                unsafe extern "C" {
                    #[link_name = concat!($prefix, "_config_enable")]
                    fn enable(config: *mut Config);
                }
                // SAFETY: C uses a release store on the live config.
                unsafe { enable(self.0.native.get()) }
            }

            /// Let all frames through again. The count stays available.
            pub fn disable(&self) {
                unsafe extern "C" {
                    #[link_name = concat!($prefix, "_config_disable")]
                    fn disable(config: *mut Config);
                }
                // SAFETY: C uses a release store on the live config.
                unsafe { disable(self.0.native.get()) }
            }

            /// Read the total number dropped across all receive endpoints.
            pub fn $count(&self) -> i32 {
                unsafe extern "C" {
                    #[link_name = concat!($prefix, "_config_", stringify!($count))]
                    fn count(config: *mut Config) -> c_int;
                }
                // SAFETY: C uses an acquire load on the live config.
                unsafe { count(self.0.native.get()) }
            }
        }
    };
}

loss_generator!(DataInRangeLoss, "aeron_data_in_range_loss", frames_dropped);
loss_generator!(SetupAtPositionLoss, "aeron_setup_at_position_loss", setups_dropped);
