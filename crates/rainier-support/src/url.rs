/// A URL with its userinfo and query string removed.
///
/// Anything that does not parse as `scheme://…` is redacted **whole**. That is
/// the safe direction to be wrong in: a host nobody can read is an
/// inconvenience, and a password in a log is an incident. An `@` after the
/// first `/`, `?` or `#` hides everything but the scheme for the same reason:
/// it may be in a path or a query, or in a password somebody did not encode,
/// and the two look alike. So does a host followed by a `:` and something other
/// than a port number, which is a user and a password with nothing after them.
/// A redactor that gives up and prints the string
/// intact discloses the exact thing it exists to hide, because a DSN carries
/// its password inline.
///
/// The one exception is a `sqlite:` DSN with no authority — `sqlite::memory:`,
/// `sqlite:app.db`. SQLite authenticates nobody, so there is no credential to
/// disclose, and the general rule would redact the single most common DSN in
/// the framework into `<redacted>` — making a boot dump say nothing about the
/// one connection it could safely describe in full.
pub fn without_credentials(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("sqlite:") {
        if !rest.starts_with("//") {
            return url.to_string();
        }
        return before_query(url).to_string();
    }

    let Some((scheme, rest)) = url.split_once("://") else {
        return "<redacted>".to_string();
    };

    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    if tail.contains('@') {
        return format!("{scheme}://<redacted>");
    }

    let host = match authority.rsplit_once('@') {
        Some((_userinfo, host)) => host,
        None => authority,
    };

    if !ends_in_a_port_or_none(host) {
        return format!("{scheme}://<redacted>");
    }

    format!("{scheme}://{host}{}", before_query(tail))
}

fn ends_in_a_port_or_none(host: &str) -> bool {
    match host.rsplit_once(':') {
        Some((_, end)) => end.is_empty() || end.ends_with(']') || end.parse::<u16>().is_ok(),
        None => true,
    }
}

fn before_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_with_unencoded_url_syntax_in_it_is_never_shown() {
        for password in [
            "fix/ture",
            "fix@ture",
            "fix?ture",
            "fix#ture",
            "fix:ture",
            "3306/ture",
            "fix@/ture",
            "fix/@ture",
            "fix?a@b/ture",
            "fix#a@b?ture",
        ] {
            for rest in ["db.example.test:3306/app", "db.example.test", "db.example.test/app?a=b"] {
                let shown = without_credentials(&format!("mysql://reader:{password}@{rest}"));
                assert!(!shown.contains("fix") && !shown.contains("ture"), "{password}: {shown}");
                assert!(!shown.contains("reader"), "{password}: {shown}");
            }
        }

        for query in ["mysql://db.example.test?password=", "mysql://db.example.test/app#password="]
        {
            for password in ["fixture", "fix@ture", "fix/ture"] {
                let shown = without_credentials(&format!("{query}{password}"));
                assert!(!shown.contains("fix") && !shown.contains("ture"), "{shown}");
            }
        }
    }

    #[test]
    fn a_password_that_leaves_the_host_certain_still_shows_the_host() {
        for password in ["fix@ture", "fix:ture"] {
            assert_eq!(
                without_credentials(&format!("mysql://reader:{password}@db.example.test:3306/app")),
                "mysql://db.example.test:3306/app"
            );
        }
    }

    #[test]
    fn an_authority_that_does_not_end_in_a_port_is_hidden() {
        for url in [
            "mysql://app:swordfish",
            "mysql://app:swordfish/app",
            "mysql://app:99swordfish",
            "mysql://app:123456789",
            "mysql://reader:secret@app:swordfish",
        ] {
            assert_eq!(without_credentials(url), "mysql://<redacted>", "{url}");
        }
        for url in
            ["mysql://db:3306", "mysql://db/app", "mysql://[::1]:3306/app", "mysql://[::1]/app"]
        {
            assert_eq!(without_credentials(url), url);
        }
    }

    #[test]
    fn a_file_path_is_shown_and_an_unreadable_string_is_not() {
        assert_eq!(
            without_credentials("sqlite:///home/me@work/app.sqlite?mode=rwc"),
            "sqlite:///home/me@work/app.sqlite"
        );
        assert_eq!(without_credentials("cache.example.test,password=fixture"), "<redacted>");
    }
}
