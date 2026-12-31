# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Every crate in the workspace shares one version, so an entry here applies to
the release as a whole and names the crate it landed in.

## [Unreleased]

### Security

- **A failed database connection no longer repeats the connection string** (`rainier-drivers`): when the string could not be parsed, or named a scheme with no driver, the error held all of it, password included, and an application that logs its start-up failure logged that too. The error now shows the scheme only (`mysql://…`).
- **A password with an unencoded `/`, `?`, `#` or `@` in a connection URL is hidden** (`rainier-database`, `rainier-cache`, `rainier-queue`, `rainier-broadcast`): `url_without_credentials`, and the `Debug` output of the database, cache store and queue connection settings, took the first `/` as the end of the credentials and printed such a password. The broadcaster settings stopped at the first `@`, printed the rest, and left a `?password=` in place. All four now use one function, `rainier_support::without_credentials`. A URL with an `@` after the first `/`, `?` or `#` is shown as `mysql://<redacted>`, host included, because a password and a path cannot be told apart there, and so is one whose host is followed by a `:` and something other than a port (`mysql://app:secret`), or whose host is not a name or a bracketed IPv6 address (`redis://cache,password=…`). Text whose part before the `://` is not a scheme is shown as `<redacted>` and nothing else. `RedisRelay` and `MemcachedStore` now hide credentials in their `Debug` output too.
- **The HTTP client's logs and spans hide credentials and queries** (`rainier-http-client`): `PendingRequest`'s `Debug` output and the two retry log lines held the whole URL, and the URL in spans, events and connection errors kept a password with an unencoded `/`. They now show `scheme://host[:port]/path`, or `https://<redacted>` with an empty host where a password could be mistaken for the path. An `http` or `https` address with an `@` anywhere after its host keeps the host and loses the rest (`https://registry.example.com/<redacted>`), since the request does go to that host and what follows may be a mistyped password.
- **A `state_prefix` that a random state could begin with is refused** (`rainier-sso`): a prefix ending in a letter, a digit, `-` or `_` is made of the same characters as the random part, so an unprefixed provider's `state` began with it by chance, once in 64 for a one-character prefix, and an application routing callbacks by prefix sent that sign-in the wrong way. Building a provider with such a prefix is now an error, and `OAuth2Provider::state_prefix` returns a `Result`. End the prefix with another character, as in `desktop.`.
- **A callback has to carry the session's `state` before its `error` is believed, and one that does not cancels nothing** (`rainier-sso`): `user` reported any callback with an `error` parameter as the provider's refusal, and removed the sign-in in progress on every callback, so another site could send a browser to the callback and cancel a sign-in, or make it look refused. A callback whose `state` is missing or wrong is now refused as a mismatch and leaves the sign-in in progress; one that matches still works once, whether it carries a code or an error. `rainier_sso::refused_with(&error)` answers the provider's error code, such as `login_required`, only for a callback that matched, and the code is in the error's details as `provider_error`.
- **A signing key an issuer withdraws stops being accepted** (`rainier-sso`): an OpenID Connect provider kept the keys it first fetched until the process restarted or a token named a key it did not hold, so a withdrawn key went on verifying ID tokens. The keys are now fetched again after an hour. If that fails, the held ones serve for one more hour, and then sign-in is refused until the issuer's keys can be fetched.
- **A token with no `iss` or `aud` is refused by a verifier that asked for one** (`rainier-crypt`): `Jwt::issued_by` and `for_audience` compared the claim when it was there and accepted a token that left it out. A token signed by the right key but minted for no audience passed every audience check. Both claims are now required when configured.
- **A cookie session always carries a server-side expiry** (`rainier-session`): `CookieSessionStore` sealed an expiry only when `.lasting()` was called, so without it a copied cookie was a session until the application key changed. The session middleware now passes its configured lifetime to the store (`SessionStore::encode_lasting`), and the cookie store seals it in unless it has a lifetime of its own. A cookie written before this carries no expiry and is still read once; the response re-seals it with one, but a copy taken before the upgrade stays valid until the key is rotated.
- **IPv6 clients are rate limited by their /64** (`rainier-middleware`): `ThrottleRequests` counted each IPv6 address separately, and one subscriber normally holds a whole /64, so rotating the address gave a fresh allowance every request. IPv4-mapped addresses are counted as their IPv4 address.
- **A throttle key a store would refuse is counted under its digest** (`rainier-middleware`): a `keyed_by` value that is long, or holds a space or control character, is refused by Memcached, and a throttle that cannot count lets the request through; an email padded or given a trailing space was never limited. Such keys are now hashed. Plain keys are unchanged.
- **The Pusher-protocol server caps channel names and channels per connection** (`rainier-broadcast`): a public channel needs no signature, so one anonymous socket could subscribe to any number of names of up to a megabyte each and hold that memory while it stayed connected. Names over 200 bytes are refused, and a socket holds at most 100 channels. `Rooms::contains` and `Rooms::joined` (`rainier-websocket`) are what it counts with.
- **Request methods are recorded from a closed set** (`rainier-http`, `rainier-lookout`, `rainier-metrics`): a client can send any token as a method, and each one became a new Lookout family and a new metrics series. `Request::method_label` answers one of the nine standard methods or `_OTHER`, and both recorders use it.
- **A queue worker only force-releases a job's own uniqueness lock** (`rainier-queue`): the key came from the envelope, so anyone able to write to the queue could name any lock in the shared lock store and have a worker break it.
- **`Compress` keeps an existing `Vary`** (`rainier-middleware`): it replaced the header, dropping the CORS middleware's `Vary: Origin` when it sat outside it.
- **`email` validation refuses control characters and all whitespace** (`rainier-validation`), and a mail attachment's content type is stripped of line breaks like every other header (`rainier-mail`).
- **`limit` and `offset` above `i64::MAX` are clamped in every builder** (`rainier-orm`, `rainier-database`): two of the three panicked in the binder on Postgres and SQLite.

### Fixed

- Lookout's dashboard no longer scrolls sideways on a 320 px phone with a wide font.
- **Longmire's lists skip nothing when one service's page is short** (`rainier-longmire`): the merged page ended at its oldest row, so what a service with more to give had in between was on no page, and a search in which every service had yet to find something ended with "no more". A page now goes back only as far as every service has told, and never ends between two rows of one instant.
- **A Lookout list no longer skips an entry between two pages** (`rainier-lookout`): the next page is everything before a time, so of two entries recorded at the same instant on both sides of a page's end, the second was on neither page. A page now ends before both, so it can hold fewer than `limit`, and `next` is `null` on the last page even when it is full.
- **Lookout's models page counts only the range picked** (`rainier-lookout`): `GET /api/models` and the `lookout_models` tool take `until`; a range that ended last week was counted up to now.
- **A login is no longer undone by a request that was in flight** (`rainier-session`): every response sent the session cookie again, changed or not, so a background request that finished after a login had regenerated the id put the removed id back in the browser, which was then logged out. A request that arrived just after the login, still under the old id, did the same by starting a new session. An unchanged session now sends no cookie until it is due for renewal (below) and only while it is still stored, a write to a session that has been removed sends none, and for ten seconds a replaced id is remembered (`SessionStore::supersede`, `was_superseded`) and starts no session. The cookie store cannot remember a replaced id; `docs/sessions.md` says what that leaves open.
- **A Redis server that goes away without closing its connections is noticed** (`rainier-drivers`, `rainier-broadcast`): a machine or a network that disappears closes nothing, so a subscriber, which only reads, waited on it for the life of the process and no broadcast reached the sockets of that replica, and a command the server had already taken could wait as long. A subscription that has heard nothing for 15 seconds now sends a `PING` and ends when it is not answered within five, which is what a relay subscribes again on, and opening one is limited to the connect timeout, or ten seconds where none is declared. Every Redis connection now has TCP keepalive on, and on Linux gives up on bytes that go unacknowledged for 30 seconds. A server that is there and does not answer is still waited on where no `response_timeout` or `command_deadline` is set.
- **The old address of a Redis cluster node that moved is given up on** (`rainier-drivers`): the client dialled it about once a second, and logged a warning each time, until the process was restarted. It now stops after ten attempts, about six seconds when the address refuses, and dials the node again when a command is redirected to it. `RedisClient` also kept the first connection it opened after replacing it, and that one went on dialling too; it is now closed. `RedisClient::connection`, while no connection is open, answers one that opens on its first command.
- **A very long SQS visibility timeout or wait is capped** (`rainier-drivers`): one past `i32::MAX` seconds was narrowed before it was capped, so it could reach SQS as a negative number.
- **A `SERVER_PORT` out of range falls back to 8000** (`rainier-framework`), as one that is not a number does: `70000` was taken as port 4464.
- **A condition a template cannot read is an error** (`rainier-view`): `@if(a && b)` was taken for a value with the name `a && b`, and `@if(a == 'x' && b == 'y')` for a comparison with the text `x' && b == 'y`. Both were always false, so part of the page went missing without a word. Such a template now fails to render, and the error names the condition. A template that has one needs the condition worked out before rendering, and unquoted text with a space in it (`status == in progress`) needs quotes. An operator inside quoted text (`a != 'x == y'`) no longer splits the condition there.
- **A shutdown waits for the requests still being answered** (`rainier-server`): `Server::run_until` returned as soon as it stopped accepting, so `serve` could exit in the middle of an answer. It now closes idle connections at once and waits for the rest, for up to the new `ServerOptions::shutdown_timeout` (`server.shutdown_timeout`, five seconds by default), so a stream that never ends cannot hold a deploy up. Open WebSockets are not waited for. A `ServerOptions` written out in full needs the new field.
- **`Session::string` answers `None` for a stored null** (`rainier-session`): it answered the text `"null"`, so an optional value stored with `put(key, None)` read back as a string.
- **`remember` answers when the cache is down** (`rainier-cache`): a store that could not be read failed the call without running the closure, so a cache outage failed every request that used it. It is now a miss: the failure is logged and reported as a `CacheFailed` with the operation `"get"`, and the closure runs. `CACHE_FAILURE_MODE=halt` (below) returns the error instead.
- **The cache and Redis drivers' live tests run in CI** (`rainier-cache`, `rainier-drivers`, `rainier-framework`): they were `#[ignore]`d, or returned early and were counted as passed, so CI's Redis was only ever used by the queue's. They now run wherever a Redis answers at `REDIS_URL`, print `SKIPPED` where none does, and fail then if `REDIS_REQUIRED` is set. They also run against a Valkey in cluster mode at `REDIS_CLUSTER_URL` (`REDIS_CLUSTER_REQUIRED`), and no longer flush the database they use.

- **A request's failure heard before the request is no longer recorded apart from it** (`rainier-lookout`): Lookout records on several threads, each unit of work on one, and a failure the HTTP kernel reports after its unit is on none of them. Handled first, it became a batch of its own while the request's batch waited for a failure that had already come, then was written without it. Such a report is now kept for the same quarter of a second a closed batch waits, and the request's batch takes it when it closes; one no batch comes for is still written as its own. The test for it failed about one run in ten.

- **The Lookout dashboard says when something could not be loaded** (`rainier-lookout`): a failed request showed as zeros on the dashboard, as "no matches" in a search and as "not kept" on a request's page, and one failure emptied a whole page. Each part now says what it could not load, beside a "Try again" button.
- **The Lookout dashboard keeps your place** (`rainier-lookout`): filters and pages are in the address, so Back and a shared link bring them back; an answer to an earlier question no longer replaces a later one; a change to a case that is refused keeps the note and the selection; the totals of Requests and Jobs count every route and not only the hundred busiest; and outgoing calls, jobs and mail show how they went.
- **The Lookout dashboard works by keyboard, with a screen reader and at 320 pixels** (`rainier-lookout`): every value on a chart, a waterfall and a calendar can be reached without a pointer, a new page has a title and takes the focus, and nothing is told by colour alone.

### Changed

