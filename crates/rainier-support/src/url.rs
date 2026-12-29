/// A URL with its userinfo and query string removed.
///
/// Anything that does not parse as `scheme://…` is redacted **whole**, and so
/// is anything whose text before the `://` is not a scheme: a letter, then
/// letters, digits, `+`, `.` or `-`. That is
/// the safe direction to be wrong in: a host nobody can read is an
/// inconvenience, and a password in a log is an incident. An `@` after the
/// first `/`, `?` or `#` hides everything but the scheme for the same reason:
/// it may be in a path or a query, or in a password somebody did not encode,
/// and the two look alike. So does a host followed by a `:` and something other
/// than a port number, which is a user and a password with nothing after them.
/// And so does a host that is not a name of letters, digits, `.`, `-` and `_`
/// or an IPv6 address in brackets: a `,`, `;`, `=` or space there belongs to
/// some other notation, which may be carrying a password.
/// A redactor that gives up and prints the string
/// intact discloses the exact thing it exists to hide, because a DSN carries
/// its password inline.
///
/// The one exception is a `sqlite:` DSN with no authority — `sqlite::memory:`,
/// `sqlite:app.db`. SQLite authenticates nobody, so there is no credential to
/// disclose, and the general rule would redact the single most common DSN in
/// the framework into `<redacted>` — making a boot dump say nothing about the
/// one connection it could safely describe in full.
#[must_use]
pub fn without_credentials(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("sqlite:") {
        if !rest.starts_with("//") {
            return url.to_string();
        }
        return before_query(url).to_string();
    }

    let Some((scheme, rest)) = url.split_once("://").filter(|(scheme, _)| is_a_scheme(scheme))
    else {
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

    if !is_a_host_and_port(host) {
        return format!("{scheme}://<redacted>");
    }

    format!("{scheme}://{host}{}", before_query(tail))
}

fn is_a_scheme(text: &str) -> bool {
    let mut characters = text.chars();
    characters.next().is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

fn is_a_host_and_port(authority: &str) -> bool {
    let (name, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let Some((address, after)) = bracketed.split_once(']') else { return false };
            if !is_an_ipv6_address(address) {
                return false;
            }
            match after.strip_prefix(':') {
                Some(port) => ("", Some(port)),
                None if after.is_empty() => ("", None),
                None => return false,
            }
        }
        None => match authority.rsplit_once(':') {
            Some((name, port)) => (name, Some(port)),
            None => (authority, None),
        },
    };

    name.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        && port.is_none_or(is_a_port_or_empty)
}

fn is_an_ipv6_address(text: &str) -> bool {
    let (address, zone) = match text.split_once('%') {
        Some((address, zone)) => (address, Some(zone)),
        None => (text, None),
    };
    address.parse::<std::net::Ipv6Addr>().is_ok()
        && zone.is_none_or(|zone| {
            !zone.is_empty()
                && zone.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        })
}

fn is_a_port_or_empty(text: &str) -> bool {
    text.is_empty() || (text.bytes().all(|b| b.is_ascii_digit()) && text.parse::<u16>().is_ok())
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

    fn shown_otherwise(inputs: &[&str], expected: impl Fn(&str) -> String) -> Vec<String> {
        inputs
            .iter()
            .filter(|input| without_credentials(input) != expected(input))
            .map(|input| format!("{input} => {}", without_credentials(input)))
            .collect()
    }

    fn scheme_alone(url: &str) -> String {
        format!("{}://<redacted>", url.split_once("://").map_or("", |(scheme, _)| scheme))
    }

    #[test]
    fn text_before_the_separator_that_is_not_a_scheme_shows_nothing() {
        let hidden = shown_otherwise(
            &[
                "Server=db;Uid=app;Pwd=fix://ture",
                "host=db password=http://fixture",
                "reader:fix://ture@db.example.test/app",
                "://reader:fixture@db.example.test",
                "9sql://reader:fixture@db.example.test",
                "my sql://db.example.test/fixture",
            ],
            |_| "<redacted>".to_string(),
        );
        assert!(hidden.is_empty(), "{hidden:#?}");

        let kept = shown_otherwise(
            &["svn+ssh://repo.example.test/trunk", "Redis://cache:6379", "a.b-c://h/x"],
            str::to_string,
        );
        assert!(kept.is_empty(), "{kept:#?}");
    }

    #[test]
    fn a_closing_bracket_alone_does_not_make_an_ipv6_address() {
        let hidden = shown_otherwise(
            &[
                "mysql://app:fixture]",
                "mysql://app:fixture]/app",
                "mysql://[app:fixture]",
                "mysql://[::1]fixture",
                "mysql://[::1]:fixture",
                "mysql://[::1",
            ],
            scheme_alone,
        );
        assert!(hidden.is_empty(), "{hidden:#?}");

        let kept = shown_otherwise(
            &["mysql://[::1]:3306/app", "mysql://[2001:db8::1]", "mysql://[fe80::1%eth0]:3306"],
            str::to_string,
        );
        assert!(kept.is_empty(), "{kept:#?}");
        assert_eq!(
            without_credentials("mysql://reader:fixture@[::1]:3306/app"),
            "mysql://[::1]:3306/app"
        );
    }

    #[test]
    fn an_authority_that_is_not_a_host_name_is_hidden() {
        let hidden = shown_otherwise(
            &[
                "redis://cache.example.test,password=fixture",
                "mysql://db;password=fixture",
                "mysql://db password=fixture/app",
                "tcp://Server=db;Uid=app;Pwd=fixture",
                "redis://cache.example.test,fixture:6379",
                "mysql://reader:secret@db;password=fixture:3306",
            ],
            scheme_alone,
        );
        assert!(hidden.is_empty(), "{hidden:#?}");

        let kept = shown_otherwise(
            &[
                "redis://cache.example.test",
                "redis://cache_1.example-test:6379/0",
                "http://m\u{fc}nchen.example/x",
                "unix:///var/run/app.sock",
                "mysql://db:",
            ],
            str::to_string,
        );
        assert!(kept.is_empty(), "{kept:#?}");
    }
}
