//! The [`Mailer`] — where a mailable becomes a delivered message.

use std::sync::{Arc, Mutex};

use std::time::Instant;

use rainier_events::activity::{has_activity_subscribers, publish_activity_with};
use rainier_events::{Dispatcher, Operation};
use rainier_support::{Error, Result};
use rainier_view::ViewEngine;

use crate::events::MailSent;
use crate::mailable::Mailable;
use crate::message::{Address, Message};
use crate::transport::Transport;

/// Fired before a message is handed to the transport. A listener returning
/// `Err` cancels the send — how a suppression list is enforced.
#[derive(Debug, Clone)]
pub struct MessageSending {
    /// The message about to be sent.
    pub message: Message,
}

/// Published after a message is accepted by the transport.
///
/// Fire-and-forget: its listeners run after the send has returned, on the
/// bus's subscriber threads, and nothing they do reaches the sender.
#[derive(Debug, Clone)]
pub struct MessageSent {
    /// The message that was sent.
    pub message: Message,
}

/// Renders mailables and hands them to a transport.
pub struct Mailer {
    views: Arc<dyn ViewEngine>,
    transport: Arc<dyn Transport>,
    /// Transports beyond the default, by the name a caller or a mailable asks
    /// for. Empty in the common case — one connection needs no names.
    named: std::collections::HashMap<String, Arc<dyn Transport>>,
    /// Set by [`Mailer::via`] for one send, and it outranks a mailable's own
    /// [`Mailable::mailer`]: an instruction at the call site is more specific
    /// than a standing preference on the type.
    forced: Option<String>,
    events: Option<Arc<Dispatcher>>,
    /// The sender applied to any message that does not name one.
    default_from: Option<Address>,
    /// When set, every message is redirected here instead of its recipients.
    always_to: Option<Address>,
    /// `Some` while faking: messages are recorded, never sent.
    recorded: Option<Mutex<Vec<Message>>>,
}

/// The header recording who a redirected message was really for.
pub const ORIGINAL_TO: &str = "X-Rainier-Original-To";

impl Mailer {
    /// A mailer rendering through `views` and delivering through `transport`.
    pub fn new(views: Arc<dyn ViewEngine>, transport: Arc<dyn Transport>) -> Self {
        Self {
            views,
            transport,
            named: std::collections::HashMap::new(),
            forced: None,
            events: None,
            default_from: None,
            always_to: None,
            recorded: None,
        }
    }

    /// Register a transport under a name a mailable or a caller can ask for.
    ///
    /// The mailer built without any of these has one connection and needs no
    /// names, which is the common case and stays the simplest one.
    #[must_use]
    pub fn with_named(mut self, name: impl Into<String>, transport: Arc<dyn Transport>) -> Self {
        self.named.insert(name.into(), transport);
        self
    }

    /// Send the next message through a named transport, whatever the mailable
    /// would have chosen.
    ///
    /// ```ignore
    /// mailer.via("transactional").send(&reset).await?;
    /// ```
    ///
    /// Outranks [`Mailable::mailer`] deliberately: the mailable states a
    /// standing preference, this is an instruction about one send, and the
    /// more specific of the two should win. It is also the escape hatch that
    /// makes a preference safe to state at all — a caller is never stuck with
    /// one.
    #[must_use]
    pub fn via(&self, name: impl Into<String>) -> Self {
        Self {
            views: Arc::clone(&self.views),
            transport: Arc::clone(&self.transport),
            named: self.named.clone(),
            forced: Some(name.into()),
            events: self.events.clone(),
            default_from: self.default_from.clone(),
            always_to: self.always_to.clone(),
            // A `via` view never records: the fake's vector lives on the
            // mailer a test holds, and copying it here would collect sends
            // nobody can read back.
            recorded: None,
        }
    }

    /// The transport a message should go through, and why.
    ///
    /// Refuses an unknown name rather than falling back. Falling back would
    /// mean a transactional message quietly leaving on the bulk connection,
    /// arriving late or rate-limited, with nothing in the result saying it took
    /// the wrong road — the failure would surface as "our password resets are
    /// slow" weeks later.
    fn transport_for(&self, mailable: &dyn Mailable) -> Result<&Arc<dyn Transport>> {
        let requested = self.forced.as_deref().or_else(|| mailable.mailer());

        let Some(name) = requested else { return Ok(&self.transport) };

        self.named.get(name).ok_or_else(|| {
            let mut known: Vec<&str> = self.named.keys().map(String::as_str).collect();
            known.sort_unstable();
            Error::internal(format!(
                "no mailer named `{name}`; registered: {}",
                if known.is_empty() { "none".to_string() } else { known.join(", ") }
            ))
        })
    }