- **The session cookie is renewed when it is due, not on every response** (`rainier-session`): once it is a twentieth of the session's lifetime old, and at least once a day. `touch_every_request()` renews it every time, as before. A visitor who stays away is therefore logged out up to that much sooner than the full lifetime after their last request.
- **`SessionStore::touch` answers whether the session was still stored** (`rainier-session`): `Result<bool>` instead of `Result<()>`, so a store of your own needs the new return type. `SessionData` has a new field, `cookie_sent`; build it with `..SessionData::default()`.
- **The workspace is held to `clippy::pedantic`**: the lints that do not apply are allowed in `Cargo.toml`, each with its reason. For an application, most functions whose only product is their answer, and every builder method, are now `#[must_use]`, so a build that denies warnings may point at a result it drops. Redacted `Debug` output now ends in `..`, saying that something was left out.
- **A signing key the examples mint is 3072-bit RSA** (`rainier-oauth-server`). `AccessTokenSigner::generate` still takes a size. Tests still mint 2048-bit keys, because a 3072-bit key is slow to generate. A deployment loads a PEM. Tokens stay RS256: there is no ML-DSA algorithm for them yet.
- Every locked dependency is at its latest release (rustls 0.23.49, hyper 1.13.1, h2 0.4.21, kube 5.3 among them), which also drops the yanked pin-project-lite 0.2.17.
- **TLS runs on aws-lc-rs, not ring** (`rainier-http-client`, `rainier-mail`, `rainier-queue`, `rainier-drivers`): rustls 0.23.48 deprecates its ring provider because ring has no post-quantum key exchange. The HTTP transport, SMTP, the Kubernetes dispatcher and the Kafka driver now install or pass `rustls::crypto::aws_lc_rs::default_provider()`, so outbound TLS offers the X25519MLKEM768 hybrid first. aws-lc-rs was already in any build with an AWS driver; a build without one now compiles `aws-lc-sys`, which needs a C compiler in the build image. Database TLS moves with it: `rainier-drivers` names sqlx's aws-lc-rs backend itself instead of taking the ring one through sea-orm's `runtime-tokio-rustls`; an application that turns that sea-orm feature on puts database TLS back on ring. Only the `kafka` driver's rskafka still compiles ring. An application that installs a provider itself before the framework does still wins; one that calls `rustls::crypto::ring::default_provider` needs rustls's `ring` feature of its own, since the framework no longer turns it on (the `kafka` driver's rskafka still does).

- **The published `rainier-lookout` crate leaves out the dashboard's stories and tests**, as it did its npm dependencies. The dashboard's source and its built files still ship. For contributors, the commit hook now also checks the dashboard when it changes; `crates/rainier-lookout/frontend/docs/features/storybook.md` says how.

### Added

- **`Server::run_on(listener, shutdown)`** (`rainier-server`): `run_until` on a listener that is already bound, so a test can serve on a free port without letting it go first. The framework's own server tests did that, and failed now and then with a refused connection.
- **`@include` takes arguments** (`rainier-view`): `@include('partials.card', post = posts.0, rows = 2)` renders the partial with those values added to its parent's data, so one partial can be used several times on a page without looping over a one-element list. A value is a path or a literal. **Breaking** for code that matches on parsed templates: `Node::Include` is now `Node::Include { name, arguments }`.

- **`Http::installed()`** (`rainier-http-client`): the transport `Http::` uses, for a client that takes one at boot, such as `Sso::from_config`. It is looked up on each send, so `Http::fake()` in a test reaches a client built before it.
- **`rainier-sso` can use an issuer on your own network** (`rainier-sso`): `internal_url` on an `oidc` provider (`Oidc::reached_at`) sends discovery, token, key and userinfo calls to an internal address, while the browser and the `iss` check keep the public one. `Provider::redirect_with` adds authorize parameters to one sign-in, such as `prompt=none`, and `Provider::logout_url` builds the issuer's sign-out URL. A configured parameter named after one of the flow's own (`state`, `redirect_uri`) is now left out; it used to be sent beside the real one. Code that builds a `ProviderConfig` by naming every field must add `internal_url`, `sign_out_url` and `timeout_seconds`.
- **`rainier-sso` holds up better when an issuer hangs** (`rainier-sso`): `timeout_seconds` on any provider replaces the fixed 30 seconds for each call, and `sign_out_url` on an `oidc` provider (`Oidc::signs_out_at`) builds the sign-out URL without a call. Requests no longer queue behind one discovery that hangs. A code or refresh token is reported as refused (`401`) only when the token endpoint refused it; a proxy's `404` or an HTML page, or a discovery document or key set that cannot be read, is now `503`, so a refresh token that may still be good is not thrown away. A `scope` parameter no longer repeats the provider's own, and a `sid` from `userinfo` is never taken for the sign-in's.
- **`rainier-sso` can skip discovery and `userinfo`** (`rainier-sso`): `authorize_url`, `token_url` and `keys_url` on an `oidc` provider (`Oidc::at_known_endpoints`) name the issuer's endpoints, so starting a sign-in makes no call and a refresh makes one. `userinfo` is then called only when `userinfo_url` is set. An answer about the app's own registration, such as `invalid_client` after a secret was changed, is now `503` and not `401`: it says nothing about the person, whose refresh token must not be thrown away for it. Code that builds a `ProviderConfig` by naming every field must add the four.
- **`state_prefix` on a sign-in provider** (`rainier-sso`): begins every `state` with a label, so a callback that belongs to a desktop app can be recognised in the browser it came back to. The random part is as long as before. Code that builds a `ProviderConfig` by naming every field must add it.
- **A sign-in carries the provider's session id** (`rainier-sso`): `AccessToken::sid` is the ID token's `sid` claim, or else the token response's `sid` field, which was dropped. An application needs it to match a back-channel logout token to the session it ends. Code that builds an `AccessToken` by naming every field must add `sid`, or end with `..AccessToken::default()`.
- **`CACHE_FAILURE_MODE`: bypass a failing cache, or halt** (`rainier-cache`, `rainier-framework`): `OnCacheFailure::Bypass`, the default, answers a cached read from its source; `Halt` returns the store's error. It covers `remember`, `remember_forever`, `ModelCache` and `QueryCache`, for stores declared, built from the environment, or passed to `with_cache`, and nothing else: plain cache operations, locks, sessions, queues, broadcasting and the WebSocket relay fail exactly as before. `keys::CACHE_FAILURE_MODE`, `CacheManager::on_failure`, `Cache::on_failure`.

- **Format-preserving encryption: FF1 with AES-256** (`rainier-crypt`, feature `fpe`; `rainier-framework` feature `fpe`): `rainier_crypt::fpe::Ff1` encrypts a numeral string to another of the same length and radix under a `Key` and a tweak, and `encrypt_number` / `decrypt_number` do the same for an integer written as a fixed number of digits. For an identifier that must stay short or keep its format, such as an opaque identifier in a short link. The radix must be a power of two from 2 to 65536: for any other the implementation uses floating point, which the SP 800-38G Rev. 1 draft forbids. `Ff1::new` derives its AES-256 key from the `Key` with HKDF; `Ff1::with_raw_key` takes one as is. It does not authenticate, and domains below a million values are refused, the draft's floor rather than the published standard's 100. Zcash's radix-2 AES-256 vectors are its known-answer tests. Built on the `fpe` crate.

- **A request says when its session could not be read** (`rainier-session`):
  `SessionRequestExt::session_unavailable` is true on a request that
  `StartSession` served **detached**, because the session store was
  unreachable. The session is empty either way, so a guard that treats an empty
  session as unauthenticated could not tell "the store is down" from "nobody is
  signed in", and answered `401` — which tells a client its sign-in ended when
  it has not, and makes it start a new one. Answer `503` instead.
  `docs/sessions.md` also said a failing store gave the visitor a fresh session;
  it gives them a detached one, and the doc now says so.

### Security

- **"Open locally" means a request sent to a local name** (`rainier-mcp`,
  `rainier-lookout`, `rainier-support`): in the local environment the MCP
  server and the Lookout dashboard let everyone in, and a page on any
  website can point its own hostname at `127.0.0.1` (DNS rebinding) and be
  "everyone" on a developer's machine. Both now also require the `Host` to
  be an IP address, `localhost`, a single-label name, or under `.localhost`,
  `.test`, `.local`, `.internal`, `.lan` or `.home.arpa`
  (`rainier_support::is_local_host`). Anything else goes through the gate.
- **The local disk checks the whole path against its root**
  (`rainier-filesystem`): the symlink guard compared only the parent
  directory, and skipped the check when that could not be resolved. A link
  already inside the root was followed out of it by a path whose parent did
  not exist yet (`link/new/dir/file`), by a link in the last place, and by
  `list` and `directories`, which did not check at all.
- **S3 copy sources are percent-encoded** (`rainier-drivers`): S3 decodes
  `x-amz-copy-source` and reads `?versionId=` from it, so a key holding `%`,
  `+` or `?` copied a different object or version.
- **A failed outgoing request's error names the URL without its query**
  (`rainier-http-client`): `could not reach <url>` carried the query string
  and userinfo, tokens included, into logs and the health document.
- **A request's body has a minute to arrive** (`rainier-server`): a client
  that declared a body and sent it a byte at a time held a connection, a task
  and a buffer indefinitely. `ServerOptions::body_read_timeout`
  (`server.body_read_timeout`, seconds, `0` for off) answers `408`.
  `ServerOptions::header_read_timeout` (`server.header_read_timeout`) bounds
  the headers too; it is off by default because it also closes idle
  kept-alive connections and must be chosen against the proxy in front.
- **A WebSocket message is at most 1 MiB** (`rainier-server`): the transport
  kept tungstenite's 64 MiB message limit, buffered whole per connection for
  any client that could open a socket.
- **`same_origin` for sockets that authenticate by cookie**
  (`rainier-websocket`): an upgrade does not pass through the middleware and
  nothing checked `Origin`, so a handler authorising by session cookie
  accepted a socket opened by another site's page. `authorize`'s
  documentation said the request carried what the middleware had put in its
  extensions; it does not, and now says so.
- **A request that changed its session cannot undo a logout**
  (`rainier-session`): a request that read a session, then saved it after
  another request had logged it out or revoked it, wrote it back signed in,
  so a stolen cookie outlived a logout while its holder kept a writing
  request in flight. A session read from the store is saved with the new
  `SessionStore::write_existing`, which updates one still stored and creates
  nothing: under the lock in memory, one `UPDATE … WHERE id` in the
  database, and in a cache a touch before the write, which narrows the gap
  to one round trip. The default reads then writes; a store of your own
  should override it.
- **Cookie sessions can carry their own expiry** (`rainier-session`):
  `CookieSessionStore::lasting(lifetime)` seals an expiry inside the cookie
  and refuses it afterwards. Without it the only lifetime was the browser's
  `Max-Age`, so a copied cookie was a session until the key changed.
- **Loopback redirect URIs are matched on a parsed authority**
  (`rainier-oauth-server`): `http://127.0.0.1:1@other.example/callback` was
  taken for the loopback address on port 1, matched a client registered with
  `http://127.0.0.1/callback`, and the authorization code was redirected to
  `other.example`. The authority must now be exactly `127.0.0.1` or `[::1]`
  and, optionally, a numeric port.
- **A blank webhook secret verifies nothing** (`rainier-billing`): a
  `WebhookVerifier` given an empty secret checked signatures against a key of
  no bytes, which anybody can produce.
- **One-time codes count parallel guesses** (`rainier-auth`):
  `Challenges::consume` counts an attempt with the store's atomic increment
  before it looks at the answer, so a burst of guesses is no longer all the
  first attempt; only the request that removes a challenge consumes it; and a
  wrong answer no longer writes the challenge back, which could restore one
  just consumed. A wrong answer therefore no longer extends the expiry.
- **A confirmed password does not cross a login or an impersonation**
  (`rainier-auth`): `Impersonation::take` and `leave`, and
  `SessionGuard::login`, forget the session's password confirmation. A staff
  member who had confirmed their own password could otherwise pass
  `ConfirmPassword` as the person they impersonated.
- **Signed URLs sign the whole path** (`rainier-crypt`): `UrlSigner` cut a
  path at any `://` inside it, so a signature for
  `/go/https://x.example/verify` was a signature for `/verify`. Only a URL
  that starts with a scheme has its scheme and host removed. A `%` followed
  by a multi-byte character in a query no longer panics the verifier.
- **The memory cache sweeps expired keys as it grows** (`rainier-cache`):
  keys never read again, such as rate-limit counters per address, were kept
  forever, so a client varying the key could exhaust the process's memory.
- **Pagination offsets saturate** (`rainier-database`): a `page` near
  `u64::MAX` overflowed the offset multiplication.
- **Form keys nest at most 32 levels** (`rainier-http`): a urlencoded or
  multipart key of many thousands of `[]` built a tree as deep, by recursion,
  and overflowed the stack. That aborts the process, and any client could
  send it to any path. Past 32 levels the rest of the key is kept as one
  literal key.
- **A multipart boundary over 70 characters is refused** (`rainier-http`):
  the search for it cost its length at each byte of the body.
- **`server.trust_proxy` believes the last `X-Forwarded-For` address**
  (`rainier-server`): it took the first, which the client writes and an
  appending proxy passes through, so a request could name its own address.
  Behind more than one proxy, use `TrustProxies`.
- **The default throttle key is the address** (`rainier-middleware`):
  `ThrottleRequests` keyed a request carrying a bearer token by the token,
  unchecked, so a made-up token per request was a fresh allowance per
  request. Key by the authenticated caller with `keyed_by`.
- **`Min`, `Max`, `Size` and `Between` measure a `String` field's length**
  (`rainier-validation`): text that parsed as a number was measured as one,
  so `"1e9"` passed a twelve-character password minimum and a megabyte of
  zeros passed `Max(255)`. A field not ruled `String` still reads a form's
  `"18"` as eighteen. `Rule::check_among` takes the hint.
- **Sender and reply addresses are validated** (`rainier-mail`):
  `Message::validate` checked recipients only, and a `Reply-To` is written
  into the raw message as given, so a contact form's reply address carrying a
  line break added headers and replaced the body on SMTP, SES and Mailgun.
  `Address::is_valid` also refuses `,`, `;`, `<`, `>`, `"` and control
  characters, and `to_header` drops control characters.
- **Lookout does not keep a body it could not read as text**
  (`rainier-lookout`): a captured body that was JSON cut at the capture limit
  or malformed, a multipart form, or XML was stored as raw text, secrets
  included, because only parsed fields are redacted. It is now recorded as
  `{"unread": true, "bytes": n}`. A form whose "field name" is longer than
  128 bytes is treated the same way.
- **A browser's call duration is bounded** (`rainier-lookout`): a RUM report
  with a `duration` of centuries panicked the ingest route.
- **Multipart requests are CRLF-delimited and their names escaped**
  (`rainier-http-client`): `Http::multipart` wrote bare line feeds, with the
  file part's `Content-Type` folded into its `Content-Disposition`, and put
  field names and filenames inside the quotes as given, so an uploaded
  filename with a quote and a line break could add fields.
- **An unreadable expiry is expired** (`rainier-compat`): the league OAuth
  store read a token whose `expires_at` did not parse as never expiring, and
  a client whose `scopes` were not a JSON list as unrestricted. Only a NULL
  means never and any; a non-ASCII `aaguid` no longer panics the passkey
  reader.
- **Password attempts are counted before the password is checked**
  (`rainier-accounts`): login and the two-factor challenge looked at the
  count, checked the answer, and added to the count after a wrong one, so
  requests sent together were all under the limit. Each attempt is now
  counted first, atomically, and given back by a right answer.
  `POST /user/confirm-password` and `PUT /user/password` had no limit at all
  and now share one per user, at the login limit.
- **An unknown key id refetches the JWKS at most every thirty seconds**
  (`rainier-framework`): `Jwks::verify` fetched the issuer's keys for every
  token naming a key it did not hold, and the key id is the client's to
  invent, so each such request was a request to the issuer.
- **A failed MCP resource or prompt does not answer with the server's error**
  (`rainier-mcp`): `resources/read` and `prompts/get` returned a server
  error's message verbatim, where a tool has always hidden it.
- **A token lifetime out of range is ignored** (`rainier-sso`): an
  `expires_in` too large to add to the clock panicked the callback.

### Added

- **`ThrottleRequests::per_bearer_token(address_ceiling)`**
  (`rainier-middleware`): each bearer token gets its own allowance, under a
  ceiling per address of that many times the limit. For an API whose
  signed-in callers share addresses: since the default key became the
  address, they shared one allowance. The ceiling is what keeps a made-up
  token per request from being an allowance per request. A token is counted
  under its SHA-256.

- **A Redis client that recovers from a hung cluster node by itself**
  (`rainier-drivers`): `RedisSettings::command_deadline` bounds a whole call
  (the open, the client's retries, time queued behind a cluster slot refresh).
  `RedisClient::connect` now holds a `SharedRedis`: a call that outruns the
  deadline, fails on the connection, or on a cluster answers `CLUSTERDOWN` or
  `MASTERDOWN`, drops the connection, and the next call opens a fresh one with
  a fresh slot map. A connection less than a second old is kept, so a cluster
  that is really down is not redialled per request. `without_reconnect()`
  still opts out. Before this, a node that hung without closing its sockets
  left the cluster client's slot refresh waiting forever, and every command
  behind it, until the process restarted (identity, 2026-11-30).

- **Caches, by name, in Lookout and Longmire** (`rainier-cache`,
  `rainier-lookout`, `rainier-longmire`, `rainier-framework`): every cache a
  service has is now measured apart. A store's operations carry its declared
  name (`cache.name`) and the key's group (`cache.keyspace`, `session` in
  `session:abc`, never an identifier); `rainier_cache::inventory` lists every
  live cache — stores, `QueryCache` (`QueryCache::named`), `ModelCache`,
  and an application's own through `CacheGauge` — with its size, capacity
  and counters. Lookout counts **every** cache operation, in a unit of work
  or not, kept or not, and samples the inventory every 10 s, into the
  `cache_facet` and `cache_gauge` rollups; `GET /api/caches` (a reader route,
  and `lookout_caches` over MCP) answers each cache's hit rate, latency,
  errors, operations, key groups and entries. Longmire's
  `longmire.caches(query)` and `GET /caches` group every service's caches by
  service. `CacheOperation` gained the `name` and `keyspace` fields.

- **`Job::skip`** (`rainier-queue`): a job can say it no longer needs to
  run, and the worker acknowledges it without running it — asked before it
  runs or launches its Kubernetes pod, and again when a launched pod's Job
  ends without completing. That makes cancelling a launched Kubernetes job
  possible: record the cancel where `skip` reads it and delete the Job, and
  the queue acknowledges the entry instead of retrying it with a fresh pod.

- **Pod templates for Kubernetes jobs** (`rainier-queue`): a job's pod can
  now be anything a pod can be. `KubernetesJobSpec::with_pod_template` (or
  `from_template`) takes a whole `PodTemplateSpec` as JSON, and the
  dispatcher builds every Job's pod on it — volumes (image volumes, Secrets,
  ConfigMaps, PVCs), tolerations, affinity, security contexts, `envFrom`,
  extra resources, sidecars — overlaying only what it owns: the `job`
  container's args, its image when the template has none, the job's env,
  the resource quantities the spec gives, `restartPolicy: Never` and its
  labels. A dispatcher-wide default comes from
  `KubernetesDispatcher::with_pod_template` or the JSON file named by
  `RAINIER_K8S_POD_TEMPLATE` (read by `try_in_cluster`, which fails on a
  file it cannot parse rather than launching pods without their volumes).
  Typed builders for the per-job rest: `with_env`, `with_label`,
  `with_annotation`, `with_priority_class`, `with_active_deadline_seconds`.
  Empty resource quantities now mean "the template's". Before this a job
  could not mount anything but `/scratch`, so a pod that needed a model,
  credentials or a toleration could not run as a Kubernetes job at all.

- **Database connections in Lookout** (`rainier-orm`, `rainier-drivers`,
  `rainier-database`, `rainier-lookout`, `rainier-longmire`,
  `rainier-framework`): `GET {lookout}/api/database` answers each
  connection's pool across every process, and on MySQL/MariaDB the user's
  connections against its `MAX_USER_CONNECTIONS` (read from its own
  `SHOW GRANTS`) and the server's against `max_connections`, with a status.
  Readers may call it; Longmire reaches it as `Endpoint::Database`. The
  framework samples every connection every 15 s beside Lookout's writer
  (`db.pool.sample`, `PoolSampled`), from `Executor::pool_usage` /
  `Database::pool_usage`: the pool's own counts need no connection, and the
  server is asked on an idle connection only, never queued behind requests on
  a full pool. New rollup `database_facet`.

- **Longmire sees what Lookout's own dashboard shows** (`rainier-lookout`,
  `rainier-longmire`, `rainier-lookout-link`): `LOOKOUT_LONGMIRE_REACH=viewer`
  lets the link reach, besides the readers' routes, kept batches whole,
  entries by type, families, models, insights, one case and the case actions
  (`LINK_VIEWER_ROUTES`); `reader`, the default, keeps today's reach. Never
  clearing, the stream or the shell. Longmire gains `batches`, `entries`,
  `aggregates`, `series`, `models`, `insights` and `status` across the fleet,
  `read(source, Resource::…)` for one source, and `act_on_case`, each with a
  route. The link signs a request's body (`sign_request`/`verify_request`,
  the header's `body=`); a request without one signs as before, so older
  Lookouts still recognise every `GET`. `/api/status` says how far the link
  reaches. See `docs/longmire.md`, "How far the link reaches".
