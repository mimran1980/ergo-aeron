//! Compile-time ownership and FFI safety contracts.
//! Run with `cargo test --doc ownership_contracts --features archive,media-driver`.

/// A callback's recording descriptor borrows storage that Aeron releases on return.
///
/// ```compile_fail,E0521
/// # use ergo_aeron::{AeronArchive, AeronArchiveError};
/// fn check(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
///     let mut kept = None;
///     archive.list_recordings_fn(0, 10, |d| kept = Some(d))?;
///     if let Some(descriptor) = kept {
///         println!("{}", descriptor.original_channel());
///     }
///     Ok(())
/// }
/// ```
fn descriptor_reference_cannot_escape_callback() {}

/// A callback's recording descriptor borrows storage that Aeron releases on return.
///
/// ```compile_fail,E0521
/// # use ergo_aeron::{AeronArchive, AeronArchiveError};
/// fn check(archive: &AeronArchive) -> Result<(), AeronArchiveError> {
///     let mut kept = None;
///     archive.list_recordings_fn(0, 10, |d| kept = Some(d.clone()))?;
///     if let Some(descriptor) = kept {
///         println!("{}", descriptor.original_channel());
///     }
///     Ok(())
/// }
/// ```
fn cloned_descriptor_reference_cannot_escape_callback() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronArchiveRecordingDescriptorPoller) { require_clone(value); }
/// ```
fn descriptor_poller_has_no_clone() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronArchiveRecordingSubscriptionDescriptorPoller) { require_clone(value); }
/// ```
fn subscription_descriptor_poller_has_no_clone() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive) { archive.recording_descriptor_poller().poll(); }
/// ```
fn borrowed_descriptor_poller_cannot_be_polled() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive) { archive.recording_subscription_descriptor_poller().poll(); }
/// ```
fn borrowed_subscription_descriptor_poller_cannot_be_polled() {}

/// The archive's own pollers are borrowed, so they cannot keep a consumer alive
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive, consumer: &Handler<AeronArchiveRecordingDescriptorConsumerFuncLogger>) {
///     archive.recording_descriptor_poller().reset(1, 1, consumer);
/// }
/// ```
fn borrowed_descriptor_poller_cannot_be_reset() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive) { archive.get_archive_context().set_error_handler::<NoHandler>(None); }
/// ```
fn borrowed_context_has_no_callback_setters() {}

/// ```compile_fail,E0596
/// # use ergo_aeron::*;
/// fn check(value: &AeronArchiveRecordingDescriptorPoller) { value.poll(); }
/// ```
fn descriptor_poll_requires_exclusive_access() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive) { archive.get_and_own_archive_context(); }
/// ```
fn archive_context_transfer_is_not_a_borrowed_getter() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(archive: &AeronArchive) { archive.get_and_own_control_response_subscription(); }
/// ```
fn archive_subscription_transfer_is_not_a_borrowed_getter() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(value: &AeronArchivePersistentSubscription) { unsafe { value.get_and_own_persistent_subscription_context(); } }
/// ```
fn persistent_subscription_context_stays_owned_by_rust() {}

/// A replay merge takes the archive, so the archive cannot be used while the merge runs
///
/// ```compile_fail,E0382
/// # use ergo_aeron::*;
/// fn check(subscription: &mut AeronSubscription, archive: AeronArchive) -> Result<(), AeronCError> {
///     let _merge = AeronArchiveReplayMerge::new(subscription, archive, c"", c"", c"", 0, 0, std::time::Duration::ZERO)?;
///     archive.get_stop_position(0)?;
///     Ok(())
/// }
/// ```
fn replay_merge_takes_the_archive() {}

/// A replay merge polled on its own thread, with the subscription used only after the merge
/// has dropped.
///
/// ```no_run
/// # use ergo_aeron::*;
/// fn check(subscription: &mut AeronSubscription, archive: AeronArchive) -> Result<(), AeronCError> {
///     {
///         let merge = AeronArchiveReplayMerge::new(subscription, archive, c"", c"", c"", 0, 0, std::time::Duration::ZERO)?;
///         merge.poll_fragments(|_, _| {}, 10)?;
///         let _ = merge.image().map(|image| image.position());
///     }
///     subscription.poll_fragments(|_, _| {}, 10)?;
///     Ok(())
/// }
/// ```
fn replay_merge_releases_the_subscription_on_drop() {}

/// Even after its last poll, the merge holds the subscription until its implicit drop.
///
/// ```compile_fail,E0502
/// # use ergo_aeron::*;
/// fn check(subscription: &mut AeronSubscription, archive: AeronArchive) -> Result<(), AeronCError> {
///     let merge = AeronArchiveReplayMerge::new(subscription, archive, c"", c"", c"", 0, 0, std::time::Duration::ZERO)?;
///     merge.poll_fragments(|_, _| {}, 10)?;
///     subscription.poll_fragments(|_, _| {}, 10)?;
///     Ok(())
/// }
/// ```
fn replay_merge_borrows_until_scope_exit() {}

/// A clone keeps the subscription borrowed after the original merge drops.
///
/// ```compile_fail,E0502
/// # use ergo_aeron::*;
/// fn check(subscription: &mut AeronSubscription, archive: AeronArchive) -> Result<(), AeronCError> {
///     let merge = AeronArchiveReplayMerge::new(subscription, archive, c"", c"", c"", 0, 0, std::time::Duration::ZERO)?;
///     let other = merge.clone();
///     drop(merge);
///     subscription.poll_fragments(|_, _| {}, 10)?;
///     drop(other);
///     Ok(())
/// }
/// ```
fn replay_merge_clones_keep_the_exclusive_borrow() {}

/// A subscription cannot move to another thread during the merge.
///
/// ```compile_fail,E0505
/// # use ergo_aeron::*;
/// fn check(mut subscription: AeronSubscription, archive: AeronArchive) -> Result<(), AeronCError> {
///     let merge = AeronArchiveReplayMerge::new(&mut subscription, archive, c"", c"", c"", 0, 0, std::time::Duration::ZERO)?;
///     std::thread::spawn(move || drop(subscription));
///     drop(merge);
///     Ok(())
/// }
/// ```
fn replay_merge_prevents_moving_the_subscription() {}