    /// A mailer that **records** messages instead of sending them.
    pub fn fake(views: Arc<dyn ViewEngine>) -> Self {
        Self {
            views,
            transport: Arc::new(crate::transport::MemoryTransport::new()),
            named: std::collections::HashMap::new(),
            forced: None,
            events: None,
            default_from: None,
            always_to: None,
            recorded: Some(Mutex::new(Vec::new())),
        }
    }

    /// Fire [`MessageSending`] (dispatched: a listener can veto the send) and
    /// publish [`MessageSent`] (fire-and-forget) through `events`.
    #[must_use]
    pub fn with_events(mut self, events: Arc<Dispatcher>) -> Self {
        self.events = Some(events);
        self
    }

    /// The sender used when a mailable does not set one.
    #[must_use]
    pub fn with_default_from(mut self, from: Address) -> Self {
        self.default_from = Some(from);
        self
    }

    /// Redirect **every** message to one address.
    ///
    /// A staging safety valve: it is the difference between testing an email
    /// flow against production data and emailing every one of those customers.
    /// The original recipients are recorded in `X-Rainier-Original-To`.
    #[must_use]
    pub fn always_to(mut self, address: Address) -> Self {
        self.always_to = Some(address);
        self
    }

    /// Whether this mailer is recording instead of sending.
    pub fn is_faking(&self) -> bool {
        self.recorded.is_some()
    }

    /// The transport in use.
    pub fn transport(&self) -> &Arc<dyn Transport> {
        &self.transport
    }

    /// Render and deliver a mailable.
    ///
    /// Runs as an [`Operation`] when somebody hears [`MailSent`], so the views
    /// rendered for the message nest under the send.
    pub async fn send(&self, mailable: &dyn Mailable) -> Result<Message> {
        let op = has_activity_subscribers::<MailSent>().then(Operation::new);
        let mut attempt = None;
        let send = async {
            // Resolved here, before the mailable is turned into a `Message`
            // and its own preference is no longer reachable. An unknown name
            // fails now, without a partial send.
            let transport = Arc::clone(self.transport_for(mailable)?);
            let message = self.prepare(mailable)?;
            attempt = Some(Attempt::of(&message, &transport));
            self.deliver_traced(message, transport).await
        };
        let result = match &op {
            Some(op) => op.scope(send).await,
            None => send.await,
        };
        publish_sent(attempt, op.as_ref(), &result);
        result
    }

    /// Render a mailable without sending it — for previewing, and for
    /// asserting on the rendered output in a test.
    pub fn prepare(&self, mailable: &dyn Mailable) -> Result<Message> {
        Ok(self.apply_defaults(self.render(mailable)?))
    }

    /// Render a mailable **without** filling in the sender or applying
    /// `always_to`.
    ///
    /// For a caller that must still change the message before it goes — the
    /// notification mail channel addresses it from the recipient, and doing
    /// that after `always_to` had already rewritten `to` would record the
    /// redirect against an empty address. [`deliver`](Self::deliver) applies
    /// the defaults, so rendering here loses nothing.
    pub fn render(&self, mailable: &dyn Mailable) -> Result<Message> {
        mailable.build(self.views.as_ref())
    }

    /// Fill in the sender and apply `always_to`.
    ///
    /// Called by **both** entry points. It used to be only in `prepare`, which
    /// meant anything assembling its own `Message` and calling
    /// [`deliver`](Self::deliver) — a notification's mail channel, most
    /// obviously — silently bypassed both. The `always_to` half of that is the
    /// serious one: it is the staging safety net, and skipping it means mailing
    /// real customers from a copy of production data.
    ///
    /// Idempotent, so `send`'s prepare-then-deliver does not apply it twice.
    fn apply_defaults(&self, mut message: Message) -> Message {
        if message.envelope.from.is_none() {
            message.envelope.from.clone_from(&self.default_from);
        }

        let Some(always) = &self.always_to else { return message };

        // The header is the marker: if it is there, this has already run and
        // the recipients on the message are the redirect, not the originals.
        if message.headers.iter().any(|(name, _)| name == ORIGINAL_TO) {
            return message;
        }

        let original: Vec<String> =
            message.envelope.recipients().iter().map(|a| a.email.clone()).collect();

        message.envelope.to = vec![always.clone()];
        message.envelope.cc.clear();
        message.envelope.bcc.clear();
        message.with_header(ORIGINAL_TO, original.join(", "))
    }