- **Fleet percentiles, exactly** (`rainier-lookout`, `rainier-longmire`):
  `GET /api/series/{type}?histograms=1` gives each point its bucket's
  histogram (`trends::series_with_histograms`), and Longmire's `series` adds
  them up per bucket and over the range, so the fleet's p50–p99 are those of
  every duration in every service, read as Lookout reads its own; its
  `forecast` is the fleet's own line.

- **Queue inspection in Lookout** (`rainier-queue`, `rainier-lookout`,
  `rainier-longmire`): `GET /api/queues` — each job queue's depth now and
  over the window, jobs running against the workers' slots (concurrency and
  utilisation, added across replicas), attempts by outcome and per minute,
  jobs pushed, wait and run percentiles, and a status that calls a queue with
  work waiting and nothing running stalled. A reader may call it; `/api/health`
  carries the totals; MCP has `lookout_queues`; Longmire's `queues` (and
  `GET /queues`) merges every service's. Fed by a new `queue_facet` rollup of
  every run and dispatch, and by `QueueSampled` (`queue.sample`), which a
  worker with the event bus now publishes for each queue on its depth
  interval — sampling no longer needs the `telemetry` feature or an observer.
  See `docs/lookout.md`, "Queues".

- **Request tagging** (`rainier-request-tagging`, new; `rainier-http-client`,
  `rainier-framework`): tag a request and follow it across services, on its
  own — no OpenTelemetry. `REQUEST_TAGGING_ENABLED` puts `Trace` outermost,
  and every call through the HTTP client then carries `traceparent` with a
  span id of its own. `REQUEST_TAGGING_HEADER` (`Trace::request_id_header`)
  lets a frontend start the trace with a UUID, echoed on the response.
  `rainier_http_client::telemetry::instrument` is public, for a transport of
  your own.
- **Lookout request tracing** (`rainier-lookout`): records, on each service's
  side, which call from another service a request answered and which calls it
  made, and serves it — `GET /api/traces` and `GET /api/traces/{trace}`, spans
  without their content, readable by a
  [reader](docs/lookout.md#readers-another-service) while it is on — so an
  operations console can pull every service's part and link a request across
  all of them. Lookouts never talk to one another; a sample decided from the
  trace id (`LOOKOUT_TRACE_SAMPLE_RATE`) keeps the same traces in every
  service. `LOOKOUT_REQUEST_TRACING` turns it, and request tagging, on.
- **Longmire** (`rainier-longmire`, new; the `longmire` feature): one view
  across many Lookouts. An application that can reach every service — an
  operations console — names the Lookouts and how to sign in to each, and
  Longmire asks all of them at once for their part of a request and links
  the parts into one tree, each service's work under the call that reached
  it, with the calls nobody answered listed apart. `trace` and `recent` in
  code, or `longmire::routes` behind a check of your own.
- **Longmire's fleet answers and service map** (`rainier-longmire`):
  `health`, `requests`, `rum_vitals`, `rum_errors` and `cases` across every
  source in one answer, each row naming its service; `one` for a single
  source; and `map`, who calls whom, with calls a minute, error rate and p95
  per edge, from a new Lookout rollup, `call_facet` (every outbound call by
  host and status class, kept or not). Routes for each.
- **Longmire's link** (`rainier-lookout-link`, new; `LOOKOUT_LONGMIRE_KEYS`,
  `Longmire::link`): Lookout recognises Longmire's requests by a shared key —
  signed, fresh, never replayed — and seals its answers to them (AES-256-GCM),
  so nothing else can read a Lookout this way and nothing on the network
  learns what it said. Anything else gets Lookout's 404.
- **Lookout service health** (`rainier-lookout`, `rainier-framework`): four
  read-only endpoints under the dashboard's path, answered from rollups that
  count every request, job run and accepted RUM page report, kept or not —
  `GET /api/health` (request count and rate, 5xx and 4xx, error rate,
  p50/p95/p99, Apdex against `apdex_t_ms`, failed jobs, exceptions, open and
  new cases, an `ok`/`degraded`/`failing`/`idle` status, a series, and the
  busiest, slowest and failing routes), `GET /api/requests` (grouped by any of
  route, method and status class, filtered, ordered), `GET /api/rum/vitals`
  (p75 LCP, INP, CLS, TTFB, FCP and load, script errors and long tasks by
  page, browser, system, device, connection or country) and
  `GET /api/rum/errors` (script errors by message, file and line). `since` and
  `until` take relative times (`1h`, `7d`). The rollups are four new
  aggregate-only entry types — `request_facet`, `job_facet`, `rum_view`,
  `rum_error` — kept by every store with no migration; the RUM ones are
  bounded per replica and hour, everything past a cap filed under `other`.
  `LOOKOUT_RUM_COUNTRY_HEADER` (`cf-ipcountry`) names the header the country
  comes from. `rum.js` now marks a page view's settled vitals once, when the
  page is first hidden. MCP gains `lookout_health`, `lookout_requests`,
  `lookout_rum_vitals` and `lookout_rum_errors`. See
  `docs/lookout.md#service-health`.

- **Lookout readers** (`rainier-lookout`, `rainier-framework`):
  `Rainier::with_lookout_readers_where_async(|request| …)` lets another
  service — a service token, say — `GET` the health API, `/api/aggregates`,
  `/api/series`, `/api/cases` and `/api/status`, and nothing else; refused, it
  gets the same 404 as anyone. Off unless registered. `LookoutGate::with_readers`
  and `READER_ROUTES` are the same in code. See
  `docs/lookout.md#readers-another-service`.

- **A Redis relay** (`rainier-broadcast`, `rainier-framework`): `RedisRelay`
  reads back what `RedisBroadcaster` publishes, and `relay::spawn_redis`
  hands each message to any sink — `relay::spawn_redis_into` with a
  `SocketFanOut` for a `rainier-websocket` `Rooms`, or
  `PusherServer::deliver_published`. Every replica publishes and every
  replica relays into its own sockets, so `Rooms` work behind a load
  balancer with Redis as well as Kafka. `SocketFanOut::deliver_published`
  takes a message as published; `SocketFanOut::shaping` sets the text a
  socket is sent. The relay module is now built with `redis` as well as
  `kafka`. Publishers and relays belong on one Redis node.

- **MCP read-only clients** (`rainier-mcp`, `rainier-framework`):
  `MCP_READ_ONLY_CLIENTS=name=token,...` lets in named clients that are shown,
  and may call, only the tools marked `read_only()` — with Lookout, everything
  but `lookout_update_case` — and are logged by name on every call
  (`rainier_mcp::access`). Each has its own token, so one is taken away
  without touching the others. Handlers see the caller through
  `Call::client()` / `Call::access()`; `McpGate::read_only_client`,
  `McpGate::admit` and `McpServer::handle_as` are the same in code. A name or
  token given twice, or a read-only token that is also in `MCP_TOKENS`, fails
  the boot. See `docs/mcp.md#read-only-clients`.

- **MCP** (`rainier-mcp`, `rainier-framework`): a Model Context Protocol
  server served from the application's own router — tools, resources and
  prompts declared with `Rainier::with_mcp`, over stateless Streamable HTTP at
  `MCP_PATH` (`/_mcp`). Behind the `mcp` feature and `MCP_ENABLED`; open in the
  local environment, otherwise a bearer token from `MCP_TOKENS` or the
  application's `with_mcp_access` check, and the router's own 404 for anyone
  else. See `docs/mcp.md`.
- **Lookout over MCP** (`rainier-lookout`): with both on, Lookout's tools
  (`lookout_batches`, `lookout_batch`, `lookout_aggregates`, `lookout_cases`
  and the rest) and four prompts (`lookout_health`, `lookout_triage`,
  `lookout_slow_route`, `lookout_investigate_case`) join the server, running
  the JSON API's own code. The dashboard has an **MCP** page saying how to
  connect, and an assistant's reads are not recorded.

- **`public/` files stream, and answer ranges** (`rainier-framework`):
  `PublicFiles` read every file whole into memory before sending it, so a
  process serving a large download held all of it at once, per request. Files
  over `public::IN_MEMORY_LIMIT` (1 MiB) now stream from disk with their
  `Content-Length`; smaller ones stay in memory so compression still applies. A
  single `Range: bytes=…` is answered `206` (`416` past the end, `If-Range`
  honoured), and `Accept-Ranges` says `bytes` rather than `none`.
- **`Database::guarding_lost_transactions`** (`rainier-database`): on
  multi-primary Galera, a transaction aborted by a conflicting writeset from
  another node was not always reported to the client, and the rest of its work
  committed statement by statement in autocommit. The guard (MariaDB only, off
  by default) refuses those writes and reports the loss as a conflict, so
  `transaction_retrying` runs the work again. See `docs/database.md`.
- **MariaDB `1020` is a conflict** (`rainier-database`): `Record has changed
  since last read`, raised under `innodb_snapshot_isolation`, is now retried by
  `transaction_retrying` like a deadlock.

- **Abandoned requests** (`rainier-http`, `rainier-routing`,
  `rainier-middleware`, `rainier-server`): each route declares what happens to
  its work when the client hangs up or a `Timeout` gives up on it.
  `OnAbandon::Finish` runs it to the end in a task of its own and discards the
  response; `OnAbandon::Cancel` stops it at its next `await`. Declare it with
  `.when_abandoned(AbandonPolicy::…)` on a route or a `GroupAttributes`, or
  with `ResourceController::when_abandoned` per action. A handler can read
  `request.abandonment()` to stop early on its own terms. The new page is
  `docs/abandoned-requests.md`.

- **`ErrorKind::name`** (`rainier-support`): the stable `error.type` string
  for a kind — `"not_found"`, `"internal"`, … — always available, where
  `telemetry::kind_name` needed the `telemetry` feature (it now calls this).
  The thirteen private copies of that table across the event crates are gone.

