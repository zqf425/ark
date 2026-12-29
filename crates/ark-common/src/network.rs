use std::net::IpAddr;

/// Check an IpAddr against globally routable unicast ranges, returning a bool.
/// DNS callers must check every response and bind their transport to checked IPs.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || matches!((a, b, c), (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)))
        }
        IpAddr::V6(ip) => {
            if let Some(ipv4) = ip.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(ipv4));
            }
            let [a, b, ..] = ip.segments();
            // Reject translation/tunnelling prefixes, local scopes and documentation.
            (0x2000..0x4000).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_internal_and_transition_networks() {
        for raw in [
            "127.0.0.1",
            "10.0.0.3",
            "100.64.0.1",
            "198.18.0.2",
            "169.254.169.254",
            "224.0.0.4",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "64:ff9b::a00:1",
            "2002:7f00::1",
        ] {
            assert!(!is_public_ip(raw.parse().unwrap()), "{raw}");
        }
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
        assert!(is_public_ip("2606:4700:4700::1111".parse().unwrap()));
    }
}
