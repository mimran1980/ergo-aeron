use super::*;

/// Native transport tables are separate for data traffic and resolver traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportRole {
    /// Both sender and receiver data paths.
    Data,
    /// The native driver name resolver's UDP transport.
    Conductor,
}

/// An owned native transport table and the Rust resources its callbacks use.
///
/// Full transport replacement exposes sockets, pollers, and raw message buffers.
/// Use packet interceptors for safe packet inspection. Start a transport
/// replacement with [`Self::udp`] and delegate unchanged operations to Aeron.
pub struct NativeTransportBindings {
    table: NativeOwned<aeron_udp_channel_transport_bindings_t>,
    _keepalive: Box<dyn std::any::Any + Send + Sync>,
}

// The table is immutable after construction. udp uses native callbacks and
// static metadata. from_callbacks requires the caller to establish the same
// pointer lifetime and concurrency contracts for custom callbacks.
unsafe impl Send for NativeTransportBindings {}
unsafe impl Sync for NativeTransportBindings {}

impl NativeTransportBindings {
    /// Aeron's standard UDP transport. This does not load or mutate global symbols.
    pub fn udp() -> Self {
        Self {
            table: NativeOwned::new(aeron_udp_channel_transport_bindings_t {
                init_func: Some(aeron_udp_channel_transport_init),
                reconnect_func: Some(aeron_udp_channel_transport_reconnect),
                close_func: Some(aeron_udp_channel_transport_close),
                recvmmsg_func: Some(aeron_udp_channel_transport_recvmmsg),
                send_func: Some(aeron_udp_channel_transport_send),
                get_so_rcvbuf_func: Some(aeron_udp_channel_transport_get_so_rcvbuf),
                bind_addr_and_port_func: Some(aeron_udp_channel_transport_bind_addr_and_port),
                poller_init_func: Some(aeron_udp_transport_poller_init),
                poller_close_func: Some(aeron_udp_transport_poller_close),
                poller_add_func: Some(aeron_udp_transport_poller_add),
                poller_remove_func: Some(aeron_udp_transport_poller_remove),
                poller_poll_func: Some(aeron_udp_transport_poller_poll),
                meta_info: aeron_udp_channel_transport_bindings_stct_meta_info_fields {
                    name: c"ergo-aeron-udp".as_ptr(),
                    type_: c"media".as_ptr(),
                    source_symbol: std::ptr::null(),
                },
            }),
            _keepalive: Box::new(()),
        }
    }

    /// Copy the table so selected callbacks can be replaced. The copy does not
    /// retain metadata or state. Keep their owners alive when reusing the copy.
    pub fn callbacks(&self) -> aeron_udp_channel_transport_bindings_t {
        *self.table
    }

    /// Own a complete native table and retain its resources until context close.
    ///
    /// Put owned state in `keepalive` and keep metadata strings valid through shutdown.
    /// Initialise every output, preserve socket ownership and clean up failed setup.
    /// Callbacks must not unwind through C.
    /// Deliver received data through the supplied callback so incoming interceptors run.
    /// Preserve the UDP poller's `poller.bindings_clientd` storage when delegating.
    ///
    /// # Safety
    /// Set every callback, and the metadata `name` and `type_`: the driver calls and reads them
    /// without a null check. Start from [`Self::udp`] and [`Self::callbacks`] to get them all.
    /// Keep ABI-compatible callbacks, their state and the two metadata texts live until the last clone
    /// of the driver context closes, not only the driver. Respect buffer bounds
    /// and synchronise concurrent access because sender and receiver call the table directly.
    pub unsafe fn from_callbacks<S: Send + Sync + 'static>(
        table: aeron_udp_channel_transport_bindings_t,
        keepalive: S,
    ) -> Self {
        Self {
            table: NativeOwned::new(table),
            _keepalive: Box::new(keepalive),
        }
    }
}

impl AeronDriverContext {
    /// Install an owned table before driver initialisation.
    ///
    /// The context retains replaced tables until shutdown. Unchanged callbacks
    /// remain direct native calls without an extra Rust dispatch.
    /// Data interceptors wrap the installed table regardless of setter order.
    /// Flow control still runs in Aeron's publication logic. Cloned contexts
    /// can retain the table and its keepalive after the driver has joined.
    pub fn set_native_transport_bindings(&self, role: TransportRole, bindings: NativeTransportBindings) {
        unsafe {
            let context = self.get_inner();
            match role {
                TransportRole::Data => (*context).udp_channel_transport_bindings = bindings.table.as_ptr(),
                TransportRole::Conductor => {
                    (*context).conductor_udp_channel_transport_bindings = bindings.table.as_ptr()
                }
            }
        }
        self.inner.add_dependency(bindings);
    }
}