- **The event bus** (`rainier-events`): everything the framework does is now
  published as a typed event, and anything — your code, Lookout — subscribes
  to what it wants. `Dispatcher::publish` / `publish_with` are fire and
  forget: with nobody subscribed one atomic load (about 5 ns), otherwise one
  lock-free push per subscriber (about 120 ns) — never an `await`, a lock, a
  syscall, or a dropped event. **Every subscriber runs on a thread of its
  own** (`subscriber(..).threads(n)` spreads one over several, a unit of
  work's events always on the same one), so a slow or failing subscriber
  never touches the code that published. Declarative subscriptions:
  `events.on::<E>().when(..).run(..)` / `.run_sync(..)`,
  `events.subscriber("name").on(..).on_activity(..).start()`, `on_any`. The
  publisher's **`Context`** travels with every event: the unit of work
  (`Unit`: request, job attempt, command, scheduled task — id, trace id,
  `traceparent`), the enclosing `Operation`, the time; `UnitCompleted` is
  published once a unit and every event of it have been delivered. Every
  framework event is also an **`Activity`** (its span's name and
  OpenTelemetry fields, duration, failure, code trace) for subscribers that
  want everything; `code_trace::request_code_traces` asks publishers for a
  backtrace of operations slower than a threshold. The process-wide bus:
  `install`, `bus`, `with_bus`, `set_default` (tests), `settled()` (tests).
  See [events](docs/events.md#the-bus).
- **Typed events for everything the framework does**, published with or
  without the `telemetry` feature: `RequestHandled` (`rainier-server`),
  `QueryExecuted` (`rainier-database`; the SQL is sanitised on the
  subscriber's side, not the request's), `CacheOperation`, `StorageOperation`,
  `SessionOperation`, `HttpClientRequestSent`, `JobQueued` and `JobRan`
  (`rainier-queue`), `CommandRan`, `ScheduledTaskRan`, `MailSent`,
  `NotificationSent`, `ViewRendered`, `AuthAttempted`, `BroadcastSent`,
  `WebSocketConnected`, `WebSocketMessageHandled`, and `LogWritten` from the
  new `rainier-events` `log-layer` feature. The server, worker, console and
  scheduler open a unit of work for each request, attempt, command and task;
  a job carries its request's trace, so a request, the job it queued and the
  job that job queued share one trace.
- **`on_model`** (`rainier-database`): `events.on_model::<User>().key(42)
  .actions(&[ModelAction::Updated]).run(..)` — a declarative subscription to
  one model's, or one row's, `ModelChanged`.
- **`ingest.threads`** (`rainier-lookout`): how many threads Lookout's bus
  subscriber records on (default a quarter of the cores, one to four).
- **`ModelChanged`** (`rainier-database`): one event on the bus for every
  committed write, of every model — through a repository with or without
  `with_events`, a bulk `update_matching` / `delete_matching`, a counter
  increment or `rainier_orm::repo` — carrying the model's name and type path,
  the table, the action (`ModelAction`: created, updated, upserted, deleted)
  and the keys when the write named them. Boot forwards every distinct
  connection's writes (`Database::dispatch_changes_to`); it is announced once
  the write commits, never on rollback, on the task that wrote, and built only
  when something listens. A failing listener is logged and cannot fail the
  write. `RowChange` gains `entity`, the type the write was built for. See
  [models](docs/models.md#every-write-modelchanged).
- **The Models page** (`rainier-lookout`): every model written in the range,
  with its writes per action, and for one model its recorded changes — each
  linked to the request or job that made it and to that trace. Lookout's model
  watcher now records `ModelChanged` from the bus (it heard nothing before),
  model changes are counted in the aggregates, and `GET /api/models` and
  `GET /api/models/{model}` serve the page; `Store::model_changes` is the store
  query, with a default every store inherits. See
  [Lookout](docs/lookout.md#model-changes).

- **`defer`** (`rainier-framework`): run work in the background of a request
  without the response waiting on it, like Laravel's `defer()`. The task
  carries the request's span (and so its trace id) and facade application;
  an `Err` is logged at `warn` and a panic at `error`, by name; and
  `deferred_tasks_total` / `deferred_task_duration_seconds` are recorded per
  name and outcome when a `Metrics` registry is bound. `serve` and
  `queue:work` wait for in-flight deferred work on shutdown, up to
  `DEFER_SHUTDOWN_TIMEOUT` (10 s). Past `DEFER_MAX_IN_FLIGHT` (1024) new work
  is shed and counted rather than piling up behind a slow dependency;
  `DEFER_TIMEOUT` cancels a task that runs too long. Works without an
  application, and `deferred::settle()` waits for it in tests. See
  [deferred work](docs/deferred.md).
- **`QueryCache`** (`rainier-framework`): a process-local cache of computed
  results — a lookup table, an aggregate, a small set of ids — invalidated by
  writes to the tables they were read from, on every replica. Entries are
  stamped with each table's generation before the load reads; a builder or
  `repo` write advances the generation before it returns, here and through a
  shared counter the other processes read back within a second. `watching`
  names the tables at boot, so a process that never serves the read still
  announces its writes. Bounded, single-flight per key, never fails a read. See
  [cache](docs/cache.md#computed-results-querycache).
- **Idle backoff for workers** (`rainier-queue`, `rainier-framework`):
  `WorkerOptions::idle_backoff(max)` and `queue:work --max-sleep=N` double
  the sleep after each empty poll in a row, up to `max`, and reset on the
  first job. Against a database-backed queue every poll is a query; a quiet
  worker no longer runs one a second forever. Off by default, because it lets
  a job that arrives after a quiet spell wait up to `max` to start.
- **Transactions** (`rainier-database`, `rainier-drivers`):
  `Database::transaction(|tx| …)` commits on `Ok` and rolls back on `Err` or a
  panic; `tx` is an ordinary handle, so repositories and `repo::` run inside.
  Change notifications are held until the commit and dropped on rollback, so
  `ModelCache` and `QueryCache` never act on a write that was undone. Nested
  calls join the outer transaction. `transaction_retrying(n, …)` re-runs on a
  deadlock, serialization failure or Galera certification conflict. Backends
  opt in through `Connection::begin` (`bind_executor!(T, begin = f)`); the
  sea-orm executor does, through `SeaOrmExecutor::begin` and
  `SeaOrmTransaction`. See [database](docs/database.md#transactions).
- **`vec_distance_euclidean`** (`rainier-database`): Euclidean distance —
  `VEC_DISTANCE_EUCLIDEAN` on MariaDB, `<->` on pgvector, `vec_distance_l2` on
  sqlite-vec — the distance a MariaDB vector index uses unless declared
  otherwise. A cosine query against such an index scans every row without
  saying so; the docs now say which to use.
- **`words(columns, terms)`** (`rainier-database`): a word search a `FULLTEXT`
  index answers — `MATCH … AGAINST (… IN BOOLEAN MODE)` on MySQL and MariaDB,
  each term required and prefix-matched, operators stripped from what was typed;
  a `contains` per term elsewhere. See
  [repositories](docs/repositories.md#expressions).
- **`Cache::touch`** (`rainier-cache`): move a key's expiry without rewriting it.
  One `PEXPIRE` on Redis, in place in memory, forwarded by the prefixed and
  traced wrappers; other stores read and rewrite.
- **`test_after_idle`** on `PoolConfig` and in a connection's `pool` declaration
  (`rainier-orm`, `rainier-database`, `rainier-drivers`): the pre-acquire ping
  runs only for a connection idle at least this long. Default one second;
  `0` pings every acquire, as `PoolConfig::serverless()` does.

### Changed

- **`rainier-telemetry` is now `rainier-otel`, and only OpenTelemetry**
  (real span ids, the OTLP exporter behind `otlp`) and the log line format.
  W3C trace context moved to the new `rainier-request-tagging`:
  `rainier_telemetry::{Trace, TraceContext, TraceState, propagation}` are now
  `rainier_request_tagging::…` (`rainier_framework::request_tagging`; `Trace`
  stays in the prelude), and `propagation::adopt` is `rainier_otel::adopt`.
  `rainier_framework::telemetry` is `rainier_framework::otel`.
- **A client hanging up no longer cancels the handler** (`rainier-server`).
  The server now runs each request's work in a task of its own. The default
  policy finishes the work when the client hangs up, and still cancels it at
  a timeout. Before, hyper dropped the handler at whichever `await` it was on,
  which could leave the first of two writes behind. It also made the database
  driver discard a connection whose query had been cut off mid-flight. For
  the old behaviour, declare `.when_abandoned(AbandonPolicy::cancel())`; a
  route cancelled that way answers `499`, which is not reported as an error.
  `Timeout` marks the request `TimedOut` before it drops the work, and it
  honours a route-level finish policy.

- **Lookout records from the event bus**, not a `tracing` layer:
  `Lookout::subscribe(&events)` replaces `Lookout::layer` and
  `Lookout::listen`. The request thread's share of recording a request of
  twenty queries and three cache calls fell from about 59 µs to about 5 µs;
  the rest happens on Lookout's own threads. Batches, trace correlation,
  sampling, scope rules, aggregates and the dashboard are as before; the
  batch id is the unit of work's id. The framework's `lookout` feature no
  longer turns on any crate's `telemetry` feature — that is OpenTelemetry,
  and Lookout does not need it. See [lookout](docs/lookout.md).
- **Published, not dispatched** — listeners run after the raising code has
  moved on, each subscriber on its own thread; a failing one is logged and
  reported and never returned to the raiser. Tests that read what such a
  listener recorded need `events.settled().await` first: `ModelChanged`;
  `Created<M>`, `Updated<M>`, `Deleted<M>` (a failing listener no longer
  fails the write's caller); `MessageSent`; `JobProcessing`, `JobProcessed`,
  `JobReleased`, `JobFailed`; the accounts events. The hooks that can veto —
  `Creating<M>`, `Updating<M>`, `Deleting<M>`, `MessageSending` — are still
  dispatched and awaited. `listen_queued` stays an inline listener, so a
  `dispatch` still returns its queue write's error. See
  [hooks and events](docs/events.md#hooks-and-events-the-two-ideas).
- `rainier-cache` / `rainier-filesystem`: the store and disk wrappers that
  publish their events are applied always; only their spans need
  `telemetry`.
- **`Dispatcher::has_listeners` counts wildcard listeners** (`rainier-events`):
  a wildcard listener hears every event, and leaving it out skipped the
  events it registered for. A repository built `with_events` therefore builds
  and dispatches its typed hooks whenever any wildcard listener is
  registered — Lookout's model watcher registers one.
  `has_typed_listeners` is the old question.
- **A job is in the trace that queued it, whatever the driver**
  (`rainier-queue`): `queue.process` records `trace_id`, so log lines and
  Lookout put a request, its job and that job's job in one trace; a job
  queued with no trace starts one that what it queues joins. The database
  driver keeps the `traceparent` in a new column — **run
  `rainier_queue_0003_jobs_traceparent` before deploying** (it comes with
  `DatabaseQueue::migrations()`). `JobRow` gains `traceparent`.

- **Idle WebSocket connections use less memory** (`rainier-server`): an
  upgraded connection starts with a 4 KiB read buffer instead of tungstenite's
  128 KiB, and the buffer grows when a larger frame arrives. See
  [websockets](docs/websockets.md#memory-per-connection).
- **sqlx no longer logs every statement at INFO** (`rainier-drivers`): the
  sea-orm executor sets sqlx's statement logging to `DEBUG`. At
  `RUST_LOG=info` an application wrote a log line per SQL statement under
  `sqlx::query` — duplicating Rainier's `db.query` spans, and once a second
  forever for a worker polling a database queue. `RUST_LOG=sqlx::query=debug`
  brings them back; sqlx's slow-statement warning is unchanged.
- **A query no longer pays a ping** (`rainier-drivers`): with the new
  `test_after_idle` default, a connection used within the last second is handed
  out without one, halving the round trips of a plain read. A plain `SELECT`
  that draws a connection the server has closed is retried on another, up to the
  pool's size, so a database restart is ridden through even when every pooled
  connection died together. Writes are never retried.
- **An unchanged session is touched once an interval, not every request**
  (`rainier-session`): `StartSession` skips the touch for a session it extended
  within a hundredth of the lifetime (at most a minute); the cookie is still
  renewed every response. `touch_every_request()` restores the old behaviour.
  The cache session store now touches with `Cache::touch` — one `PEXPIRE` instead
  of a read and a rewrite, and a logged-out session can no longer be put back by
  it.
- **Routing is indexed** (`rainier-routing`): routes are found through a trie of
  their leading literal segments instead of trying every route in turn, and a
  path is split once per request rather than once per route. Declaration order
  still decides the match. Against a 238-route table, dispatch went from 10–20 µs
  to about 1 µs.
- **Accepted connections set `TCP_NODELAY`** (`rainier-server`), so a response
  written in more than one piece is not held back by Nagle's algorithm.

- **Dependencies are current** (2026-11-18): `jsonwebtoken` 12, `rsa` 0.10 on
  the same `digest` 0.11 generation as `sha2` and `hmac` (so `rainier-crypt`,
  `rainier-mfa` and `rainier-oauth-server` hash with the workspace `sha2`
  rather than rsa's own), and `kube` 5.1 with `k8s-openapi` 0.29 under
  `rainier-queue`'s `kubernetes` feature. Every other dependency is at its
  newest compatible release.
- **A Lookout session is the browser's** (`rainier-lookout`,
  `rainier-framework`), breaking: one tab, renewed after 30 minutes without
  the visitor doing anything — measured from their activity, not only from a
  reload, so a tab left open is not one session for days. An application no
  longer defines what a session is: `Rainier::with_lookout_sessions` and
  `Lookout::sessions_with` are gone, and so is the `lookout-session` metric.
  It labels the session instead, with **`Lookout::describe_session(batch,
  name, value)`** or **`rainier_framework::lookout::describe_session(name,
  value)`** — `("profile", "ada")` — from where the request already knows:
  the request is tagged `profile:ada`, and the label rides back to the
  browser signed (`lookout-context`), so the page views, API calls and
  replays the session reports are tagged too. A browser cannot label itself.

### Fixed

- **A deleted Kubernetes Job was watched until the worker's timeout**
  (`rainier-queue`): the terminal condition answered "not yet" for a Job
  that no longer exists, so a Job removed by a cancel or by hand held its
  worker slot, and kept renewing its reservation, for as long as the job's
  timeout allowed. A deleted Job now ends the watch at once — a failure,
  unless `Job::skip` says the job no longer needs to run.

- **A job longer than its reservation ran twice** (`rainier-queue`): the
  Redis driver has implemented `Queue::renew` since August, but the worker
  never called it, so `XAUTOCLAIM` handed any job running past the
  reservation (90 s) to the next worker while it was still running — and a
  Kubernetes job got a second pod, the redelivery being a new attempt with a
  new pod name. The worker now renews a running job's reservation every
  `WorkerOptions::renew_every` (default 30 s; `None` turns it off).

- **Longmire's service map read nothing**: Lookout's aggregates endpoint
  refused the rollup types (`call_facet`, `request_facet`, …) and relative
  times. It now serves the rollups, and Longmire asks it in exact times.
- **`rainier-mfa` with only `passkeys`** compiles: it asked for `rsa` without
  the `pkcs1v15` feature its RS256 check uses, and built only when another
  crate in the graph happened to turn that on.

- **Session replay** (`rainier-lookout`): each recorded piece starts at the
  page's size, not one event later — the recorder split a snapshot's two
  events into two pieces and dropped the first, so most pieces had no size.
  The player plays a session's pieces back to back, a second apart, instead
  of across the hours between them, and draws a white, outlined pointer that
  shows on a dark page; rrweb's own is black.

### Added

- **Request percentiles on Lookout's dashboard** (`rainier-lookout`): the
  main Requests chart draws p90, p95 and p99 per bucket beside the average
  request time.
- **`repo::insert_many`** (`rainier-orm`): many rows of one entity in one
  `INSERT … VALUES (…), (…)`, chunked under the placeholder cap and reported
  as a write. An empty slice writes nothing. An auto-increment key stays the
  database's, and a shard key is not minted — a row that needs one still goes
  through `repo::insert`.
- **`SharedRedis::query_pipeline`** (`rainier-drivers`): run several commands
  on one connection and decode the replies together. On a cluster they have
  to share a hash slot; a second slot is an error rather than a split.

- **Lookout percentiles over the whole range** (`rainier-lookout`): every
  aggregate bucket keeps a duration histogram, four slots per doubling, so
  `/api/aggregates` returns `p50_us`, `p90_us`, `p95_us` and `p99_us` per key
  over every occurrence in the range, to within about 9%. The database store
  keeps the slots in a new `lookout_aggregate_histograms` table (migration
  `rainier_lookout_0007_aggregate_histograms`), incremented atomically like
  the counts; the memory and cache stores keep them in the aggregate.
- **Lookout's Slow page filters by type.** The list mixes queries, outgoing
  calls and the rest of what ran slow; a Type menu shows one kind on its own.
- **Lookout Requests and Jobs pages**: one page each, grouped by route and by
  job class, with totals and p50/p90/p95/p99 over everything at the top, the
  same figures per route or job class in the table, and the latest batches
  below. They replace the separate "Jobs (timing)" page and the Requests and
  Jobs batch tabs in the navigation; the filtered batch list is a link away.
- **Lookout streams "Live"** (`rainier-lookout`): with the switch on, new
  batches arrive as server-sent events from `/api/stream` about a second after
  they are stored — on any replica, since one task per process tails the
  store for every viewer and runs only while someone watches — and pages update
  on them instead of re-asking every few seconds. The switch is remembered per
  browser, so a viewer who left it on is subscribed again on their next visit.
  `LOOKOUT_STREAM=false` falls back to polling, as does a browser whose stream
  cannot connect.

  The stream also sends a **`pulse`**: the newest request, exception and job
  count buckets, at every rolled-up period, whenever they move (at most every
  two seconds). The first version announced only kept batches, so on a
  healthy service — where nearly every request is counted and not kept — the
  dashboard's totals stood still while the stream was connected. The
  dashboard now folds each pulse into its totals and charts in place, and
  every page that shows data (cases, issues, timing, status) refreshes on the
  news it shows, plus once a minute. The writer stores its counts every 2
  seconds instead of 10, and only when something was counted.
- **The dashboard names what it shows** (`rainier-lookout`): a request's
  page says Request and lives at `/requests/<id>` — likewise jobs, commands,
  tasks, page views and API calls — instead of calling everything a batch,
  which is the storage word. `/batches/<id>` still opens any of them.
- **Pairing, sessions and whole-page replay** (`rainier-lookout`,
  `rainier-framework`):
  - A request from a listed frontend that would be dropped is held for
    `LOOKOUT_RUM_HOLD_SECONDS` (120) in the store; a browser report about it
    keeps it, tagged `rum:paired` and uncounted the second time, so an API
    call's page links to its server request and the two times compare. New
    `Store::hold`, `release` and `store_uncounted`, implemented by the memory
    and cache stores.
  - Sessions: every page view, API call, paired request and replay carries
    `session:<id>`, and **Browser → Sessions** lays a session out as one
    timeline with a stitched replay. (Since changed: a session is always the
    browser's; see above.) The user is attributed by a signed `lookout-user`
    id.
  - `LOOKOUT_RUM_REPLAY_MODE=always` records whole page views, uploading each
    stretch as it closes; page views and sessions show their replay.
- **Page views, apart from API calls** (`rainier-lookout`): with RUM on,
  the browser script also reports what the page itself did — its load,
  vitals, route changes inside a single-page app, script errors and long
  tasks — as a new `page` batch kind (tag `rum:page`), listed under
  **Browser → Page views**, separate from the API calls it made (`browser`,
  tag `rum:api`, summaries now `api …`) under **Browser → API calls**. Both
  carry `pageview:<id>`, so a page view lists its calls and a call links to
  its page view. A frontend on another origin proves its page talked to the
  API with a token from one of its responses.
- **Session replay** (`rainier-lookout`), off by default:
  `LOOKOUT_RUM_REPLAY=true` lets a page record itself with rrweb, masked in
  the browser — text as asterisks, no inputs, media as blank boxes,
  `data-lookout-block` left out — keeping the last ~30 seconds in memory and
  uploading only when an API request fails or is slow or the page throws.
  Consent is required by default (`LookoutRum.allowReplay()`), pages can be
  excluded (`LOOKOUT_RUM_REPLAY_EXCEPT`), and a recording is gzipped and
  capped (`LOOKOUT_RUM_REPLAY_MAX_BYTES`). The dashboard plays it back on the
  request's page; its CSP now allows inline styles, which the replayed page
  needs, while still loading nothing from other hosts.
- **Browser reports know the server's side** (`rainier-lookout`): responses'
  `Server-Timing` carries the server's own time (`dur`) and the route
  (`lookout-route`), so a report splits the wait and links to its route even
  when the request's own batch was not kept.
- **Who and what made a request, and how its browser saw it** (`rainier-lookout`,
  `rainier-framework`), each off by default:
  - `LOOKOUT_CAPTURE_USER`: the application describes the user with
    `lookout::describe_user(LookoutUser::new(id).name(..).email(..).with(..))`
    where it authenticates; the request's page shows a **User** card.
  - `LOOKOUT_CAPTURE_CLIENT`: the client's address (its network, unless
    `LOOKOUT_CAPTURE_CLIENT_IP=full`), browser, system and device from the
    user agent and client hints, origin, page and language — from headers,
    parsed on the writer, with no frontend changes.
  - `LOOKOUT_RUM`: real user monitoring for a frontend on another origin.
    Responses carry a signed `Server-Timing` token and `Timing-Allow-Origin`
    for `LOOKOUT_RUM_ORIGINS`; the page loads `{path}/rum.js` from the API and
    beacons each request's phases, device, connection and page vitals to
    `{path}/rum`, which stores them as a new `browser` batch kind on the
    request's trace. Reports are accepted only from listed origins, bounded,
    rate-limited, and only for requests this application signed.
- **Lookout's duration chart is a distribution curve** (`rainier-lookout`): an
  issue page's bar histogram is now a smooth density over a log time axis
  with the percentiles marked, drawn from every occurrence in the range —
  `/api/series` returns the range's merged `histogram` — instead of from the
  stored occurrences, which in production are mostly the slow ones.
- **`docs/_sidebar.json`**: the website's table of contents, kept with the
  docs it orders, and a test (`docs_sidebar.rs`) that every page is in it
  once and every entry is a page. rainierframework.io builds its docs from
  `docs/` on `main`; `AGENTS.md` says what that means for a change.
- **Lookout keeps request and response bodies, redacted** (`rainier-lookout`):
  `LOOKOUT_CAPTURE_REQUEST_BODY` and `LOOKOUT_CAPTURE_RESPONSE_BODY` keep
  every kept request's bodies (up to `LOOKOUT_CAPTURE_MAX_BODY_BYTES`, 64
  KiB), shown under **Payload** on the batch page with the request headers.
  `LOOKOUT_CAPTURE_BODIES_EXCEPT` names routes (globs over the route name or
  pattern) whose bodies are never kept — private messages, identity
  documents — whatever else is on.
  The request holds a slice of its own buffer; parsing and redaction happen on
  the writer, for kept batches only.
- **Redaction hides more, and can be told what to hide** (`rainier-lookout`,
  `rainier-orm`, `rainier-validation`, `rainier-support`): a field is hidden
  when its name contains `password`, `secret`, `token`, `signature` and the
  like (`redaction.field_patterns`), and when the application marks it —
  `#[orm(sensitive)]` on a model field, `FormRequest::sensitive()`, or
  `rainier_support::sensitive::mark`. Any other value that looks like a key or
  token (long, one word, a key's alphabet, high entropy) is starred out the
  same way every time, keeping its first four characters and length
  (`LOOKOUT_MASK_SECRETS`, on by default).
- **Independent queries at once** (`rainier-database`, in the prelude):
  `concurrently!(a, b, …)` runs a handful of queries at the same time, each on
  its own pooled connection, and returns their values in order or the first
  error; `all_concurrently(iter)` does a list, at most four at a time, in order
  (`all_concurrently_limited(n, iter)` to choose). Against MariaDB, four
  `SLEEP(0.2)` statements take 221 ms this way rather than 820 ms. See
  `docs/database.md`, "Independent queries at once".
- **Percentiles for each route and job class on its own page**
  (`rainier-lookout`): p50, p90, p95 and p99 over every run in the range, and
  p90, p95 and p99 over time beside the average. `/api/series/{type}` carries
  `percentiles` over the whole range. The page used to work out p50, p95
  and p99 from the stored runs, which in production are mostly the slow ones.
- **Percentiles over time** (`rainier-lookout`): each point of
  `/api/series/{type}` carries `p50_us`, `p90_us`, `p95_us` and `p99_us` from
  its bucket's histogram (across every key in it), and the Requests and Jobs
  time charts draw p90, p95 and p99 beside the average.
- **Short, stable ids for every family** (`rainier-lookout`): `family_id`,
  sixteen hex digits, on aggregate rows and in the dashboard's URLs
  (`/issues/query/107acb4d18704a6e` rather than the SQL), and
  `GET /api/families/{type}/{id}` to turn one back into its key. Links of the
  earlier `?key=` form still open.
- **`Store::store_counting`** (`rainier-lookout`): stores the kept batches
  and adds the aggregates of the ones only counted. The built-in stores
  implement it; the default, for a store of your own, drops the counted ones.
- **`with_lookout_viewers_where_async`** (`rainier-framework`): a Lookout
  viewer predicate that can await — for an application whose administrators
  are a group in a table rather than a claim on the request.

- `Upsert::maximum` and `UpsertAction::Maximum` (`rainier-orm`): on a
  conflict, keep the larger of the stored and the inserted value.
- **Lookout drills in, forecasts and keeps cases** (`rainier-lookout`).
  - Every dashboard row opens its own page — one route, query, job, exception
    or outgoing call — with its series over time, a forecast, p50/p95/p99, a
    duration histogram and every occurrence linking to its trace; before, a
    click went to the whole category.
  - The dashboard shows throughput, request, error and job metrics with
    graphs; a Jobs page compares every job's runs, averages, maxima and total
    time; every table sorts, filters and fits a phone; a search box looks
    through batches, entries and cases.
  - **Insights**: what is new, rising, falling, slower or faster than the
    previous window, and where each type is heading, with thresholds from
    `LOOKOUT_INSIGHTS_*` that a viewer can change.
  - **Cases**: each exception fingerprint is a case with a severity that
    escalates with occurrences, affected users and regressions, the routes,
    jobs and users it touched, and links to every trace. A case can be
    resolved, reopened or ignored; one that recurs after being resolved
    reopens as a regression. The database store adds migration
    `rainier_lookout_0005_cases`.
  - **Code traces**: an exception's application frames, and for a slow query,
    cache call or outgoing request the code it was called from
    (`LOOKOUT_CAPTURE_CODE_TRACES`, on).
  - API: `GET /api/series/{type}`, `GET /api/insights`, `GET`/`POST
    /api/cases…`, and `key`/`q` on the entries and `q` on the batches lists.
- `Rainier::with_lookout_viewers_where`: let a predicate over the
  authenticated user **and the request** decide who sees Lookout, for an
  application whose roles live in the session or a header rather than on the
  user value. The guard still authenticates first.
- **Lookout, the diagnostics suite** (`rainier-lookout`, `rainier-framework`
  feature `lookout`, mirrored by `rainier`). Every request, job, console
  command and scheduled task is recorded as a batch of the queries, cache
  calls, outbound requests, jobs, mail, events, logs and failures it caused,
  with slow-entry thresholds, N+1 detection, per-route/guard/user scope and
  per-watcher sampling, and browsed at `/_lookout`. See `docs/lookout.md`.
  - **Wired in at boot** from `LOOKOUT_*` (an invalid value fails the boot),
    adjusted with `Rainier::with_lookout(|config| …)`: the recorder's
    `tracing` layer joins the framework's subscriber, its middleware sits just
    inside `Trace`, it listens on the event bus, reads the guard and user from
    the `Authenticated` marker on the response, and its background writer
    starts after boot; `Lookout` and `Arc<dyn Store>` are bound in the
    container. Disabled, nothing is bound or mounted.
  - **Storage**: in memory, Lookout's own tables on any connection
    (`rainier_framework::lookout::migrations()`, opt-in like the queue's), or a
    ring buffer in any cache store.
  - **The dashboard** is mounted outside every middleware group, open in
    `local` and elsewhere behind the dashboard guard plus a `viewLookout`
    ability on the application's `Gate` (`Rainier::with_lookout_viewers::<U>()`);
    anyone else gets the router's own 404.
  - **`lookout:prune`, `lookout:clear`, `lookout:status`** in
    `rainier_framework::console`; `lookout::flush` and `lookout::shutdown` for
    the process's last batches.
  - **The feature** turns on every component's spans without the OTLP
    exporter; `cargo rainier features` maps `LOOKOUT_ENABLED=true` to it.
  - **`RUST_LOG` is now a per-layer filter** on the framework's log lines and
    exporter (`TelemetrySettings::subscriber`, `install_logging_with`,
    `install_with`), so a layer beside them sees spans the log filter drops.
    The log output is unchanged.
  - Example: `cargo run -p rainier-framework --example lookout --features lookout`.
- **Every failure on the event bus** (`rainier-events`, `rainier-http`,
  `rainier-server`, `rainier-queue`, `rainier-console`, `rainier-scheduler`,
  `rainier-framework`, and the crates that swallow failures). The framework no
  longer decides which failures matter: everything it would otherwise swallow
  — beyond a `tracing` line — is published as a typed event, and the
  application subscribes to what it cares about. See
  `docs/errors.md#reporting`.
  - **The catalogue** (`rainier-events`, `rainier_events::report`). One event
    struct per kind of failure — `HttpRequestFailed`, `WebSocketFailed`,
    `ServerFailed`, `MiddlewareFailed`, `AuthFailed`, `SessionFailed`,
    `OAuthFailed`, `AccountFailed`, `JobAttemptFailed`,
    `QueueMessageDiscarded`, `QueueOperationFailed`, `CommandFailed`,
    `ScheduledTaskFailed`, `ListenerFailed`, `BackgroundTaskFailed`,
    `BroadcastFailed`, `NotificationFailed`, `MailFailed`, `PublishFailed`,
    `WebhookFailed`, `CacheFailed`, `DatabaseFailed`, `FilesystemFailed`,
    `IntegrationFailed`, `TelemetryFailed`, `ConfigurationFailed`,
    `ApplicationFailed` — each with
    fixed typed fields, an `exception: Exception` and a `meta: ReportMeta`,
    built with `X::new(exception, fields…)` and implementing `FailureEvent`
    (`with_extra`). `Failure` is the catalogue as an enum and `FailureKind`
    without data. `Exception` is a `Clone` snapshot of an `Error`, a
    `std::error::Error` or a panic: kind, status, the error's own message,
    details, cause chain, backtrace, and the original `Arc<Error>`
    (`Exception::from_ref` copies all but that).
    `ReportMeta` carries a per-report `id`, `reported_at_ms`, `pid`, `host`
    and free-form `extra`. Everything but the original error is
    `Serialize + Deserialize`, for forwarding to another process.
  - **`Reporter`** (`rainier-events`). `report(failure)` dispatches the typed
    event and then the catch-all `ExceptionReported { failure }`, both with
    `dispatch_quietly`, so a failing listener never changes the outcome of
    what failed. **Everything is reported by default, 4xx included**;
    `dont_report(ErrorKind)` (never a panic) and `ignore(FailureKind)` filter.
    `with_context(|kind, meta| …)` adds context; a failure's own `extra`
    wins. `report_error(e)` reports an `ApplicationFailed`.
  - **The process-wide reporter** (`rainier-events`). `report::install`,
    `uninstall`, `installed`, `report`, `report_error` and `report_detached`
    (spawned, for code that is not `async`) — how a cache, a queue driver or a
    session store with no handle to the application reports. `capture()`
    collects them in a test. A listener that fails under `dispatch_quietly`
    is reported as a `ListenerFailed`, except a listener of a failure event.
  - **Who reports what.** The HTTP kernel, every error response and caught
    panic (`HttpRequestFailed`; `IntoResponse` for `Error` attaches
    `OriginalError(Arc<Error>)` so the report keeps the kind and cause chain);
    the server and WebSocket upgrade (`ServerFailed`, `WebSocketFailed`); the
    queue worker, every failed attempt, released or failed for good, a panic
    as a panic (`JobAttemptFailed`; `Worker::with_connection` names the
    connection, and a worker without `with_reporter` falls back to the
    process-wide reporter; `JobFailed` and `JobReleased` gain `exception`); queue drivers (`QueueMessageDiscarded`,
    `QueueOperationFailed`); `Console::run`, a command's `Err` or panic —
    resumed afterwards (`CommandFailed`); `schedule:run` / `schedule:work`
    (`ScheduledTaskFailed`; `RunSummary` gains `errors`). In
    `rainier-framework`: `kafka::publish_events` (`PublishFailed`), the Kafka
    relay (`BroadcastFailed`), `ModelCache` (`CacheFailed`, store
    `model_cache`), captcha verification (`IntegrationFailed`, service
    `captcha:<provider>`), session delivery keys (`SessionFailed`), a
    panicking health check and `queue:work`'s signal handler
    (`BackgroundTaskFailed`), the worker's metrics endpoint
    (`TelemetryFailed`), and configuration boot carried on past — a missing or
    unusable `APP_KEY`, CORS no preflight reaches, per-process rate limits and
    scheduler locks, a symlink out of `public/`, a bare `--option`
    (`ConfigurationFailed`). The other crates report their own; the table in
    `docs/errors.md` lists every emitter.
  - **A failing scheduled command is reported twice, linked.** The console's
    `CommandFailed` carries the command's own error; the scheduler's
    `ScheduledTaskFailed` carries `meta.extra["command"]`, equal to the
    `CommandFailed`'s `command`.
  - **Wired at boot** (`rainier-framework`). `Rainier::boot` builds one
    `Reporter` over the application's dispatcher, binds it, hands it to the
    kernel (`queue:work` to the worker), and — unless built
    `without_facades()` — installs it process-wide; the last application
    booted wins. Every report carries `app` and `environment` in
    `meta.extra`. `Rainier::with_reporting(|reporter| …)` filters and adds
    context. `rainier_framework::report(&app, e)` (`ApplicationFailed`),
    `report_failure(&app, failure)` and the `Report` facade report from
    application code. The catalogue is re-exported as
    `rainier_framework::report`, with `Exception`, `ExceptionReported`,
    `Failure`, `FailureEvent`, `FailureKind`, `ReportMeta` and `Reporter` at
    the root. `TestApp::reported()`, `TestApp::reported_of::<F>()` and
    `TestApp::assert_nothing_reported()` assert on what a test caused.
  - `cors::warn_if_cors_cannot_answer_a_preflight`,
    `limits::warn_if_rate_limits_are_not_shared` and
    `scheduling::warn_if_locks_are_not_shared` now return the warning as an
    `Option<ConfigurationFailed>`, which boot reports.
- **Row-change notification** (`rainier-orm`, `rainier-database`). Every write a
  statement builder or `rainier_orm::repo` / `Query` makes now reports a
  `RowChange` — table, kind, and the primary keys it touched when it names
  them — and `Database::on_change` subscribes to them, awaited before the write
  returns. Covers bulk updates and counter increments, which lifecycle hooks
  never did. `Prepared` gains a `change` field (`Prepared::changing`),
  `Executor` a `rows_changed` method with a no-op default, and
  `statement::pinned_keys` reads the keys a criteria pins. See
  `docs/repositories.md`.
- **`ModelCache`** (`rainier-framework`). A cache of a model's hot rows only —
  counted per process over a rolling window — kept in the application's cache
  and invalidated by `Database::on_change` the moment the row is written:
  tombstones for named rows, a generation bump for unnamed ones, atomic
  set-if-absent so a racing read cannot restore a stale row, and a checked
  index for lookups by another column. See `docs/cache.md`.
- **`SharedRedis`, a self-healing handle to the application's Redis**
  (`rainier-drivers`, reached through `rainier-cache`'s
  `StoreConfig::shared_redis()`, `RedisStore::shared()` and
  `RedisClusterStore::shared()`). Opens lazily; a connection failure drops the
  connection so the next call opens a fresh one, and a failed open backs off
  instead of dialling on every call. For commands the cache does not wrap,
  against the server the cache already declares. See `docs/cache.md`.
- **`RedisScript` and `hash_slot`** (`rainier-drivers`). A Lua script that
  computes each declared key's cluster hash slot on the client and refuses a
  call spanning more than one — on any server, so a test against a single
  node catches the `CROSSSLOT` a cluster would raise — and runs by `EVALSHA`
  with a fallback to the source. `RedisConnection::eval` and
  `SharedRedis::eval`. Enables the `redis` crate's `script` feature.
- **Batched upserts** (`rainier-orm`, `rainier-database`).
  `repo::upsert_many_with` folds a slice of rows into a table with one
  `INSERT … VALUES (…), (…) ON CONFLICT` per chunk, chunked under every
  dialect's placeholder cap, with every `Upsert` action including
  `increment`; `statement::upsert_many_with` is the one-statement form. See
  `docs/repositories.md`.
- **Add-ins: billing, single sign-on and account scaffolding**, three new
  optional crates, each behind one `rainier-framework` feature so an
  application that asks for none compiles none of them. `cargo rainier
  features` builds the ones a deployment names in `RAINIER_ADDINS`.
  - **`rainier-billing`** (`billing-stripe`). A Stripe client over the
    framework's outbound HTTP port — customers, Checkout (payment,
    subscription and setup modes), the billing portal, subscriptions (swap,
    quantity, cancel now or at period end, resume, pause), payment and setup
    intents, refunds, invoices, prices and products, and auto-pagination.
    Every POST carries an `Idempotency-Key`, every call a pinned
    `Stripe-Version`; a refusal surfaces as a typed `StripeError`, with 429 and
    5xx reported as retryable. Webhooks are verified (`Stripe-Signature`,
    constant-time, tolerance checked after the signature, secret rotation),
    deduplicated by event id through the cache, and dispatched onto the event
    bus as `StripeEventReceived` plus eleven typed events; a failing listener
    answers 500 and releases the claim, so Stripe's retry is processed.
    `SubscriptionSnapshot` gives the subscription predicates (`valid`, `on_trial`,
    `on_grace_period`, …) and `Billable` the customer helpers. Tested against
    the HTTP fake; see `docs/billing.md`.
  - **`rainier-sso`** (`sso`). OAuth 2.0 and OpenID Connect sign-in — GitHub
    (and Enterprise), GitLab (self-hosted), Discord, Google, Microsoft Entra
    ID, and any OIDC issuer by discovery. PKCE always, state and nonce held in
    the session and spent on the first callback, ID tokens verified against
    the issuer's JWKS (`iss`, `aud`, `azp`, `exp`, `nonce`, one refetch on an
    unknown `kid`). `login_with` finds, links or creates the user and logs them
    in, and refuses to link an existing account by email unless the provider
    says the address is verified. Providers are declared in configuration and
    resolved with `Sso::driver("github")`. See `docs/sso.md`.
  - **`rainier-accounts`** (`accounts`). Registration, login, logout,
    password reset, email verification, password confirmation and password
    change, mounted with `accounts.routes(router)` and switched per flow by
    `Features`. Login is throttled per address and IP and costs the same for
    an unknown address as a wrong password; `/forgot-password` answers
    identically for every address and delivers the link off the request so
    its latency cannot be timed; reset tokens are stored hashed, single-use and
    expire by cache TTL; verification links are signed and bound to the
    address they were sent to. `EnsureEmailIsVerified` guards routes. Every
    flow raises an event. See `docs/accounts.md`.
- **More add-ins**, on the same terms — each behind its own feature, each with
  a runnable example in `crates/rainier-framework/examples/`, and an overview
  of all of them in `docs/add-ins.md`.
  - **`rainier-oauth-server`** (`oauth-server`). An OAuth 2.0 authorization
    server: authorization code with PKCE (required for public clients),
    refresh with rotation, client credentials, password (opt-in), personal
    access tokens, scopes, RFC 7009 revocation and purging. RS256 access
    tokens; refresh tokens and codes sealed through a `TokenSealer` port
    (Rainier's own encrypter by default). A code or refresh token is spent
    before tokens are issued, so a raced request yields one set. `OAuthGuard`
    accepts the tokens on API routes, with scopes arriving as `Abilities`.
    See `docs/oauth-server.md`.
  - **`rainier-mfa`** (`two-factor`, `passkeys`). RFC 6238 TOTP (SHA-1/256/512,
    replay-protected, pinned by the RFC vectors), single-use recovery codes,
    and a WebAuthn relying party in pure Rust — ES256, EdDSA and RS256, `none`
    and `packed` attestation, sign-count regression refused — verified against
    published browser vectors. With `accounts` on, the login gains the
    two-factor challenge (throttled; each code step claimed atomically) and
    enrolment, recovery and passkey routes. See `docs/two-factor.md`.
  - **`rainier-compat`** (`compat-php`, `compat-php-oauth`,
    `compat-php-webauthn`). Interoperating with the stack an application is
    migrating from, grouped by language: PHP `serialize`/`unserialize` (never
    instantiating anything), defuse ciphertexts, encrypted cookies, sessions
    adopted on first touch or shared in coexist mode, cache values and tagged
    keys, CSRF tokens, queue payloads, OAuth tokens and tables written by
    league/oauth2-server, and passkey credentials written by
    web-auth/webauthn-lib. Fixture tools export real values from the other
    application, and an ignored test suite checks every reader against them.
    See `docs/compat.md`.
  - **Passive instrumentation** (`telemetry`). Every component gains a
    `telemetry` feature; the framework's turns them all on with the OTLP
    exporter, and `TELEMETRY_ENABLED=true` plus `OTEL_EXPORTER_OTLP_ENDPOINT`
    is the whole configuration. Spans follow OpenTelemetry semantic
    conventions for requests, outbound HTTP (injecting `traceparent`),
    queries (statement text, never bound values), cache, storage, jobs, mail,
    notifications, events, broadcasts, sockets, scheduled tasks, commands,
    sessions, logins and views; the trace continues from a dispatch into the
    worker that runs the job. Queue performance is first-class: wait time from
    when a job became runnable, per-phase timings, outcomes, and
    `queue_job_*` metrics with depth sampled off the hot path;
    `WORKER_METRICS_ADDRESS` serves a worker's `/metrics`. With the feature
    off, no span code is compiled. See `docs/observability.md`.
  - **CSRF protection** (`rainier-session`). `VerifyCsrfToken`: the session
    token against `_token`, `X-CSRF-TOKEN` or `X-XSRF-TOKEN`, `Sec-Fetch-Site`
    honoured, an except-list, `419` on mismatch, and failing closed without a
    session. See `docs/sessions.md#the-csrf-token`.
  - **Impersonation** (`rainier-auth`). `Impersonation` with a mandatory
    policy, refusing nested and self-impersonation, rotating the session on
    both transitions, and `ForbidImpersonation` for routes it must not reach.
  - **Captcha verification** (`captcha`). Turnstile, hCaptcha and reCAPTCHA
    tokens verified server-side, failing closed, with `RequireCaptcha`
    middleware. See `docs/captcha.md`.
  - **A Discord notification channel** (`notify-discord`), by webhook or bot,
    with embeds, mentions off by default, and routes validated before use.
  - **X sign-in** (`sso`), as the `x` driver.

- **General SQL expressions** (`rainier-database`). `expression::Expression`
  and `Predicate`: columns, bound values, portable functions (`LOWER`,
  `COALESCE`, `NULLIF`, `GREATEST`, `CONCAT`, …), arithmetic, `CAST`, `CASE`,
  aggregates with `DISTINCT`, date parts, `ROW_NUMBER`/`RANK`/`DENSE_RANK`
  windows, scalar sub-selects; any-to-any comparisons, escaped `LIKE`, `IN`
  lists and sub-selects, `BETWEEN`, `EXISTS`, nested `AND`/`OR`/`NOT`. Each
  renders per dialect. `Criteria` takes them in `where_expr`, `having`,
  `select_expr`, `group_by_expr`, `order_by_expr` and `join_as`/`left_join_as`
  (self-joins, anti-joins), and `Assignment::Expression` writes `SET col =
  <expr>`. See `docs/repositories.md#expressions`.
- **`INSERT … SELECT`** (`rainier-database`). `SubSelect` is now a full query:
  joins (including derived tables), `HAVING`, `ORDER BY`, `OFFSET`,
  `from_select` and `union_all`. `statement::insert_select` writes its rows
  into an entity's table, `statement::upsert_select` adds a per-dialect conflict
  clause whose assignments read the incoming row through `incoming(col)`, and
  `statement::select` reads one as rows. Columns and select width are checked
  before rendering; sharded entities are refused.
- **`statement::insert_many`** (`rainier-database`): many rows of one entity
  in one `INSERT … VALUES (…), (…)`, rendered per row exactly as `insert`
  renders one. Refuses an empty batch and one that spans shards.
- **`statement::insert_with_key`** (`rainier-database`): an `INSERT` that
  writes the entity's primary key even when it is auto-increment — for
  fixtures other rows refer to by id, imports and restores. `insert` still
  leaves such a key to the database.
- **Vector distance in expressions** (`rainier-database`):
  `vec_distance_cosine(a, b)` and `vec_from_text(text)` render as MariaDB's
  `VEC_DISTANCE_COSINE`/`VEC_FromText`, pgvector's `<=>`/`CAST(… AS vector)`,
  and sqlite-vec's `vec_distance_cosine`/`vec_f32`. `selected(name)` orders by
  a select-list alias unqualified, which is the form MariaDB's vector index
  answers.

- **Disks declared in configuration** (`rainier-filesystem`). A `filesystems`
  section — a `default` naming one of a `disks` map, each entry naming **its
  own** driver and settings — deserialises into `Disks` and builds a `Storage`
  in one call: `Disks::new("uploads").with("uploads", DiskConfig::local(…))
  .with("archive", S3Disk::new(…).endpoint(…))`, or `Rainier::with_disks(…)`,
  or the section itself. `keys::FILESYSTEMS` reads it; `default_config` seeds
  one `local` disk under `<base>/storage/app`, so the default boot is what it
  was.

  Each disk is built from its own declaration, which is the point. The previous
  arrangement had a consuming application loop over a hardcoded list building
  every named disk from **one** connector, and that cannot express two disks on
  two services: the second gets the right bucket name pointed at the wrong host.
  It does not raise — it reads an empty prefix, which is indistinguishable from
  a bucket that is genuinely empty. `Disks::build` has no shared connector to
  inherit from, and the test that pins it asserts on the region each built
  client will sign for, with the by-hand shared-connector build beside it as a
  negative control.

  An s3 disk's credentials default to the **ambient chain** — the SDK's
  discovered, refreshed provider chain — and take an explicit `key`/`secret`
  pair for a service that has no chain (R2, MinIO, B2). That default is the safe
  direction: a disk that should have named a pair fails to authenticate, where
  the reverse authenticates successfully against somebody else's bucket. Half a
  pair is refused rather than silently falling back to the chain, an explicit
  pair without a `region` is refused rather than signing for a guessed one, and
  no `Debug` anywhere renders a credential.

  A declaration is checked when it is read, not when a write lands somewhere
  unexpected: `driver` is required, a setting the chosen driver does not use
  (`bucket` on a `local` disk) is an error rather than a dropped key, an unknown
  setting is a typo rather than a comment, and a `default` naming an undeclared
  disk stops the boot instead of falling back. `Storage::disk(name)` still
  answers `None` for an unregistered disk and still never falls back.

  `Filesystem::as_any` is new and required — one line, `self`, in each driver —
  with `Storage::as_driver::<T>()` over it. Once disks come from configuration
  nobody holds the concrete value, so there was no route back to
  `S3Filesystem::client()` for the operations the port does not carry: a
  presigned URL, a multipart upload, object tagging.

- **Composite primary keys** (`rainier-orm`). `#[derive(Entity)]` takes more
  than one `#[orm(pk)]` field, so a join table or a per-bucket aggregate keyed
  `(parent_id, slot)` can be modelled instead of dropped to raw SQL. The key is
  every marked field **in declaration order** — which is the column order of the
  emitted `PRIMARY KEY (a, b)`, and so decides which prefix lookups the index
  serves. `Entity::primary_key_columns()` / `pk_values()` are the general form;
  `primary_key()` / `pk_value()` still answer for the *first* key column, which
  is what shard routing and route-model binding want, and are unchanged for the
  entities that already had one.

  Every key predicate is built in one place (`rainier_orm::key`), because the
  failure mode is silent: a `WHERE` missing one part of a composite key still
  parses, still runs, and still reports a plausible row count — it just matches
  everything sharing the part that survived, so an `UPDATE` overwrites siblings
  and a `DELETE` removes them. `repo::update` and `Tracked::save` take the whole
  entity, so they cannot be handed a partial key at all; `repo::find_by_keys` /
  `delete_by_keys` (and `statement::select_by_keys` / `delete_by_keys`) take a
  positional list and refuse one of the wrong length rather than narrowing or
  widening the match.

  The APIs that take a *single* key value — `find_by_pk`, `delete_by_pk`,
  `cursor`, `Tracked::load`, `Query::first_or_create` — are bounded on the new
  `SingleKey` marker, which the derive emits only for a one-column key. Pointing
  one at a composite entity is a compile error rather than a partial-key `WHERE`.
  `Model` requires `SingleKey` for the same reason: `Repository::find`/`delete`
  take one `Value` and route binding names one column, so a composite entity is
  refused where the error names the model. Such tables stay fully usable through
  Rainier ORM itself and through `Criteria`.

- **`rainier-features` and the `cargo rainier` subcommand.** Cargo cannot
  enable features from code — they resolve before anything compiles, they
  are additive, and a build script cannot add one — and dead-code
  elimination cannot size the binary either, because a well-built
  application's driver matches are deliberately exhaustive, so every
  compiled driver is referenced. So the feature set is *computed*: the
  library reads a deployment's environment file (every runtime driver
  selection) and its source tree (the compile-time choices: `Jwt`, the
  `Http` facade) and answers with the minimal feature list, with reasons.
  The mapping lives in the framework because it is knowledge *about* the
  framework: tests pin it against every driver enum, so a new driver breaks
  this crate until the table learns it, in the same commit. An environment
  file is **required** — explicit `--env`, or `.env` — with no fallback to
  `.env.example`: sizing from the example's defaults would shape the binary
  like the documentation rather than the deployment, silently. `--list`
  emits the bare comma-separated set for scripts and Dockerfiles, where an
  unforwarded selection is always fatal. `cargo install cargo-rainier` for
  the standalone door (`cargo rainier features [--check|--list]`, `cargo
  rainier build`), and what the sample project's Dockerfile installs —
  pinned to the framework revision its lockfile pins. A workspace that
  prefers no global tools can put a thin xtask over the library instead.

- **The PHP envelope's GCM variant** (`rainier-crypt`).
  `PhpEncrypter::new(keys).writing(PhpCipher::Aes256Gcm)` writes the
  `{iv, value, mac: "", tag}` shape a GCM-configured PHP application
  produces, byte for byte — including the empty `mac` its payload check
  insists on. Reading takes **both** variants whatever is selected, and
  tolerates the missing `mac` key at least one earlier reimplementation
  omitted; a cross-implementation vector from exactly such a writer is
  pinned in the tests.

### Changed

- Lookout's time range lives in the bar under the header — 1h, 6h, 24h, 7d,
  or a custom pair of dates — and follows the viewer from page to page.
  Dashboard, Requests, Jobs and an issue's charts read it; newest-first pages
  leave it in the URL and do not filter by it. A custom range sends `until`
  on `/api/series` and `/api/aggregates`, which otherwise still run up to now.
- Lookout's dashboard draws request throughput and average request time on
  one chart: requests per minute on the left axis, mean duration on the
  right, each with its forecast.
- **Lookout's cache store no longer rewrites every bucket and case on every
  write** (`rainier-lookout`). Each aggregate bucket used to be listed in one
  `lookout:buckets` key and every case kept in one `lookout:cases` key, both
  read and rewritten whole under the writers' lock on every flush — a day of
  per-minute buckets was already 0.8 MB, a month about 25 MB, and 1000 cases
  1.4 MB more, on every flush of every pod. Buckets are now listed per UTC
  day (`buckets:{period}:{type}:{day}`, rewritten only when a bucket first
  appears, and `buckets:days`), and each case is its own `case:{id}` key under
  a small `cases:index`. Measured with the new `cache_store_cost` test (a full
  ring of 1000 batches, a day of buckets, 1000 cases, 1 ms per command): a
  flush with an exception went from 2.9 MB read and 2.9 MB written in 115 ms to
  0.8 MB and 0.9 MB in 17 ms. The first write after the upgrade folds the old
  keys in and deletes them; readers merge them until then.
- **Lookout's cache store sends its commands concurrently** and reads less:
  listing entries of a type read every batch in the ring one after another
  (1001 commands, 16.8 MB, 2.6 s in that test) and now reads the newest few
  at a time and stops once nothing older can hold a newer entry (17 commands,
  0.7 MB, 8 ms). A case listing reads only the cases on the page (1.4 MB →
  0.2 MB); insights read 8.4 MB → 0.25 MB, and the insights endpoint reads its
  ten types at once.
- **Lookout's code traces leave the request faster** (`rainier-lookout`).
  The stack is still walked as a slow span closes, but symbolised by the
  background writer on a blocking thread, and a batch walks at most
  `MAX_CODE_TRACES_PER_BATCH` (16). A request of twenty slow queries spent
  627 µs recording, 203 µs now (`hot_path_cost` test, release, macOS). A batch
  the production keep rule drops is dropped before the N+1 search, and span
  fields move into entries instead of being copied: an ordinary request went
  from 22.5 µs to 19.1 µs, a kept one from 26.7 µs to 19.2 µs.
- **Lookout's database store writes aggregates in one upsert**
  (`rainier-lookout`, `rainier-orm`). The maximum used to be raised by a
  guarded `UPDATE` per aggregate row after the upsert — dozens of statements a
  flush; `Upsert::maximum` keeps the larger value in the upsert itself
  (`GREATEST`, SQLite's `MAX`). A family's entries are one query on the new
  index `(family_hash, type, occurred_at_us)` (migration
  `rainier_lookout_0006_entries_family_index`); the second query, for entries
  without a family hash, could not use an index and scanned every entry of the
  type. Entries without a family hash are now hashed by their summary; ones
  written before the upgrade are not found by their family and age out with
  their batches.
- **A client error no longer captures a backtrace in a release build**
  (`rainier-support`). With `RUST_BACKTRACE=1` set in production — as the
  images often set it — every 404, 401 and failed validation walked the stack
  and then symbolised it two or three times (the rendered response, the
  failure report, an auth failure's own report): about 160 µs per error on
  Apple silicon, 220 µs on emulated x86-64, for a stack nobody reads. A debug
  build still captures one for the debug page, and `Error::with_kind` captures
  one when it turns an error into a server error. New
  `Error::backtrace_text()` symbolises once however often it is asked; the
  framework's reporters and `IntoResponse` use it, which takes a 500's three
  renders from 160 µs to 107 µs. A 4xx's failure report, and so a Lookout
  case for one, no longer carries a stack; such a case's fingerprint loses its
  first application frame, so a 4xx case recorded before the upgrade is
  opened again under a new id.

- **Lookout no longer counts a request's client error as a failure**
  (`rainier-lookout`). A `404` or `422` answered to a request is recorded
  with its status, but adds no exception, does not flag the batch and opens no
  case; `LOOKOUT_CAPTURE_CLIENT_ERRORS=true` restores the old behaviour. A
  client error inside a job or command is still recorded.
- `rainier_lookout::Store` gains `aggregate_rows` (required; `aggregates` is
  now provided on top of it), `family_entries`, and `cases`, `case` and
  `save_case` (provided, keeping no cases). `BatchQuery` gains `search`.
- **The minimum supported Rust version is 1.100**, up from 1.99: the
  workspace `rust-version`, every toolchain pin in CI, and what
  `docs/installation.md` and the README badge say (both still said 1.89).
  Supersedes the 1.89 entry below. No public signature changed; internally
  the code uses `str::trim_prefix` / `trim_suffix` and `mem::DropGuard` where
  they replace a hand-written equivalent.
- **Dependencies nothing used are gone**, found by Cargo 1.100's
  `unused_dependencies` lint: `async-trait` from `rainier-container`,
  `rainier-http-client` and `rainier-mail`, `tracing` from `rainier-drivers`
  and `rainier-websocket`, and `http-body-util` from `rainier-http`'s build
  (its one use is a test, so it is a dev-dependency now). The unused
  `thiserror` workspace entry and `authors` workspace field go with them.
- **An unused dependency now fails the build**: `unused_dependencies = "deny"`
  under `[workspace.lints.cargo]`, which every crate inherits. To get there,
  each dependency that was only used behind a feature is now `optional` and
  compiled by that feature alone:
  - `rainier-cache`: `rainier-drivers`, by `redis-driver`, `memcached` and
    `dynamodb`.
  - `rainier-filesystem`: `rainier-drivers` by `s3`, `tracing` by `telemetry`.
  - `rainier-mail`: `rainier-drivers` by `smtp`, `tokio` by `ses`.
  - `rainier-mfa`: `hmac` and `sha1` by `totp`; `base64`, `serde` and
    `serde_json` by `passkeys`; `rand`, `sha2` and `subtle` by either.
  - `rainier-compat`: everything, by `php` — the crate is empty without it.
  - `rainier-drivers`: `anyhow` by `redis-driver`, and the SQL executors'
    dependencies by the executor that uses them (`sea-orm-executor`,
    `d1-http`, `libsql-http`) rather than by the shared `sql` feature, which
    now only gates the module. Its unused optional `serde` is gone.

  No feature was added, removed or renamed, and every `rainier-framework`
  feature compiles the same packages with the same features as before; a
  crate used directly, without the facade, compiles the same or less. The
  lint is silent about a dependency another crate in the graph already pulls
  in, so it catches less than its name promises — see the comment beside it
  in `Cargo.toml`.
- **Unused dependencies the lint cannot see are gone too** — each is pulled
  in by another crate in the graph, which is what hides it: `base64` and
  `chrono` from `rainier-accounts`, `chrono` from `rainier-auth`,
  `rainier-support` and `tracing` from `rainier-metrics`, `rainier-support`
  and `serde` from `rainier-openapi`, and `rainier-view`'s optional `tracing`
  (its `telemetry` spans go through `rainier-support`). `async-trait` in
  `rainier-server` and `serde_json` in `rainier-database` are used only by
  tests and doc examples, and are dev-dependencies now.
- **`QueuedJob` gains `traceparent: Option<String>`** (`rainier-queue`), the
  trace context a dispatch stamps for the worker to continue. Serialised only
  when present and defaulted when absent, so envelopes written before it read
  unchanged. Code that builds a `QueuedJob` with a struct literal — usually a
  test helper — adds `traceparent: None`.
- **The `Trace` middleware no longer holds its span across an `.await`**,
  which could attribute one request's log lines to another; it instruments
  the request future instead.
- **Dependencies refreshed** (lockfile only): hyper 1.12, tokio 1.54,
  rustls 0.23.46, rustls-webpki 0.103.16, opentelemetry 0.33.1, the
  aws-smithy stack, and smaller ecosystem bumps. No manifest ranges changed.
- **The authentication docs no longer list password reset, email
  verification and OAuth as missing** — they are the `accounts` and `sso`
  add-ins.

- **The minimum supported Rust version is 1.89**, up from 1.88. `aes` 0.9,
  which the RustCrypto generation `rainier-crypt` now builds on, declares 1.89,
  and it is in the default build.

- **The PHP compat layer is layered like one** (`rainier-crypt`). "Php" in
  `PhpEncrypter` names a wire format, not a cipher, and the type no longer
  fuses the two: `php::envelope` is the codec (JSON/base64/hex and which
  bytes the MAC covers — no cryptography), `php::primitive` is the raw-key
  AES-256-CBC / AES-256-GCM / HMAC (no encoding), and `PhpEncrypter` is the
  thin composition holding the key ring, the write selection and the
  one-error policy. The public API and the wire format are unchanged; the
  pinned interop vectors prove it.

- **Mail transports that actually send** (`rainier-mail`). The page that said
  "implement `Transport` yourself" now ships them: `SmtpTransport` (lettre
  over rustls, feature `smtp`), `SesTransport` (the AWS default chain,
  feature `ses`), and `PostmarkTransport` / `MailgunTransport` /
  `SendGridTransport` / `ResendTransport` (features `postmark`, `mailgun`,
  `sendgrid`, `resend`) — one cargo feature per destination, because "we send
  through Postmark" is one fact about a deployment.

  Every sender carries the same message: `render_eml`'s MIME document travels
  whole over SMTP, SES and Mailgun, and the JSON APIs are fed from the same
  fields it renders. `Bcc` stays blind by construction on every path — the
  headers never carry it; the envelope, destination list or API field does.

  The HTTP providers ride the framework's own HTTP transport port, so their
  tests hand them the `FakeTransport` and pin the exact request each provider
  documents. The SMTP transport is tested against a real server —
  [Mailpit](https://mailpit.axllent.org) in CI, the same container the docs
  suggest for development — including the property only a live SMTP
  conversation can check: a blind copy is delivered by the envelope while the
  headers other recipients read never name it.

- **`rainier_framework::mail::transport` and `mail::mailer`** — the step
  between `MAIL_*` in an environment file and a running `Mailer`, in the
  image of the `kafka` module. The exhaustive match over `MailDriver`:
  selecting a sender the build did not enable fails the boot naming the
  cargo feature, and a driver missing a setting fails naming the variable.

- **`MAIL_*` configuration** — host, port, credentials, `MAIL_ENCRYPTION`
  (`starttls` — required, not opportunistic — `tls`, or `none`),
  `MAIL_TIMEOUT`, `MAIL_ALWAYS_TO`, `MAIL_FILE_PATH`, and one credential
  setting per API provider. `MailDriver` gained the `ses`, `postmark`,
  `mailgun`, `sendgrid` and `resend` variants; `MailDriver::delivers()`
  still answers `false` for everything a forgotten `MAIL_DRIVER` can select.

- **`HashManager` — the algorithm behind a selection** (`rainier-crypt`).
  Argon2 and bcrypt are different algorithms, not an algorithm and its poor
  relation: each is a full `Hasher` driver, `HASH_DRIVER=argon2id|bcrypt` (or
  an explicit constructor argument) names the one `hash` writes with, and
  **verification never consults the selection** — a stored hash names its own
  algorithm in its own prefix, the `password_verify` contract. So changing
  algorithm is a deploy, and `needs_rehash` converts rows on the next
  successful login, in either direction.
- **`BcryptHasher`** (feature `bcrypt`) — bcrypt as a writable peer driver at
  cost 12, for an application sharing its users table with a PHP application
  that still writes rows. `BcryptVerifier` remains for standalone hashers,
  but inside the manager the driver reads all three prefixes itself.
- **The `Hash` facade**, and `keys::HASH_DRIVER`.
- **`Hasher::recognises`** — a driver claims its own format, which is how the
  manager dispatches. Defaulted, so nothing implementing the port breaks.
- **A format nothing recognises now fails at full cost.** The manager pads a
  corrupt or hand-filled password column with a `dummy_verify` at the
  selected driver's cost, the way the unusable sentinel already was — a rare
  row that answered quickly could be singled out of a timing profile.

### Changed

- **Password hashing moved from `rainier-auth` to `rainier-crypt::hash`** —
  hashing is cryptography, and the guards *consume* the `Hasher` port rather
  than owning it. Not breaking: `rainier-auth` re-exports the whole surface
  at its old paths, and its `bcrypt` feature forwards.

### Fixed

- Lookout's "every query like this" page no longer asks for the family by
  putting its SQL in the query string. Entries and series take `family`, the
  same 16 hex id the page URL already uses, and resolve it on the server.
  A filter in front of the app was answering 403 to the SQL.
- Lookout's dashboard tiles show the whole headline number. A long count
  shrinks to fit the tile instead of being cut off with an ellipsis, and the
  sparkline sits under the number so it does not take the number's width.
- **A WebSocket refusing its client is not a Lookout case** (`rainier-lookout`):
  a handler that refuses a client with a client error — a `401` for a revoked
  token — no longer opens a case per refusal. It follows the same rule as an
  HTTP client error: recorded only with `LOOKOUT_CAPTURE_CLIENT_ERRORS=true`.
  A socket that fails on the server's side is still recorded.
- **A session that was only read is no longer written back** (`rainier-session`):
  `StartSession` wrote every non-empty session back at the end of every
  request, so a background request that read the session before a logout and
  finished after it restored the session, and the visitor was signed in
  again. Found by an end-to-end test of signing out while the page polled.
  Unchanged sessions are now touched instead — the new
  `SessionStore::touch` extends a stored session's expiry and never creates
  one. The database and memory stores do it in place; the cache store and
  any custom store read and rewrite only a session that is still there.

- **A client hanging up an HTTP connection is no longer reported**
  (`rainier-server`). The accept loop reported every `serve_connection`
  error, and the ordinary ones — a request that ended before its body did,
  a reset, a broken pipe, an unexpected end of file — are a closed browser,
  a cancelled request, or a load balancer dropping an idle keep-alive. Those
  stay a debug line. Anything else is still reported.
- **A refused private-channel subscription is a warning, not an exception**
  (`rainier-broadcast`). The signature is over the socket id this connection
  was given, and a reconnect between authorising and subscribing presents
  the previous one. The client already receives `pusher:error` 4009. The
  warning says whether a signature was present, so a real mismatch is still
  in the log.

- **Lookout's aggregates count every request and job, not only the kept
  ones** (`rainier-lookout`). They were rolled up from stored batches, and in
  production the keep rule stores only slow, failed and monitored ones — so
  a route's count was a fraction of its traffic and its p50 to p99 read as if
  every request were slow. Every batch in scope is now counted; only the
  kept ones are stored.
- **Lookout does nothing on a request's or job's behalf after it ends**
  (`rainier-lookout`). The batch was finalized — the keep rule, slow and N+1
  detection, sorting, summaries — as its root span closed, which for a span
  the Lookout middleware opened is before the response is written. Now the
  raw batch is handed to the writer and all of that happens there: about
  17 µs a request on its own thread, from 20 µs, and a request with slow
  queries no longer pays for the slow detection.
- **One code trace per query shape** (`rainier-lookout`): twenty slow runs
  of the same query walk the stack once, not up to sixteen times — 73 µs
  for twenty slow queries of five shapes, from 209 µs.
- **The waterfall shows a slow span once** (`rainier-lookout`), with a
  `slow` pill on its own row (and `N+1` or `failed` where it applies),
  instead of a second row for the derived slow entry.

- **A WebSocket client that left without closing is now noticed, and leaving
  is no longer reported as a failure** (`rainier-server`, `rainier-websocket`).
  Nothing ever timed out a client that stopped answering — a laptop shut, a
  phone between networks — so the server went on queueing sends to it until
  the kernel gave up on the TCP connection, many minutes later. The transport
  now pings a connection that has been quiet for 25 s and closes one silent
  for 70 s, and a write that cannot finish in that time ends it too. A send
  to a socket that has gone away returns a 499 rather than a 500
  (`is_disconnect` recognises it), and a handler passing that up, a reset,
  a connection dropped without the closing handshake, or an upgrade the
  client abandoned closes at `DEBUG` instead of being reported.

- **An unreadable session is no longer replaced with an empty one**
  (`rainier-session`). `StartSession` treated a store *read failure* the same as
  a session that was not there: it started a fresh one. That session has a new
  id, so `save` wrote it to the store and set it as the cookie, and the real
  session — intact, merely unreadable for that one request — was orphaned. The
  effect is that every signed-in visitor is silently signed out by a blip, and
  the cost is paid twice: once by them, and once by a store now holding an
  abandoned session for every request the outage touched. Measured in
  production at roughly four thousand of them, on a platform with fifteen
  accounts, after a Redis Cluster shard lost its master for three hours.

  A failed read now yields a **detached** session: the id the cookie already
  carries, no data, and neither written back nor allowed to move the cookie.
  The request still renders, which is what the previous behaviour was reaching
  for and is preserved — anything written to that session is lost, which is the
  honest consequence of a store that cannot be reached. When the store returns,
  the visitor is still signed in.

  `Ok(None)` is deliberately untouched. A session that is genuinely absent —
  expired, or never issued — has nothing on the other end of its id to protect,
  and still starts and saves a fresh one exactly as before. The fix rests
  entirely on that distinction, and a test pins it so the two cannot collapse
  back into one.

- **A broker outage no longer ends a worker run** (`rainier-queue`). `Worker::run`
  propagated any error out of `reserve`, which ended the process. Under an
  orchestrator that is a restart into the same outage, then another, with the
  backoff growing each time — so a queue whose consumers are all in
  `CrashLoopBackOff` is not being drained at all, and stays that way for minutes
  after the broker itself is healthy. That is the failure mode rather than a
  theoretical one: a Redis Cluster shard lost its master, and both
  replicas of an application's interactive worker spent three hours restarting instead
  of consuming the four queues they serve, one of which carries feed generation.

  A reserve failure is now logged, waited out and retried. The wait doubles from
  `WorkerOptions::sleep` and is capped by `max_error_backoff` (30s), because a
  worker that retried a dead shard in a tight loop would answer an outage with
  load, and every replica would do it at once. Only `max_consecutive_errors`
  (20) back-to-back failures end the run — around eight minutes at the defaults,
  long enough to sit through a cluster failover and short enough that a worker
  pointed at a broker that is never coming back still exits non-zero and says
  so. Consecutive, so a long-lived worker does not slowly spend a budget on
  unrelated blips; one success resets it.

  This is the judgement already made elsewhere in the same loop — a panicking
  job fails the job rather than the worker, a uniqueness lock that will not
  release is logged rather than propagated — applied to the one call that had
  been left able to take the process down.

  `WorkerStats::errors` counts the refusals. It is deliberately not part of
  `total()`, which drives `--max-jobs`: a broker outage must not spend a
  worker's job budget without a job ever having run. `queue:work` prints the
  count when it is non-zero, since none of the other three numbers move while
  the queue cannot be reached and the run would otherwise read as a quiet one.

- **Redis Cluster failures say what happened** (`rainier-drivers`). Every cluster
  error kind fell to an arm that echoed the server's raw `detail()`. For a
  redirect that detail is the slot and the address, so a downed shard reached
  the log as `Redis: 11221 :0` — a number, a colon and a zero — in every worker,
  session read and scheduled task, for three hours, without once naming Redis
  Cluster or a shard that had lost its master.

  `MOVED`/`ASK` are now read as a redirect and reported as one. An address of
  `:0` gets its own wording: it is not an ordinary redirect but a node the
  cluster still credits with slots while having lost its address (`noaddr` in
  `CLUSTER NODES`), which is what a failed master with no promoted replica
  leaves behind, and it is unfollowable — there is nowhere to follow it to. The
  two are a world apart operationally, one resolving in milliseconds and the
  other never, so they no longer read alike. `CLUSTERDOWN`, `MASTERDOWN`,
  `TRYAGAIN`, `CROSSSLOT` and a missing node connection are likewise said rather
  than echoed. All of them stay 503s: the shard is unavailable, the request is
  not wrong.

## [2.0.0] - 2026-07-31

This release removes third-party branding from the project: the
documentation, the crate metadata, and the two public APIs that carried it.
Previous releases are yanked on crates.io, and the repository history
restarts at this release.

### Added

- **Kafka**, as a driver in `rainier-drivers` and wired into the three ports
  that can use a log.

  **Broadcasting.** `KafkaBroadcaster` publishes to one topic keyed by channel
  — a topic per channel would mean provisioning `private-orders.7`, and keying
  gets the ordering guarantee anyway. It writes the same `{event, data, socket}`
  body the Redis broadcaster does. Choose it when the event that moves a browser
  is also one the audit consumer and next quarter's service should be able to
  read; Redis pub/sub forgets it the instant it is delivered.

  **Sockets across replicas.** `KafkaRelay` reads the topic back and
  `relay::SocketFanOut` pushes it into this process's `Rooms`, which lifts the
  ceiling `rainier-websocket` documents about itself — a room registry is one
  process's memory, so two replicas had two sets of rooms. Every replica
  publishes and every replica reads, inside the web process, with no second
  deployment.

  `to_others` needed a real fix to survive that. Socket ids are per-process
  counters, so "everyone except 7" would have silenced an unrelated browser on
  every other replica. `Socket::identity()` pairs the counter with a per-process
  id, and `socket_from_identity` returns `None` for another replica's — meaning
  "not here, tell everyone".

  **Jobs.** `KafkaQueue` implements the `Queue` port and documents every place
  the port and the log disagree, because they are the kind that cost money:
  concurrency is the partition count, a delayed job blocks its partition, a
  retry goes to the end of the topic, and `clear` skips rather than deletes.
  Partition ownership is a lock-manager lease and the cursor is a cache entry —
  the shared store `on_one_server` already needs — and the constructor refuses
  a store that is not shared, because the quiet version of that mistake is every
  job running on every machine.

  **Events.** `kafka::publish_events::<E>` puts every event of a type on a
  topic, keyed by whatever identifies the subject.

  `rskafka` rather than `rdkafka`: the usual choice wraps librdkafka and wants
  a C compiler and CMake on every machine that compiles the workspace,
  including the ones that will never speak to Kafka. TLS is behind `kafka-tls`.

  Eighteen integration tests run against a real broker, in CI and locally, and
  they found two things unit tests could not — see **Fixed**.

- **`KAFKA_*` configuration** — brokers, group, topic prefix, broadcast topic,
  TLS and SASL. A misspelled `KAFKA_SASL_MECHANISM` stops the boot rather than
  falling back to `PLAIN`, which would send the password in the clear.

- **`QueueDriver::Kafka`.** Exhaustive matches on `QueueDriver` need a new arm.
  Prefer naming it explicitly over a catch-all, so the next variant is a compile
  error rather than a silent default.

### Changed

- **The PHP-compat cipher surface is renamed** (`rainier-crypt`). The encrypter
  type, its `CryptScheme` variant and the `APP_CIPHER` value that selects it
  previously carried a third-party framework's trademark; they are now
  `PhpEncrypter`, `CryptScheme::Php` and `APP_CIPHER=php`. **Breaking:** a boot
  with the old cipher value now fails, listing the valid values, and code
  naming the old type stops compiling. The wire format is unchanged — every
  existing row stays readable.
- **The template engine and its default extension are renamed**
  (`rainier-view`). The engine type is now `TemplateEngine`, and templates
  resolve as `*.view.html`. **Breaking:** rename your template files, or keep
  the old extension with `.with_extension(..)`. The syntax itself is
  untouched.
- **The documentation no longer describes Rainier by comparison to another
  framework.** Rainier is an independent project, unaffiliated with the
  frameworks its developers may be arriving from; the docs now say what each
  piece is, rather than whose it resembles.

### Fixed

- **A Kafka operation could hang for minutes.** The wire client's retry deadline
  counts accumulated *sleep* time rather than elapsed time, so a connection
  refused in two seconds is retried a dozen times before ten seconds of sleep
  add up — measured at 145 seconds to give up on a "10 second" timeout. Every
  operation now runs under a wall-clock `timeout`, so the number in
  `with_timeout` is the number.

## 1.1.0 - 2026-07-27

The second round from the same identity-provider port. Thirteen of the
fourteen requests; the fourteenth is a decision rather than a feature, and is
recorded below.

Everything is additive except one enum variant — see **Changed**.

### Added

- **A cache-backed, keyable throttle.** `ThrottleRequests` counted in its own
  process, so five replicas each enforced "five a minute" separately and the
  real limit was twenty-five. The counter is now a port: `MemoryRateLimitStore`
  is the default and says it is not shared, and `rainier-cache` implements the
  same port over any `Cache`. `keyed_by(|r| r.input("email"))` counts against
  what was submitted — the default token-or-address key is the wrong one for a
  login form — and `named("login")` stops two limiters on one route spending
  each other's allowance. The bootstrap warns when a throttled route is
  counting per-process, naming the routes.
- **Signed URLs.** `SignedUrls::route` / `temporary_route` over HMAC of the
  path and sorted query, and a `ValidateSignature` middleware. Removes the
  token table, the lookup and the sweep job behind every unsubscribe and
  verification link. `HmacSigner` gained `detached_tag`/`verify_detached`,
  which also verify against the key the tag names — so a link signed before a
  rotation keeps working.
- **JWTs and a JWKS document** (`rainier-crypt`, feature `jwt`). RS256 and
  ES256, a ring keyed by `kid`, rotation as an overlap, and a JWKS listing
  every key that can still verify. The algorithm comes from the key the `kid`
  names and never from the token's header.
- **An outbound HTTP client** — the new `rainier-http-client` crate and the
  `Http` facade, with the real transport behind the framework's `http-client`
  feature. `Http::post(url).json(..).timeout(..).retry(n, backoff)`, and
  a fake that records instead of sending. A `4xx` other than `408`/`425`/`429`
  is deliberately not retried.
- **`spawn_with_facades` and `with_facade_application`** (`rainier-container`),
  plus `Server::for_application`. A spawned task inherited no facade scope and
  resolved through the process-wide application, silently — which is where a
  served request actually runs.
- **Legacy password hashes.** `Argon2Hasher::with_legacy(BcryptVerifier)`
  dispatches on the stored hash's prefix, and `needs_rehash` converts the row
  on the next successful login. `bcrypt` is behind a feature.
- **A challenge primitive** (`rainier-auth`). `Challenges::issue`/`consume` —
  short-lived, single-use, attempt-limited, bound to a purpose, compared in
  constant time. Cache-backed, so nothing needs sweeping.
- **Password confirmation.** `ConfirmPassword::within(window)` and
  `confirm_password`, answering `423`. A session says somebody logged in at
  some point; it does not say the person at the keyboard now is them.
- **Token abilities.** `Abilities`, `RequireAbility::any/all`, and
  `UserProvider::retrieve_abilities_by_token`. `*`, an exact name, and
  `posts:*` for a namespace.
- **Model factories.** `User::factory().count(3).state(..).create(&repo)`, and
  `#[derive(Factory)]`.
- **Health checks.** `Health::register(name, check)` and an endpoint rendering
  per-check status and timing with `build_info!()`. Checks run concurrently,
  each under a deadline and in its own task.
- **A PHP-compatible cipher.** Reads and writes the `{iv, value, mac}` JSON
  envelope PHP MVC frameworks produce, byte for byte, for a database PHP
  already filled. Selected by `APP_CIPHER` (see [2.0.0] for the surface's
  current names).
- **Cloudflare Workers KV** as a cache driver (`cloudflare-kv`), compiling for
  `wasm32`.
- **`Cache::supports_atomic_add`**, and `LockManager::is_shared` now requires
  it. Shared and lock-capable are different questions: KV is visible to every
  replica and has no compare-and-set.
- `Encryption::keys()`, `KeyRing::all()`, `Router::describe()` on an
  uncompiled router, and `Health`/`RateLimits`/`SignedUrls` bound at boot.

### Changed

- **`Gate` is generic over any actor.** It required `U: Authenticatable`, so an
  API client on the client-credentials path — which has no password and no
  session — could not be authorized without pretending to be a person. The
  bound bought the gate nothing; no check ever called an `Authenticatable`
  method. Every existing `Gate<User>` keeps working.
- **`CacheDriver` gained a `Kv` variant.** This is the one breaking change and
  the reason this is a minor release: an application matching `CacheDriver`
  exhaustively stops compiling. Add a `Kv` arm rather than a `_` one — the
  sample project hit exactly this, and its own comment had already explained
  why: a catch-all would have swallowed the new driver silently instead of the
  compiler pointing at the line that needs a decision.
- `rainier-cache` and `rainier-middleware` take tokio's timer rather than the
  workspace's, which carries `net` and pulls in mio — so both now compile for
  `wasm32`.
- **The minimum supported Rust version is 1.88**, up from 1.85. It was already
  the real floor for anything using the SQL executor; the declared one now
  matches.

### Fixed

- A flaky doc test in `rainier-session` asserted an encrypted cookie does not
  contain `"42"`; base64 of random bytes contains a given two-character run
  often enough to fail a run every few hundred.

### Not done

- **A wasm32 runtime** (`rainier-server`). Asked for as item 14b and
  deliberately not attempted: the server is hyper on tokio, a Worker has no
  thread pool and its entry point is a `fetch` handler, and every future in it
  is `!Send`. That is a framework-sized project and deserves deciding on its
  own merits.
## 1.0.1 - 2026-07-27

The first round of changes driven by a real application — a 31,000-line
identity provider ported onto Rainier. Everything here is additive: nothing
that compiled against 1.0.0 needs to change.

### Added

- **A test harness.** `rainier_framework::testing` — `TestApp` and
  `TestResponse`, with `assert_ok`, `assert_status`, `assert_json_path`,
  `assert_json_missing`, `assert_header` and the rest. A feature test was forty
  lines of building a kernel and picking the response apart by hand; it is now
  three.
- **A scoped facade container.** `rainier_container::scope_facade_application`
  returns a `FacadeScope` that overrides the process-global application for the
  current thread. `TestApp` holds one, so a suite that boots an application per
  test no longer races itself.
- **`Env::isolated()` and `Env::from_map()`** (`rainier-config`), so a test
  states its own environment and is believed. The production rule — a real
  variable beats the `.env` file — is the wrong rule for a test.
- **`Response::into_bytes`, `into_string`, `into_json`** (`rainier-http`).
  `into_json` quotes the start of the body in its error, because a parse
  failure in a test is nearly always an error response nobody expected.
- **Structured logging.** `LOG_FORMAT` is `auto | pretty | compact | json`, and
  `auto` means JSON in production and staging, pretty everywhere else. Fields
  are flattened to the top level, where every aggregator's default parser looks
  for them.
- **`rainier_console::io`** — `table`, `ask`, `ask_with_default`, `secret`,
  `confirm`, `confirm_by_typing`, `is_interactive`. Column widths are counted in
  characters, prompts fail at end-of-input rather than spinning, and `secret`
  turns terminal echo off rather than falling back to a visible read.
- **`Timeout` middleware** (`rainier-middleware`), answering `408`. Turn it on
  globally with `server.request_timeout_secs`; it is off by default.
- **`Compress` middleware** — gzip and deflate for text responses over
  `min_size`, never for a stream, with `Vary: accept-encoding` on anything
  compressible. Turn it on with `server.compression`.
- **`MethodOverride` middleware**, off by default, so an HTML form can spell
  `PUT`, `PATCH` and `DELETE` through a hidden `_method` field. Only ever
  upgrades a `POST`.
- **Raw SQL with bindings.** `database.query(sql).bind(value)` with `execute`,
  `fetch_all::<E>`, `fetch_one::<E>`, `scalar_i64`, `scalar_string`, `column`
  and `prepared`. Placeholders are `?` on every dialect and are rewritten to
  `$1`, `$2` for Postgres. `route_by()` sends a query to the shard that owns a
  key, by the same rule the ORM uses.
- **`Cache::remember` and `remember_forever`** (`rainier-cache`). A failure is
  never cached: caching an error for five minutes turns one bad second into
  five bad minutes.
- **`Cache::is_shared`**, so a store answers for itself instead of being
  guessed at by name, and **`LockManager::declared_shared()`** for a store
  implemented outside this workspace.
- **`Hasher::dummy_verify`**, for the branch where there is no user — a login
  that returns in a millisecond when the email is unknown and fifty when it is
  known is a working account-enumeration oracle. **`Hasher::unusable`** and
  `is_unusable` give an account that authenticates some other way a stored
  value nothing can match.
- **`build_info!()`** (`rainier-support`), producing a `BuildInfo` with the
  crate's name and version, the commit from `GIT_SHA`/`GITHUB_SHA` if the build
  was told, and the profile.
- **`events.listen_queued::<E, J>()`** (`rainier-framework`), with the
  `FromEvent` trait — a listener that puts a job on the queue instead of doing
  the work inside the request.
- **`Router::describe()`** on an uncompiled router, so `route:list` can answer
  "what routes are there?" without building middleware that may need services
  nothing has bound yet.
- **`OpenApi::describes`, `endpoint`, `described` and `undocumented`**, for
  asserting in a test that every named route carries a description.
- **`Error::request_timeout`, `too_many_requests` and `service_unavailable`**
  (`rainier-support`).
- **`Request::set_method` and `Response::take_body`** (`rainier-http`), the two
  seams the new middleware needed.
- **`ScheduledTask::needs_shared_locks` and
  `Schedule::tasks_needing_shared_locks`** (`rainier-scheduler`), and
  `scheduling::assert_locks_are_shared` / `warn_if_locks_are_not_shared`
  (`rainier-framework`) for asserting it yourself.

### Changed

- **A schedule whose locks are decoration now says so, and `schedule:run`
  refuses in production.** If any task declares `without_overlapping` or
  `on_one_server` while the lock manager is not shared, every process logs it
  at boot — at `error` in production — and `schedule:run` and `schedule:work`
  return a failure there rather than running the task on every machine at
  once. The refusal is in the scheduler rather than in `boot` on purpose: a
  web container refusing to serve HTTP over a scheduling concern would be a
  larger outage than the one being prevented. Previously this was silent, and
  it shipped a real bug in the port.
- **Booting with `CACHE_DRIVER` set to a shared store and no cache built now
  warns.** The same gap between what a deployment believes and what it has, one
  layer down.
- `route:list` and `schedule:list` render through `io::table`, so their columns
  no longer bend on a value containing an accent.
- `LOG_FORMAT` outside its closed set is refused at boot, like a driver name.
- `rainier-middleware` depends on tokio's timer only, rather than the
  workspace's tokio — the `net` feature pulled in mio, which does not build for
  a wasm target.

### Fixed

- `Compress` would have dropped the body of a streaming response: it took the
  body out to inspect it and returned early without putting it back. Caught by
  the test written alongside it, before the middleware shipped.

### Security

- `Hasher::dummy_verify` closes the timing side channel described above. It is
  opt-in — an authentication flow has to call it on the no-such-user branch —
  and `Hasher::verify` now uses it internally when the stored hash is unusable,
  so an account with no password cannot be told apart from a wrong one by how
  fast the answer arrives.

## 1.0.0 - 2026-07-25

First release. Thirty-one crates, published together.

### Added

- **The container and the application.** Bindings, singletons, transients,
  service providers, scoped resolution and the facades.
- **HTTP.** Requests, responses, extractors, uploads, cookies, streaming and
  server-sent events, on hyper.
- **Routing.** Named routes, groups, resource controllers, route-model binding,
  a URL generator, and per-route middleware.
- **Middleware.** A pipeline with global, group and route stages; CORS, throttling,
  trusted proxies, input trimming.
- **The ORM and DBAL.** Entities, repositories, criteria, relationships with
  eager loading that makes N+1 unrepresentable, pagination, a schema builder
  that renders per dialect, and migrations.
- **Drivers.** MySQL, Postgres and SQLite through sea-orm; Cloudflare D1 and
  libSQL over HTTP.
- **Queues.** In-memory, database, Redis streams and Amazon SQS, with retries,
  backoff, unique jobs, batches and a failed-job table.
- **Cache.** In-memory, Redis, Redis Cluster, Memcached and DynamoDB, with locks.
- **Sessions, authentication, hashing, encryption and signed URLs.**
- **Mail**, with a log driver, SMTP and a fake for tests.
- **Notifications** over mail, database, broadcast and the log.
- **Broadcasting**, with channel authorisation and a Redis fan-out.
- **WebSockets**, sharing the HTTP listener.
- **Validation**, with form requests that plug into controller methods.
- **Views**, a directive-based template engine, escaped by default.
- **The console kernel** and the commands an application expects — `serve`,
  `route:list`, `migrate`, `queue:work`, `schedule:run`.
- **A scheduler**, with cron expressions, overlap and single-server guards.
- **Filesystem** — local, S3 and anything S3-shaped.
- **Observability** — Prometheus metrics, an OpenAPI document, and OpenTelemetry
  tracing with W3C context propagation. All three optional and off by default.

[Unreleased]: https://github.com/safewords/rainier-framework/compare/v2.0.0...HEAD
[2.0.0]: https://github.com/safewords/rainier-framework/releases/tag/v2.0.0
