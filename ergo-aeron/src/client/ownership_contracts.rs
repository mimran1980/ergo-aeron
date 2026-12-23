/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(params: bindings::aeron_uri_stct__bindgen_ty_1) {
///     AeronUri::new([0; 4096], bindings::aeron_uri_type_enum::AERON_URI_UDP, params);
/// }
/// ```
#[cfg(feature = "internals")]
fn union_constructor_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(uri: &AeronUri) { uri.clone_struct(); }
/// ```
#[cfg(feature = "internals")]
fn union_struct_copy_requires_unsafe() {}

/// Parsing stores pointers into the URI itself, so movable inline storage cannot be parsed.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// let uri = AeronUri::new_zeroed_on_stack();
/// let channel = c"aeron:udp?endpoint=224.0.1.1:40123|ttl=7";
/// let _ = uri.parse(channel.to_bytes().len(), channel);
/// ```
#[cfg(feature = "internals")]
fn inline_uri_cannot_be_parsed() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(value: &AeronUriParam) { value.clone_struct(); }
/// ```
#[cfg(feature = "internals")]
fn pointer_struct_copy_requires_unsafe() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(value: &AeronFrameHeader) { value.clone_struct(); }
/// ```
#[cfg(feature = "internals")]
fn plain_struct_copy_remains_safe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(ptr: *mut std::ffi::c_char) { AeronUri::parse_params_fn(ptr, |_, _| 0); }
/// ```
#[cfg(feature = "internals")]
fn raw_pointer_method_requires_unsafe() {}

/// A reader that needs a callback takes it without `Option`
///
/// ```compile_fail,E0308
/// # use ergo_aeron::*;
/// fn check(reader: &AeronCountersReader) {
///     reader.foreach_counter::<fn(i64, i32, i32, &[u8], &str), LocalCallback>(None);
/// }
/// ```
fn required_reader_callback_cannot_be_none() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(reader: &AeronCountersReader, visitor: &Handler<fn(i64, i32, i32, &[u8], &str)>) {
///     reader.foreach_counter(visitor);
/// }
/// ```
fn required_reader_callback_takes_a_handler() {}

/// ```compile_fail,E0624
/// # use ergo_aeron::*;
/// fn check() { ManagedCResource::<bindings::aeron_mapped_file_t>::new(|_| 0, None, true); }
/// ```
fn resource_constructor_is_internal() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn client_id<S: ResourceStorage<bindings::aeron_t>>(client: &Aeron<S>) -> i64 {
///     client.client_id()
/// }
/// fn duplicate<S: ResourceStorage<bindings::aeron_t> + Clone>(client: &Aeron<S>) -> Aeron<S> {
///     client.clone()
/// }
/// fn check(client: &Aeron) {
///     let id = client_id(client);
///     let borrowed = client.as_ref();
///     assert_eq!(id, client_id(&borrowed));
///     let _copy = duplicate(client);
/// }
/// ```
fn generic_methods_accept_owning_and_borrowed_storage() {}

/// ```no_run
/// # use ergo_aeron::*;
/// const _: () = {
///     let word = std::mem::size_of::<usize>();
///     assert!(std::mem::size_of::<Aeron>() == 2 * word);
///     assert!(std::mem::size_of::<AeronPublication>() == 2 * word);
///     assert!(std::mem::size_of::<Ref<'_, Aeron>>() == word);
///     assert!(std::mem::size_of::<Ref<'_, AeronPublication>>() == word);
/// };
/// ```
fn typed_handle_layouts() {}

/// ```compile_fail,E0505
/// # use ergo_aeron::*;
/// fn check(owner: AeronCountersReader) {
///     let buffers = owner.get_buffers().unwrap(); drop(owner); std::hint::black_box(buffers.values());
/// }
/// ```
fn counter_buffers_cannot_outlive_reader() {}

/// ```no_run
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn shared<T: Send + Sync>() {}
/// fn check(owner: &AeronPublication) {
///     require_clone(owner);
///     shared::<Aeron>(); shared::<AeronPublication>();
///     shared::<AeronRef>(); shared::<AeronPublicationRef>();
///     let view = owner.as_ref();
///     std::hint::black_box(view.get_inner());
/// }
/// ```
fn heap_clone_and_borrowed_shared_traits() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(header: &AeronHeader) -> AeronHeaderValues<Inline<bindings::aeron_header_values_t>> { header.get_values().unwrap() }
/// ```
fn pointer_free_header_snapshot_can_escape_callback() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronPublicationRef) { require_clone(value); }
/// ```
fn borrowed_handle_has_no_clone() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &Ref<'_, Aeron>) { require_clone(value); }
/// ```
fn borrowed_ref_has_no_clone() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronPosition<Inline<bindings::aeron_position_t>>) { require_clone(value); }
/// ```
fn inline_has_no_clone() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronPublicationConstants<ScopedInline<'_, bindings::aeron_publication_constants_t>>) { require_clone(value); }
/// ```
fn scoped_output_has_no_clone() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_clone<T: Clone>(_: &T) {}
/// fn check(value: &AeronClaim<'_>) { require_clone(value); }
/// ```
fn claim_guard_has_no_clone() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(pointer: *mut std::ffi::c_void) { Aeron::free(pointer); }
/// ```
#[cfg(feature = "internals")]
fn native_free_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(value: &AeronMappedFile) { value.aeron_unmap(); }
/// ```
#[cfg(feature = "internals")]
fn native_unmap_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(value: &AeronLossReporter, bytes: &mut [u8]) { value.init(bytes); }
/// ```
fn native_buffer_initializer_requires_unsafe() {}

/// ```compile_fail,E0624
/// # use ergo_aeron::*;
/// fn check(value: &AeronAsyncAddPublication) { AeronPublication::new(value); }
/// ```
fn async_constructor_cannot_bypass_poll() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(value: &AeronAsyncAddPublication) { value.as_ref(); }
/// ```
fn async_handle_has_no_cached_borrow() {}

/// ```compile_fail,E0505
/// # use ergo_aeron::*;
/// fn check(owner: Aeron) {
///     let view = owner.as_ref(); drop(owner); std::hint::black_box(view.get_inner());
/// }
/// ```
fn borrow_cannot_outlive_owner() {}

/// ```compile_fail,E0515
/// # use ergo_aeron::*;
/// fn check(owner: Aeron) -> Ref<'static, AeronContext> { owner.context() }
/// ```
fn child_cannot_escape_owner() {}

/// ```compile_fail,E0515
/// # use ergo_aeron::*;
/// fn check(owner: Aeron) -> Ref<'static, AeronContext> { owner.as_ref().context() }
/// ```
fn nested_child_cannot_escape_owner() {}

/// ```compile_fail,E0505
/// # use ergo_aeron::*;
/// fn check(owner: AeronPublication) {
///     let constants = owner.get_constants().unwrap(); drop(owner); std::hint::black_box(constants.channel());
/// }
/// ```
fn native_constants_cannot_outlive_publication() {}

/// ```compile_fail,E0505
/// # use ergo_aeron::*;
/// fn check(owner: OwnedWithReference<std::sync::Arc<()>, Aeron>) {
///     let view = owner.as_ref(); drop(owner); std::hint::black_box(view.get_inner());
/// }
/// ```
fn view_cannot_outlive_retained_owner() {}

/// The handle keeps the native struct allocated while it is borrowed, so the borrow is safe
///
/// ```no_run
/// # use ergo_aeron::*;
/// fn check(value: &AeronPublication) { let _ = value.get_inner_ref(); }
/// ```
fn native_struct_borrow_is_safe() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(owner: &AeronRef) {
///     owner.add_publication(c"aeron:ipc", 1, std::time::Duration::from_secs(1));
/// }
/// ```
fn borrowed_client_cannot_create_owned_children() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(value: AeronRef) { value.close(); }
/// ```
fn borrowed_handle_has_no_owning_close() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_send<T: Send>() {}
/// fn check() { require_send::<AeronSubscriptionRef>(); }
/// ```
fn borrowed_subscription_stays_local() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_sync<T: Sync>() {}
/// fn check() { require_sync::<Inline<bindings::aeron_frame_header_t>>(); }
/// ```
fn inline_cannot_be_shared() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_send<T: Send>() {}
/// fn check() { require_send::<AeronContext<Inline<bindings::aeron_context_t>>>(); }
/// ```
fn inline_native_context_stays_local() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// # fn require_send<T: Send>() {}
/// fn check() { require_send::<OwnedWithReference<std::rc::Rc<()>, Aeron>>(); }
/// ```
fn retained_local_owner_stays_local() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(value: std::pin::Pin<&mut PinnedInline<bindings::aeron_frame_header_t>>) { value.get_mut(); }
/// ```
fn pinned_inline_cannot_move() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check() { AeronHeader::new_zeroed_on_heap(); }
/// ```
fn native_zeroed_handle_requires_unsafe() {}

/// ```compile_fail,E0308
/// # use ergo_aeron::*;
/// fn check(value: &AeronMappedFile) { let _: &bindings::aeron_mapped_file_t = value; }
/// ```
fn native_reference_is_not_an_implicit_deref() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(ptr: *mut bindings::aeron_publication_t) -> AeronPublicationRef { AeronPublication::from_ptr(ptr) }
/// ```
fn raw_pointer_constructor_requires_unsafe() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(value: bindings::aeron_buffer_claim_t) { AeronBufferClaim::from_resource(Inline::new(value)); }
/// ```
fn internal_factory_cannot_bypass_unsafe_constructor() {}

/// Polling a callback requires exclusive access to its state.
///
/// ```compile_fail,E0502
/// # use ergo_aeron::*;
/// fn receive(subscription: &AeronSubscription) {
///     let mut received = 0;
///     let state = &received;
///     let mut callback = |_: &[u8], _: &AeronHeader| received += 1;
///     subscription.poll(&mut callback, 32).unwrap();
///     println!("{state}");
/// }
/// ```
fn direct_poll_exclusively_borrows_callback_state() {}

/// A shared Handler must use the explicit checked API.
///
/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn receive(subscription: &mut AeronSubscription) {
///     let mut handler = Handler::new(|_: &[u8], _: &AeronHeader| {});
///     subscription.poll(&mut handler, 32).unwrap();
/// }
/// ```
fn direct_poll_does_not_hide_shared_callback_storage() {}

/// A shared callback cannot add borrow checks inside an owned assembler.
///
/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// let handler = Handler::new(|_: &[u8], _: &AeronHeader| {});
/// let assembler = FragmentAssembler::new(handler).unwrap();
/// ```
fn owned_assembler_does_not_hide_shared_callback_storage() {}

/// A buffer claim's pointers lead into a publication's term buffer, which the claim does not
/// keep alive, and a default claim holds null pointers. Following them is `unsafe`.
///
/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(claim: &AeronBufferClaim) { claim.commit(); }
/// ```
fn buffer_claim_commit_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(claim: &AeronBufferClaim) { claim.abort(); }
/// ```
fn buffer_claim_abort_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(claim: &mut AeronBufferClaim) { claim.data(); }
/// ```
fn buffer_claim_data_requires_unsafe() {}

/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(claim: &mut AeronBufferClaim) { claim.frame_header_mut(); }
/// ```
fn buffer_claim_frame_header_requires_unsafe() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(publication: &AeronPublication) -> Result<(), Box<dyn std::error::Error>> {
///     let mut claim = AeronBufferClaim::default();
///     AeronOfferError::from_position(publication.try_claim_raw(8, &claim))?;
///     // SAFETY: the claim succeeded and the publication is still open
///     unsafe {
///         claim.data().fill(1);
///         claim.frame_header_mut();
///         claim.commit()?;
///     }
///     AeronOfferError::from_position(publication.try_claim_raw(8, &claim))?;
///     // SAFETY: as above, for the new claim
///     unsafe { claim.abort()? };
///     Ok(())
/// }
/// ```
fn buffer_claim_methods_compile_inside_unsafe() {}

/// A CnC handle lent to a read cannot be swapped with another read's handle, which would
/// outlive its own read.
///
/// ```compile_fail,E0308
/// # use ergo_aeron::*;
/// fn check(dir: &std::ffi::CStr) {
///     AeronCnc::read(dir, |outer| {
///         AeronCnc::read(dir, |inner| std::mem::swap(outer, inner)).unwrap();
///     })
///     .unwrap();
/// }
/// ```
fn cnc_read_handle_cannot_be_swapped() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(dir: &std::ffi::CStr) -> Result<(), AeronCError> {
///     AeronCnc::read(dir, |cnc: &AeronCncRef| {
///         cnc.driver_heartbeat_ms().unwrap();
///     })
/// }
/// ```
fn cnc_read_lends_a_shared_handle() {}

/// Enabling the invoker requires the caller to keep even the last drop on the conductor thread.
///
/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(context: &AeronContext) -> Result<i32, AeronCError> {
///     context.set_use_conductor_agent_invoker(true)
/// }
/// ```
fn agent_invoker_opt_in_requires_unsafe() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check() -> Result<(), AeronCError> {
///     let context = AeronContext::new()?;
///     // SAFETY: this thread makes every client call and drops all resources.
///     unsafe { context.set_use_conductor_agent_invoker(true)? };
///     let client = Aeron::new(&context)?;
///     client.start()?;
///     let work = client.main_do_work()?;
///     client.main_idle_strategy(work);
///     Ok(())
/// }
/// ```
fn agent_invoker_drives_the_conductor() {}

/// Taking an owned claim needs no `unsafe`, and its `commit` takes the claim by value, so a
/// claim finishes once. The driver's unblock timeout is a documented limit, not enforced.
///
/// ```no_run
/// # use ergo_aeron::*;
/// fn check(publication: &AeronPublication) -> Result<(), Box<dyn std::error::Error>> {
///     let mut claim = publication.try_claim(5)?;
///     claim.data().copy_from_slice(b"hello");
///     claim.commit();
///     Ok(())
/// }
/// ```
///
/// ```compile_fail,E0382
/// # use ergo_aeron::*;
/// fn check(publication: &AeronPublication) -> Result<(), Box<dyn std::error::Error>> {
///     let claim = publication.try_claim(5)?;
///     claim.commit();
///     claim.abort();
///     Ok(())
/// }
/// ```
fn claiming_is_safe_and_finishes_once() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscription) -> Result<(), AeronCError> {
///     let image = subscription.image_at_index(0).or_else(|| subscription.image_by_session_id(1));
///     if let Some(image) = image {
///         image.poll_fragments(|_, _| {}, 1)?;
///         let _ = (image.position(), image.session_id());
///     }
///     Ok(())
/// }
/// ```
fn retained_image_is_safe_on_the_owner_thread() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscription) {
///     let image = subscription.image_at_index(0);
///     std::thread::scope(|scope| {
///         scope.spawn(move || drop(image));
///     });
/// }
/// ```
fn retained_image_stays_on_its_thread() {}

/// The closure forms lend the image and the channel text for the call only.
///
/// ```compile_fail,E0521
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscription) {
///     let mut kept = None;
///     subscription.with_image_by_session_id(1, |image| kept = Some(image));
///     let _ = kept.map(|image| image.position());
/// }
/// ```
///
/// ```compile_fail,E0521
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscription) -> usize {
///     let mut kept = "";
///     subscription.with_channel(|text| kept = text).unwrap();
///     kept.len()
/// }
/// ```
fn closure_forms_do_not_let_the_image_or_channel_escape() {}

/// Image callbacks run on the client conductor thread while the application polls the
/// subscription, so the subscription and image they lend cannot consume: polling, reading the
/// consumer position or walking the image list needs a handle on the owner's thread.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) { let _ = subscription.poll_fragments(|_, _| {}, 1); }
/// ```
fn lent_subscription_cannot_poll() {}

/// `is_connected` and `image_count` move the subscription's image list on, which lets the
/// conductor free a list the polling thread may still read.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) { subscription.is_connected(); }
/// ```
fn lent_subscription_cannot_move_the_image_list() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) { subscription.for_each_image(|_| {}); }
/// ```
fn lent_subscription_cannot_walk_images() {}

/// `status` reads `is_connected`, so it needs the owner's thread too.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) { subscription.status(); }
/// ```
fn lent_subscription_has_no_status() {}

/// Assemblers poll through the source, so they need a handle on the owner's thread.
///
/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) -> Result<(), AeronCError> {
///     AeronFragmentClosureAssembler::new()?.poll(subscription, |_, _| {}, 1)?;
///     Ok(())
/// }
/// ```
fn assembler_cannot_poll_a_lent_subscription() {}

/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageLent<'_>) -> Result<(), AeronCError> {
///     AeronImageFragmentAssembler::new(|_: &[u8], _: &AeronHeader| {})?.poll(image, 1)?;
///     Ok(())
/// }
/// ```
fn image_assembler_cannot_poll_a_lent_image() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageLent<'_>) { let _ = image.poll_fragments(|_, _| {}, 1); }
/// ```
fn lent_image_cannot_poll() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageLent<'_>) { let _ = image.reject(c"no"); }
/// ```
fn lent_image_cannot_reject() {}

/// A lent handle cannot reborrow itself as an owner-thread view.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscriptionLent<'_>) { let _ = subscription.as_ref().poll_fragments(|_, _| {}, 1); }
/// ```
fn lent_subscription_cannot_reborrow_to_poll() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageLent<'_>) { let _ = image.as_ref().poll_fragments(|_, _| {}, 1); }
/// ```
fn lent_image_cannot_reborrow_to_poll() {}

/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check() {
///     let _ = SharedHandler::new_shared(|_subscription: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
///         let _ = image.poll_fragments(|_, _| {}, 10);
///     });
/// }
/// ```
fn image_callback_cannot_poll_its_image() {}

/// The image constants point to the subscription, so on the conductor thread they too lend it.
///
/// ```compile_fail,E0599
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageLent<'_>) -> Result<(), AeronCError> {
///     image.get_constants()?.subscription().unwrap().poll_fragments(|_, _| {}, 1)?;
///     Ok(())
/// }
/// ```
fn lent_image_constants_cannot_poll_the_subscription() {}

/// ```no_run
/// # use ergo_aeron::*;
/// fn check(subscription: &AeronSubscription, image: &AeronImage) -> Result<(), AeronCError> {
///     subscription.poll_fragments(|_, _| {}, 1)?;
///     AeronFragmentClosureAssembler::new()?.poll(subscription, |_, _| {}, 1)?;
///     AeronImageFragmentAssembler::new(|_: &[u8], _: &AeronHeader| {})?.poll(image, 1)?;
///     let _ = (subscription.is_connected(), subscription.image_count()?, subscription.status());
///     subscription.for_each_image(|_| {});
///     image.poll_fragments(|_, _| {}, 1)?;
///     let _ = image.position();
///     image.reject(c"unwanted")?;
///     let _ = SharedHandler::new_shared(|subscription: &AeronSubscriptionLent<'_>, image: &AeronImageLent<'_>| {
///         let _ = (image.get_constants(), image.session_id(), image.is_closed(), image.is_end_of_stream());
///         let _ = (image.end_of_stream_position(), image.active_transport_count(), image.is_publication_revoked());
///         let _ = (subscription.get_constants(), subscription.stream_id(), subscription.is_closed());
///         let _ = subscription.channel_status();
///     });
///     Ok(())
/// }
/// ```
fn owned_handles_consume_and_lent_ones_read_constants() {}

/// Borrows made on the owner's thread consume as the owner does: the borrow keeps the
/// subscription, which is not `Sync`, on this thread.
///
/// ```no_run
/// # use ergo_aeron::*;
/// fn poll_any<S: OwnerThread<bindings::aeron_subscription_t>>(subscription: &AeronSubscription<S>) -> Result<i32, AeronCError> {
///     let _ = (subscription.is_connected(), subscription.image_count()?, subscription.status());
///     AeronFragmentClosureAssembler::new()?.poll(subscription, |_, _| {}, 1)?;
///     subscription.poll_fragments(|_, header| {
///         if let Some(image) = header.image() {
///             let _ = image.position();
///         }
///     }, 1)
/// }
/// fn check(subscription: &AeronSubscription) -> Result<(), AeronCError> {
///     poll_any(subscription)?;
///     poll_any(&*subscription.as_ref())?;
///     subscription.for_each_image(|image| {
///         let _ = image.poll_fragments(|_, _| {}, 1);
///         let _ = image.position();
///     });
///     Ok(())
/// }
/// ```
fn owner_thread_borrows_consume() {}

/// Only the subscription and image can be lent, so other handles borrow on any storage.
///
/// ```no_run
/// # use ergo_aeron::*;
/// fn borrow<S: ResourceStorage<bindings::aeron_publication_t>>(publication: &AeronPublication<S>) -> i64 {
///     publication.as_ref().position()
/// }
/// ```
fn handles_that_cannot_be_lent_borrow_on_any_storage() {}

/// `release` drops a reference without the retain that the owned image's drop releases.
///
/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(image: &AeronImageRef) { let _ = image.release(); }
/// ```
fn image_release_requires_unsafe() {}

/// C reads `iovcnt` structs starting at `iov`
///
/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(publication: &AeronPublication, iov: &AeronIovec) {
///     publication.offerv_fn(iov, 2, |_| 0);
/// }
/// ```
fn offerv_requires_unsafe() {}

/// The message is text, not a printf format, so a `%` in it stays as it is
///
/// ```
/// # use ergo_aeron::*;
/// Aeron::err_set(-1, c"f", c"file", 1, c"100% of %s");
/// assert!(Aeron::errmsg_owned().contains("100% of %s"));
/// ```
#[cfg(feature = "internals")]
fn err_set_takes_the_message_as_text() {}

/// A record constructor copies its text and keeps it with the record, so the record outlives
/// the caller's strings
///
/// ```
/// # use ergo_aeron::*;
/// let param = AeronUriParam::new(&std::ffi::CString::new("key").unwrap(), c"value").unwrap();
/// assert_eq!(param.key(), "key");
/// assert_eq!(param.value(), "value");
/// ```
#[cfg(feature = "internals")]
fn record_constructor_copies_its_text() {}

/// The key slice points into driver memory, which the driver reuses once the counter is freed
///
/// ```compile_fail,E0133
/// # use ergo_aeron::*;
/// fn check(reader: &AeronCountersReader) {
///     let _ = reader.counter_key_bytes(0);
/// }
/// ```
fn counter_key_bytes_requires_unsafe() {}

/// Aeron calls the publication error frame handler without a check, so the setter takes a handler,
/// not an `Option`
///
/// ```compile_fail,E0277
/// # use ergo_aeron::*;
/// fn check(context: &AeronContext) {
///     context.set_publication_error_frame_handler(None::<NoHandler>).unwrap();
/// }
/// ```
fn publication_error_frame_handler_is_required() {}