    /// Deliver an already-assembled message.
    ///
    /// Applies the configured sender and `always_to` first, so a caller that
    /// built its own `Message` gets the same treatment as one that went through
    /// a [`Mailable`].
    pub async fn deliver(&self, message: Message) -> Result<Message> {
        // The default, or whatever `via` forced. A caller holding only a
        // `Message` has no mailable left to ask, which is why `send` resolves
        // the choice while it still can.
        let transport = Arc::clone(&self.transport);
        let op = has_activity_subscribers::<MailSent>().then(Operation::new);
        let attempt = Attempt::of(&message, &transport);
        let send = self.deliver_traced(message, transport);
        let result = match &op {
            Some(op) => op.scope(send).await,
            None => send.await,
        };
        publish_sent(Some(attempt), op.as_ref(), &result);
        result
    }

    /// The send, in a `mail.send` span when `telemetry` is on.
    async fn deliver_traced(
        &self,
        message: Message,
        transport: Arc<dyn Transport>,
    ) -> Result<Message> {
        // How many recipients and attachments — never who, and never what. An
        // address is personal data, and a subject line very often is too.
        #[cfg(feature = "telemetry")]
        {
            let span = rainier_support::span!(
                "mail.send",
                otel.name = %format!("mail {}", transport.name()),
                mail.transport = transport.name(),
                mail.recipients = message.envelope.to.len()
                    + message.envelope.cc.len()
                    + message.envelope.bcc.len(),
                mail.attachments = message.attachments.len(),
            );
            let traced = span.clone();
            return tracing::Instrument::instrument(
                async move {
                    rainier_support::telemetry::record_result(
                        &traced,
                        self.deliver_untraced(message, transport).await,
                    )
                },
                span,
            )
            .await;
        }

        #[cfg(not(feature = "telemetry"))]
        self.deliver_untraced(message, transport).await
    }

    async fn deliver_untraced(
        &self,
        message: Message,
        transport: Arc<dyn Transport>,
    ) -> Result<Message> {
        let message = self.apply_defaults(message);
        message.validate()?;

        // The `sending` hook runs before validation's counterpart — the
        // transport — so a listener can veto a message that would otherwise
        // have gone out.
        if let Some(events) = &self.events {
            events
                .dispatch(MessageSending { message: message.clone() })
                .await
                .map_err(|e| Error::internal(format!("the message was not sent: {e}")))?;
        }

        if let Some(recorded) = &self.recorded {
            recorded.lock().expect("recorder lock poisoned").push(message.clone());
            return Ok(message);
        }

        transport.send(&message).await?;

        if let Some(events) = &self.events {
            // Sent is past tense: the message has gone, so nothing a listener
            // does — fails, stalls — reaches the send. Published, not
            // dispatched: listeners run after `deliver` has returned.
            events.publish_with(|| MessageSent { message: message.clone() });
        }

        Ok(message)
    }

    // --- assertions (faking) -----------------------------------------------

    /// Every recorded message. Always empty unless faking.
    pub fn sent(&self) -> Vec<Message> {
        match &self.recorded {
            Some(recorded) => recorded.lock().expect("recorder lock poisoned").clone(),
            None => Vec::new(),
        }
    }

    /// Recorded messages addressed to `email`.
    pub fn sent_to(&self, email: &str) -> Vec<Message> {
        self.sent()
            .into_iter()
            .filter(|message| {
                message.envelope.recipients().iter().any(|address| address.email == email)
            })
            .collect()
    }

