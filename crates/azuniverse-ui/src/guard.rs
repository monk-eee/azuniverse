use std::net::{Ipv4Addr, Ipv6Addr};

/// Whether an HTTP `Host` value names this machine: `localhost`, a loopback
/// IPv4 address, or a bracketed loopback IPv6 address, each with an optional
/// numeric port.
pub fn is_loopback_host(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(ip, port)| {
            valid_port_suffix(port) && ip.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
        });
    }
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    if port.is_some_and(|port| !valid_port(port)) {
        return false;
    }
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// Empty, or `:` followed by a valid port.
fn valid_port_suffix(suffix: &str) -> bool {
    suffix.is_empty() || suffix.strip_prefix(':').is_some_and(valid_port)
}

/// One to five ASCII digits.
fn valid_port(digits: &str) -> bool {
    (1..=5).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_names_and_addresses_are_accepted() {
        for host in [
            "localhost",
            "LOCALHOST:7000",
            "127.0.0.1",
            "127.0.0.1:7000",
            "127.1.2.3:1",
            "[::1]",
            "[::1]:7000",
        ] {
            assert!(is_loopback_host(host), "{host}");
        }
    }

    #[test]
    fn other_hosts_and_malformed_ports_are_refused() {
        for host in [
            "",
            "evil.example",
            "localhost.evil.example",
            "localhost.",
            "127.0.0.1.evil.example",
            "10.0.0.1:7000",
            "[::]:7000",
            "[::1",
            "[::1]7000",
            "::1",
            "localhost:",
            "localhost:abc",
            "localhost:123456",
            "localhost:80:80",
        ] {
            assert!(!is_loopback_host(host), "{host}");
        }
    }
}
