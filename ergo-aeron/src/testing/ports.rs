/// Returns a free UDP port at or above `start_port`.
///
/// The scan starts up to 7,992 ports above `start_port`, at an offset taken from the process id.
/// Test processes that run at the same time ask for the same start port, and each would pick it
/// before the first one's Java archive has bound it.
pub fn find_unused_udp_port(start_port: u16) -> Option<u16> {
    let [port] = find_unused_udp_ports(start_port)?;
    Some(port)
}

/// Find a group of free UDP ports. Apply the process offset once to the start of the scan.
/// The probe releases each port before returning.
pub fn find_unused_udp_ports<const N: usize>(start_port: u16) -> Option<[u16; N]> {
    scan_udp_ports(start_port, std::process::id(), is_udp_port_available)
}

fn scan_udp_ports<const N: usize>(start_port: u16, pid: u32, available: impl Fn(u16) -> bool) -> Option<[u16; N]> {
    let spread = (pid % 1000) as u16 * 8;
    let mut candidates = (start_port.saturating_add(spread)..=u16::MAX).filter(|&port| {
        // Leave the fixed archive, replay merge and client test endpoints free.
        !matches!(
            port,
            4040 | 8010..=8012 | 20123..=20124 | 20200..=20201 | 23265..=23268 | 29804
                | 40123..=40124 | 40457..=40458 | 40461..=40462
        ) && available(port)
    });
    let mut ports = [0; N];
    for port in &mut ports {
        *port = candidates.next()?;
    }
    Some(ports)
}

/// Whether a UDP socket can bind `port` on 127.0.0.1 now.
pub fn is_udp_port_available(port: u16) -> bool {
    std::net::UdpSocket::bind(("127.0.0.1", port)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_group_applies_the_pid_offset_once() {
        assert_eq!(scan_udp_ports(20320, 1839, |_| true), Some([27032, 27033, 27034]));
    }

    #[test]
    fn a_port_group_skips_fixed_and_busy_ports() {
        assert_eq!(scan_udp_ports(23264, 0, |port| port != 23269), Some([23264, 23270]));
        assert_eq!(scan_udp_ports(40457, 0, |_| true), Some([40459]));
        assert_eq!(scan_udp_ports(8010, 0, |_| true), Some([8013]));
    }
}
