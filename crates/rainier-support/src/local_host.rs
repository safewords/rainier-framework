//! Whether a `Host` header names this machine or a private name.
//!
//! What a surface that is open to everyone in the local environment checks
//! before it is. "Local" says where the process runs, not who is asking: a
//! page on any website can point its own hostname at `127.0.0.1` (DNS
//! rebinding), and the browser then sends that page's requests here, same
//! origin, with `Host` set to the website's name. That name is the one thing
//! such a request cannot disguise.

/// `true` for a host that a public website cannot be reached under: an IP
/// address, `localhost`, a name with no dot, or a name under a suffix that
/// is never delegated publicly (`.localhost`, `.test`, `.local`,
/// `.internal`, `.lan`, `.home.arpa`). The port, if any, is ignored. A
/// request with no `Host` at all is not from a browser and passes.
pub fn is_local_host(host: Option<&str>) -> bool {
    let Some(host) = host.map(str::trim).filter(|host| !host.is_empty()) else { return true };

    // `[::1]:8000`, `127.0.0.1:8000`, `app.test:8000`.
    let name = match host.strip_prefix('[') {
        Some(rest) => match rest.split_once(']') {
            Some((address, _)) => return address.parse::<std::net::Ipv6Addr>().is_ok(),
            None => return false,
        },
        None => host.rsplit_once(':').map_or(host, |(name, port)| {
            if port.bytes().all(|b| b.is_ascii_digit()) {
                name
            } else {
                host
            }
        }),
    };
    let name = name.trim_end_matches('.').to_ascii_lowercase();

    if name.parse::<std::net::IpAddr>().is_ok() || !name.contains('.') {
        return !name.is_empty();
    }
    [".localhost", ".test", ".local", ".internal", ".lan", ".home.arpa"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::is_local_host;

    #[test]
    fn a_public_name_is_not_local_and_everything_a_developer_uses_is() {
        for local in [
            "localhost",
            "localhost:8000",
            "127.0.0.1:8000",
            "10.0.0.7",
            "[::1]:8000",
            "app",
            "app:3000",
            "app.test",
            "identity.local.test:8443",
            "printer.local",
            "svc.cluster.internal",
            "APP.TEST.",
        ] {
            assert!(is_local_host(Some(local)), "{local}");
        }
        assert!(is_local_host(None), "no Host: not a browser");

        for public in [
            "evil.example",
            "evil.example:8000",
            "localhost.evil.example",
            "127.0.0.1.evil.example",
            "app.test.evil.example",
            "[not-an-address]",
        ] {
            assert!(!is_local_host(Some(public)), "{public}");
        }
    }
}