    /// Panic unless a message was sent to `email`.
    ///
    /// # Panics
    ///
    /// If none was, or the mailer is not faking — which would otherwise make
    /// every assertion pass vacuously.
    pub fn assert_sent_to(&self, email: &str) {
        self.require_faking("assert_sent_to");
        assert!(
            !self.sent_to(email).is_empty(),
            "expected a message to `{email}`, but the recipients were {:?}",
            self.sent()
                .iter()
                .flat_map(|m| m.envelope.recipients().into_iter().map(|a| a.email.clone()))
                .collect::<Vec<_>>()
        );
    }

    /// Panic unless exactly `times` messages were sent.
    ///
    /// # Panics
    ///
    /// If the count differs, or the mailer is not faking.
    pub fn assert_sent_times(&self, times: usize) {
        self.require_faking("assert_sent_times");
        let actual = self.sent().len();
        assert_eq!(actual, times, "expected {times} message(s) to be sent, but {actual} were");
    }

    /// Panic if anything was sent.
    ///
    /// # Panics
    ///
    /// If something was, or the mailer is not faking.
    pub fn assert_nothing_sent(&self) {
        self.require_faking("assert_nothing_sent");
        assert!(self.sent().is_empty(), "expected no mail, but {} was sent", self.sent().len());
    }

    fn require_faking(&self, method: &str) {
        assert!(
            self.is_faking(),
            "`{method}` needs a faking mailer — build it with `Mailer::fake()`, otherwise \
             nothing is recorded and the assertion is meaningless"
        );
    }
}

/// What [`MailSent`] reports about one delivery, taken as it starts.
struct Attempt {
    transport: Arc<dyn Transport>,
    recipients: usize,
    attachments: usize,
    started: Instant,
}

impl Attempt {
    fn of(message: &Message, transport: &Arc<dyn Transport>) -> Self {
        Self {
            transport: Arc::clone(transport),
            recipients: message.envelope.to.len()
                + message.envelope.cc.len()
                + message.envelope.bcc.len(),
            attachments: message.attachments.len(),
            started: Instant::now(),
        }
    }
}

/// Publish [`MailSent`] for a delivery that was attempted — outside the
/// send's own [`Operation`], whose parent it is.
fn publish_sent(attempt: Option<Attempt>, op: Option<&Operation>, result: &Result<Message>) {
    let Some(attempt) = attempt else { return };
    publish_activity_with(|| MailSent {
        transport: attempt.transport.name().to_string(),
        recipients: attempt.recipients,
        attachments: attempt.attachments,
        duration: attempt.started.elapsed(),
        error_type: result.as_ref().err().map(|e| e.kind().name()),
        operation: op.map(Operation::id),
    });
}

impl std::fmt::Debug for Mailer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mailer")
            .field("transport", &self.transport.name())
            .field("faking", &self.is_faking())
            .field("always_to", &self.always_to)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod deliver_defaults_tests {
    use super::*;
    use crate::message::{Address, Envelope, Message};
    use rainier_view::MemoryEngine;

    fn message_to(recipient: &str) -> Message {
        let mut envelope = Envelope::new("Subject");
        envelope.to.push(Address::new(recipient));

        let mut message = Message::new(envelope);
        message.text = Some("body".into());
        message
    }

    #[cfg(feature = "telemetry")]
    #[tokio::test]
    async fn a_delivery_is_a_span_that_counts_recipients_and_names_none() {
        use rainier_support::telemetry::testing::Recorder;

        let recorder = Recorder::new();
        let _guard = recorder.install();
        let mailer = Mailer::fake(Arc::new(MemoryEngine::new()))
            .with_default_from(Address::new("noreply@example.com"));

        mailer.deliver(message_to("ada@example.com")).await.unwrap();

        let span = recorder.span("mail.send");
        assert_eq!(span.field("mail.recipients"), Some("1"));
        assert!(span.field("mail.transport").is_some());
        assert!(!recorder.everything().contains("ada@example.com"));
        assert!(!recorder.everything().contains("Subject"), "nor the subject line");
    }

    #[tokio::test]
    async fn deliver_fills_in_the_configured_sender() {
        // Anything that assembles its own `Message` — a notification's mail
        // channel — goes through `deliver` rather than `prepare`, and used to
        // miss this entirely.
        let mailer = Mailer::fake(Arc::new(MemoryEngine::new()))
            .with_default_from(Address::new("noreply@example.com"));

        mailer.deliver(message_to("ada@example.com")).await.unwrap();

        assert_eq!(mailer.sent()[0].envelope.from.as_ref().unwrap().email, "noreply@example.com");
    }

    #[tokio::test]
    async fn deliver_honours_always_to() {
        // The serious half. `always_to` is the staging safety net, and a
        // message that skipped it goes to the real customer in the copied
        // database.
        let mailer = Mailer::fake(Arc::new(MemoryEngine::new()))
            .with_default_from(Address::new("noreply@example.com"))
            .always_to(Address::new("dev@example.com"));

        mailer.deliver(message_to("customer@example.com")).await.unwrap();

        let sent = &mailer.sent()[0];
        assert_eq!(sent.envelope.to.len(), 1);
        assert_eq!(sent.envelope.to[0].email, "dev@example.com");
        assert!(
            sent.headers.iter().any(|(n, v)| n == ORIGINAL_TO && v == "customer@example.com"),
            "the real recipient should be recorded: {:?}",
            sent.headers
        );
    }

    #[tokio::test]
    async fn applying_the_defaults_twice_does_not_lose_the_original_recipient() {
        // `send` is prepare-then-deliver, so the redirect runs twice. Without
        // the guard the second pass would record the *redirected* address as
        // the original.
        let mailer = Mailer::fake(Arc::new(MemoryEngine::new()))
            .with_default_from(Address::new("noreply@example.com"))
            .always_to(Address::new("dev@example.com"));

        let once = mailer.apply_defaults(message_to("customer@example.com"));
        let twice = mailer.apply_defaults(once);

        let recorded: Vec<&String> =
            twice.headers.iter().filter(|(n, _)| n == ORIGINAL_TO).map(|(_, v)| v).collect();

        assert_eq!(recorded, vec!["customer@example.com"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Content, Envelope};
    use crate::transport::MemoryTransport;
    use rainier_view::MemoryEngine;

    struct Welcome {
        to: String,
        from: Option<String>,
    }

    impl Welcome {
        fn to(to: &str) -> Self {
            Self { to: to.into(), from: Some("app@example.com".into()) }
        }
        fn without_sender(to: &str) -> Self {
            Self { to: to.into(), from: None }
        }
    }

    impl Mailable for Welcome {
        fn envelope(&self) -> Envelope {
            let mut envelope = Envelope::new("Welcome").to(self.to.clone());
            if let Some(from) = &self.from {
                envelope = envelope.from(from.clone());
            }
            envelope
        }
        fn content(&self) -> Result<Content> {
            Ok(Content::text("Hello!"))
        }
    }

    fn views() -> Arc<dyn ViewEngine> {
        Arc::new(MemoryEngine::new())
    }

    fn mailer_with(transport: Arc<MemoryTransport>) -> Mailer {
        Mailer::new(views(), transport)
    }

    #[tokio::test]
    async fn sending_hands_the_message_to_the_transport() {
        let transport = Arc::new(MemoryTransport::new());
        let mailer = mailer_with(Arc::clone(&transport));

        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();

        assert_eq!(transport.count(), 1);
        assert_eq!(transport.sent()[0].envelope.subject, "Welcome");
    }

    #[tokio::test]
    async fn the_default_sender_fills_in_when_a_mailable_omits_one() {
        let transport = Arc::new(MemoryTransport::new());
        let mailer = mailer_with(Arc::clone(&transport))
            .with_default_from(Address::named("noreply@example.com", "Rainier"));

        mailer.send(&Welcome::without_sender("ada@example.com")).await.unwrap();

        assert_eq!(
            transport.sent()[0].envelope.from.as_ref().unwrap().email,
            "noreply@example.com"
        );
    }

    #[tokio::test]
    async fn a_mailables_own_sender_wins_over_the_default() {
        let transport = Arc::new(MemoryTransport::new());
        let mailer = mailer_with(Arc::clone(&transport))
            .with_default_from(Address::new("noreply@example.com"));

        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();
        assert_eq!(transport.sent()[0].envelope.from.as_ref().unwrap().email, "app@example.com");
    }

    #[tokio::test]
    async fn an_undeliverable_message_never_reaches_the_transport() {
        let transport = Arc::new(MemoryTransport::new());
        let mailer = mailer_with(Arc::clone(&transport));

        // No sender configured anywhere.
        let err = mailer.send(&Welcome::without_sender("ada@example.com")).await.unwrap_err();
        assert!(err.message().contains("sender"), "{}", err.message());
        assert_eq!(transport.count(), 0);
    }

    #[tokio::test]
    async fn a_transport_failure_surfaces() {
        let mailer = Mailer::new(views(), Arc::new(MemoryTransport::failing("smtp down")));
        let err = mailer.send(&Welcome::to("ada@example.com")).await.unwrap_err();
        assert!(err.message().contains("smtp down"), "{}", err.message());
    }

    #[tokio::test]
    async fn always_to_redirects_every_recipient_and_records_the_originals() {
        struct ManyRecipients;
        impl Mailable for ManyRecipients {
            fn envelope(&self) -> Envelope {
                Envelope::new("Bulk")
                    .from("app@example.com")
                    .to("a@example.com")
                    .cc("b@example.com")
                    .bcc("c@example.com")
            }
            fn content(&self) -> Result<Content> {
                Ok(Content::text("hi"))
            }
        }

        let transport = Arc::new(MemoryTransport::new());
        let mailer =
            mailer_with(Arc::clone(&transport)).always_to(Address::new("staging@example.com"));

        mailer.send(&ManyRecipients).await.unwrap();

        let sent = &transport.sent()[0];
        assert_eq!(sent.envelope.recipients().len(), 1);
        assert_eq!(sent.envelope.to[0].email, "staging@example.com");
        assert!(sent.envelope.cc.is_empty());
        assert!(sent.envelope.bcc.is_empty());

        let original = sent.headers.iter().find(|(name, _)| name == "X-Rainier-Original-To");
        let (_, value) = original.expect("the originals should be recorded");
        assert!(value.contains("a@example.com"), "{value}");
        assert!(value.contains("c@example.com"), "{value}");
    }

    #[tokio::test]
    async fn a_sending_listener_can_veto_the_message() {
        let transport = Arc::new(MemoryTransport::new());
        let events = Arc::new(Dispatcher::new());
        events.listen(|event: Arc<MessageSending>| async move {
            if event.message.envelope.to.iter().any(|a| a.email.ends_with("@blocked.test")) {
                return Err(Error::internal("recipient is suppressed"));
            }
            Ok(())
        });

        let mailer = mailer_with(Arc::clone(&transport)).with_events(events);

        let err = mailer.send(&Welcome::to("ada@blocked.test")).await.unwrap_err();
        assert!(err.message().contains("suppressed"), "{}", err.message());
        assert_eq!(transport.count(), 0, "a vetoed message must not be sent");

        assert!(mailer.send(&Welcome::to("ada@example.com")).await.is_ok());
        assert_eq!(transport.count(), 1);
    }

    #[tokio::test]
    async fn a_failing_sent_listener_does_not_fail_the_send() {
        // The message has already gone; there is nothing to undo.
        let transport = Arc::new(MemoryTransport::new());
        let events = Arc::new(Dispatcher::new());
        events.listen(|_: Arc<MessageSent>| async { Err(Error::internal("metrics down")) });

        let mailer = mailer_with(Arc::clone(&transport)).with_events(events);

        assert!(mailer.send(&Welcome::to("ada@example.com")).await.is_ok());
        assert_eq!(transport.count(), 1);
    }

    #[tokio::test]
    async fn a_sent_listener_hears_the_message_after_the_send_returns() {
        let transport = Arc::new(MemoryTransport::new());
        let events = Arc::new(Dispatcher::new());
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = Arc::clone(&heard);
        events.on::<MessageSent>().run_sync(move |sent, _| {
            h.lock().unwrap().push(sent.message.envelope.to[0].email.clone());
            Ok(())
        });

        let mailer = mailer_with(Arc::clone(&transport)).with_events(Arc::clone(&events));
        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();
        events.settled().await;

        assert_eq!(*heard.lock().unwrap(), vec!["ada@example.com".to_string()]);
    }

    /// Records the context each view is rendered in.
    struct Watching(Mutex<Vec<Option<u64>>>);

    impl ViewEngine for Watching {
        fn render(&self, _: &str, _: &serde_json::Value) -> Result<String> {
            self.0.lock().unwrap().push(rainier_events::Context::current().parent());
            Ok("<p>Hi</p>".into())
        }
        fn exists(&self, _: &str) -> bool {
            true
        }
    }

    struct Viewed;

    impl Mailable for Viewed {
        fn envelope(&self) -> Envelope {
            Envelope::new("Viewed").to("ada@example.com").from("app@example.com")
        }
        fn content(&self) -> Result<Content> {
            Content::view("mail.viewed", serde_json::json!({}))
        }
    }

    /// Each `MailSent` heard, with the operation it was published inside.
    type Heard = Arc<Mutex<Vec<(MailSent, Option<u64>)>>>;

    fn activities(events: &Arc<Dispatcher>) -> Heard {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        events.on::<MailSent>().run_sync(move |sent, cx| {
            s.lock().unwrap().push(((*sent).clone(), cx.parent()));
            Ok(())
        });
        seen
    }

    #[tokio::test]
    async fn a_send_publishes_mail_sent_with_the_spans_fields() {
        use rainier_events::Activity;

        let events = Arc::new(Dispatcher::new());
        let _bus = rainier_events::set_default(Arc::clone(&events));
        let seen = activities(&events);
        let mailer = mailer_with(Arc::new(MemoryTransport::new()));

        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();
        events.settled().await;

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let (sent, parent) = &seen[0];
        assert_eq!(*parent, None, "the send's own event is not inside its operation");
        assert!(sent.operation.is_some());
        assert!(!sent.failed());
        assert_eq!(sent.kind(), "mail.send");
        let fields = sent.collect_fields();
        assert_eq!(fields.text("otel.name"), Some("mail memory"));
        assert_eq!(fields.text("mail.transport"), Some("memory"));
        assert_eq!(fields.get("mail.recipients"), Some(&rainier_events::Value::U64(1)));
        assert_eq!(fields.get("mail.attachments"), Some(&rainier_events::Value::U64(0)));
        assert!(fields.get("otel.status_code").is_none());
        assert!(fields.get("mail.subject").is_none(), "never what the message said");
    }

    #[tokio::test]
    async fn a_failed_send_is_a_failed_mail_sent() {
        use rainier_events::Activity;

        let events = Arc::new(Dispatcher::new());
        let _bus = rainier_events::set_default(Arc::clone(&events));
        let seen = activities(&events);
        let mailer = Mailer::fake(views());

        assert!(mailer.send(&Welcome::without_sender("ada@example.com")).await.is_err());
        events.settled().await;

        let seen = seen.lock().unwrap();
        let fields = seen[0].0.collect_fields();
        assert!(seen[0].0.failed());
        assert_eq!(fields.text("otel.status_code"), Some("ERROR"));
        assert!(fields.text("error.type").is_some());
    }

    #[tokio::test]
    async fn the_views_a_send_renders_run_inside_its_operation() {
        let events = Arc::new(Dispatcher::new());
        let _bus = rainier_events::set_default(Arc::clone(&events));
        let seen = activities(&events);
        let engine = Arc::new(Watching(Mutex::new(Vec::new())));
        let mailer = Mailer::new(engine.clone(), Arc::new(MemoryTransport::new()));

        mailer.send(&Viewed).await.unwrap();
        events.settled().await;

        let op = seen.lock().unwrap()[0].0.operation;
        assert!(op.is_some());
        assert_eq!(*engine.0.lock().unwrap(), vec![op]);
    }

    #[tokio::test]
    async fn nobody_listening_means_no_operation_and_no_event() {
        let events = Arc::new(Dispatcher::new());
        let _bus = rainier_events::set_default(Arc::clone(&events));
        let engine = Arc::new(Watching(Mutex::new(Vec::new())));
        let mailer = Mailer::new(engine.clone(), Arc::new(MemoryTransport::new()));

        assert!(!rainier_events::activity::has_activity_subscribers::<MailSent>());
        mailer.send(&Viewed).await.unwrap();

        assert_eq!(*engine.0.lock().unwrap(), vec![None], "no operation was opened");
    }

    #[tokio::test]
    async fn prepare_renders_without_sending() {
        let transport = Arc::new(MemoryTransport::new());
        let mailer = mailer_with(Arc::clone(&transport));

        let message = mailer.prepare(&Welcome::to("ada@example.com")).unwrap();
        assert_eq!(message.text.as_deref(), Some("Hello!"));
        assert_eq!(transport.count(), 0);
    }

    #[tokio::test]
    async fn a_fake_records_instead_of_sending() {
        let mailer = Mailer::fake(views());

        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();
        mailer.send(&Welcome::to("grace@example.com")).await.unwrap();

        mailer.assert_sent_times(2);
        mailer.assert_sent_to("ada@example.com");
        assert_eq!(mailer.sent_to("nobody@example.com").len(), 0);
    }

    #[tokio::test]
    async fn a_fake_still_validates_the_message() {
        let mailer = Mailer::fake(views());
        assert!(mailer.send(&Welcome::without_sender("ada@example.com")).await.is_err());
        mailer.assert_nothing_sent();
    }

    #[tokio::test]
    #[should_panic(expected = "needs a faking mailer")]
    async fn assertions_refuse_to_pass_vacuously() {
        let mailer = Mailer::new(views(), Arc::new(MemoryTransport::new()));
        mailer.send(&Welcome::to("ada@example.com")).await.unwrap();
        mailer.assert_nothing_sent();
    }

    /// A mailable that insists on a named connection.
    struct Receipt {
        mailer: Option<&'static str>,
    }

    impl Mailable for Receipt {
        fn envelope(&self) -> Envelope {
            Envelope::new("Receipt").from("shop@example.test").to("buyer@example.test")
        }

        fn content(&self) -> Result<Content> {
            Ok(Content::text("thanks"))
        }

        fn mailer(&self) -> Option<&str> {
            self.mailer
        }
    }

    fn mailer_with_named() -> (Mailer, Arc<MemoryTransport>, Arc<MemoryTransport>) {
        let default = Arc::new(MemoryTransport::new());
        let bulk = Arc::new(MemoryTransport::new());
        let mailer = Mailer::new(Arc::new(MemoryEngine::new()), default.clone())
            .with_named("bulk", bulk.clone());
        (mailer, default, bulk)
    }

    #[tokio::test]
    async fn a_mailable_that_names_no_mailer_takes_the_default() {
        let (mailer, default, bulk) = mailer_with_named();

        mailer.send(&Receipt { mailer: None }).await.unwrap();

        assert_eq!(default.sent().len(), 1);
        assert_eq!(bulk.sent().len(), 0);
    }

    #[tokio::test]
    async fn a_mailable_can_choose_its_own_connection() {
        let (mailer, default, bulk) = mailer_with_named();

        mailer.send(&Receipt { mailer: Some("bulk") }).await.unwrap();

        assert_eq!(bulk.sent().len(), 1);
        assert_eq!(default.sent().len(), 0, "the default must not also receive it");
    }

    #[tokio::test]
    async fn via_outranks_the_mailables_own_choice() {
        // The mailable states a standing preference; `via` is an instruction
        // about this send. The more specific one wins, and this is also what
        // makes stating a preference safe — a caller is never stuck with it.
        let (mailer, default, bulk) = mailer_with_named();

        mailer.via("bulk").send(&Receipt { mailer: None }).await.unwrap();
        assert_eq!(bulk.sent().len(), 1);

        let (mailer, default2, bulk2) = mailer_with_named();
        mailer.via("bulk").send(&Receipt { mailer: Some("bulk") }).await.unwrap();
        assert_eq!(bulk2.sent().len(), 1);
        assert_eq!(default2.sent().len(), 0);
        assert_eq!(default.sent().len(), 0);
    }

    #[tokio::test]
    async fn an_unknown_mailer_is_refused_rather_than_falling_back() {
        // The property worth having. A fallback would put a transactional
        // message on the bulk connection — late, possibly rate-limited, and
        // with nothing in the result saying it took the wrong road. The
        // failure would surface weeks later as "our password resets are slow".
        let (mailer, default, _bulk) = mailer_with_named();

        let error = mailer
            .send(&Receipt { mailer: Some("typo") })
            .await
            .expect_err("an unknown mailer name cannot be guessed at");

        assert!(error.message().contains("typo"), "{}", error.message());
        assert!(error.message().contains("bulk"), "it should list what is registered");
        assert_eq!(default.sent().len(), 0, "nothing may go out on the wrong connection");
    }
}
