//! [`SqsQueue`] — the [`Queue`] port over an [`SqsClient`].

use std::time::Duration;

use rainier_drivers::{AwsConnector, SqsClient, SqsMessage};
use rainier_events::report::{FailureEvent, QueueMessageDiscarded, QueueOperationFailed};
use rainier_events::Exception;
use rainier_support::{BoxFuture, Error, Result};

use crate::job::QueuedJob;
use crate::queue::Queue;

/// Jobs on Amazon SQS.
///
/// An **adapter**: the SQS knowledge — its operations, its limits, that changing
/// a visibility timeout is how a message gets released — lives in
/// [`rainier-drivers`](rainier_drivers). What is decided here is queue policy:
/// how a job is serialised, where the receipt handle rides, and what an attempt
/// count means.
///
/// SQS's model is **already** reserve-then-acknowledge, which is why it fits the
/// port with no claim protocol of its own: a received message goes invisible for
/// its visibility timeout and stays in the queue unless deleted, so a worker that
/// dies mid-job lets the timeout lapse and the message comes back.
///
/// ```no_run
/// use rainier_drivers::AwsConnector;
/// use rainier_queue::SqsQueue;
///
/// # async fn run() -> rainier_support::Result<()> {
/// let queue = SqsQueue::new(
///     &AwsConnector::from_env().await,
///     "https://sqs.eu-west-2.amazonaws.com/123456789012/jobs",
/// );
/// # let _ = queue; Ok(()) }
/// ```
///
/// ## What it declines to pretend
///
/// **`size` is approximate**, because SQS has no exact count to give.
///
/// **There is no failed-job store.** [`fail`](Queue::fail) deletes and logs, since
/// SQS's own answer is a **redrive policy**: configure a dead-letter queue and SQS
/// moves exhausted messages there. A second mechanism here would disagree with
/// the first.
pub struct SqsQueue {
    client: SqsClient,
    visibility: Duration,
    wait_time: Duration,
}

impl SqsQueue {
    /// Jobs on the queue at `queue_url`.
    pub fn new(connector: &AwsConnector, queue_url: impl Into<String>) -> Self {
        Self::with_client(SqsClient::new(connector, queue_url))
    }

    /// How long a message stays invisible when a connection does not say.
    ///
    /// Public, and read by [`ConnectionConfig`](crate::ConnectionConfig) rather
    /// than copied into it: the check that a visibility timeout outlives the
    /// worker's timeout is worthless if it compares against a stale duplicate
    /// of this number.
    pub const DEFAULT_VISIBILITY: Duration = Duration::from_secs(90);

    /// Use a client you already have.
    #[must_use]
    pub fn with_client(client: SqsClient) -> Self {
        Self { client, visibility: Self::DEFAULT_VISIBILITY, wait_time: Duration::ZERO }
    }

    /// How long a received message stays invisible.
    ///
    /// Must exceed how long a job takes, or a second worker picks it up while the
    /// first is still running it — the one reliable way to get a job executed
    /// twice.
    #[must_use]
    pub fn with_visibility_timeout(mut self, visibility: Duration) -> Self {
        self.visibility = visibility;
        self
    }

    /// Wait up to this long for a message rather than returning immediately.
    ///
    /// **Long polling, and worth turning on.** At zero, a worker on an empty
    /// queue makes a billed request every time round its loop; at twenty seconds
    /// it makes one. The driver caps it at SQS's maximum.
    #[must_use]
    pub fn with_wait_time(mut self, wait_time: Duration) -> Self {
        self.wait_time = wait_time;
        self
    }

    /// The queue's URL.
    #[must_use]
    pub fn queue_url(&self) -> &str {
        self.client.queue_url()
    }

    /// The client, for an operation this port does not expose.
    #[must_use]
    pub fn client(&self) -> &SqsClient {
        &self.client
    }
}

impl Queue for SqsQueue {
    fn name(&self) -> &str {
        "sqs"
    }

    /// Send a payload with no job envelope — see [`Queue::push_raw`].
    ///
    /// `queue` is ignored: this driver is bound to the one `queue_url` it was
    /// constructed with, so the destination is already decided. An application
    /// pushing to a *different* queue builds a second `SqsQueue` for it, which
    /// is the honest way to say "somewhere else" rather than passing a name
    /// that would be silently disregarded.
    fn push_raw<'a>(&'a self, queue: &'a str, payload: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let _ = queue;
            self.client.send(payload, Duration::ZERO).await?;
            Ok(())
        })
    }

    fn push(&self, job: QueuedJob) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            let delay = job
                .available_at
                .signed_duration_since(chrono::Utc::now())
                .to_std()
                .unwrap_or(Duration::ZERO);

            self.client.send(&serde_json::to_string(&job)?, delay).await?;

            // SQS assigns its own message id, deliberately not returned: the
            // job's id is inside the body and is what the application knows it
            // by, so returning SQS's would leave a caller unable to correlate.
            Ok(job.id)
        })
    }

    fn reserve<'a>(&'a self, queue: &'a str) -> BoxFuture<'a, Result<Option<QueuedJob>>> {
        Box::pin(async move {
            // The queue name only labels reports: an SQS queue *is* a URL, so
            // one `SqsQueue` serves one queue. A worker wanting several names wants
            // several instances, which is also how SQS priorities are done.
            let Some(message) = self.client.receive(self.visibility, self.wait_time).await? else {
                return Ok(None);
            };

            let mut job: QueuedJob = match decode_message(queue, self.queue_url(), &message) {
                Ok(job) => job,
                Err(discarded) => {
                    // A message we cannot parse is not a job. Leaving it would
                    // have every poll return it forever; deleting it loses
                    // whatever it was. Reporting loudly and deleting is the
                    // lesser evil, and a redrive policy is the real answer.
                    tracing::error!(
                        error = %discarded.exception,
                        "discarding an unparseable SQS message"
                    );
                    crate::reporting::report(*discarded).await;

                    // Not fatal to the reserve: an undeleted message comes back
                    // after its visibility timeout and is discarded again. But
                    // said, because until one delete works it comes back
                    // forever.
                    if let Err(e) = self.client.delete(&message.receipt_handle).await {
                        tracing::error!(error = %e.message(), "could not delete a discarded SQS message");
                        crate::reporting::report(
                            QueueOperationFailed::new(
                                crate::reporting::snapshot(&e),
                                Some("sqs".to_string()),
                                Some(queue.to_string()),
                                "delete_discarded",
                                None,
                            )
                            .with_extra("queue_url", self.queue_url()),
                        )
                        .await;
                    }
                    return Ok(None);
                }
            };

            // The handle is valid only for this receive, so it rides on the job.
            // On the job, not in its payload. Writing it into the payload
            // rewrote the job: `payload[key] = value` promotes a `Value::Null`
            // — what a unit-struct job serialises to — into an object, and the
            // job then failed to deserialise into its own type on every
            // attempt. Same fault the Redis driver had; same fix.
            job.delivery_handle = Some(message.receipt_handle.clone());

            // SQS's delivery count is authoritative: it counts deliveries to
            // workers that died without recording anything.
            job.attempts = message.receive_count;

            Ok(Some(job))
        })
    }

    fn acknowledge<'a>(&'a self, job: &'a QueuedJob) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.client.delete(receipt_handle(job)?).await })
    }

    fn release<'a>(&'a self, job: &'a QueuedJob, delay: Duration) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move { self.client.change_visibility(receipt_handle(job)?, delay).await })
    }

    fn fail<'a>(&'a self, job: &'a QueuedJob, error: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            tracing::error!(
                job = %job.name,
                id = %job.id,
                attempts = job.attempts,
                %error,
                "a job failed after its last attempt; configure a dead-letter queue to keep it"
            );

            self.client.delete(receipt_handle(job)?).await
        })
    }

    fn size<'a>(&'a self, _queue: &'a str) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move { self.client.approximate_size().await })
    }

    fn clear<'a>(&'a self, _queue: &'a str) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move {
            // Purging is allowed once a minute and takes up to a minute, so the
            // count before it is the best answer available — and it is
            // approximate.
            let before = self.client.approximate_size().await.unwrap_or(0);
            self.client.purge().await?;
            Ok(before)
        })
    }
}

impl std::fmt::Debug for SqsQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqsQueue")
            .field("queue_url", &self.queue_url())
            .field("visibility", &self.visibility)
            .field("wait_time", &self.wait_time)
            .finish_non_exhaustive()
    }
}

/// The receipt handle [`reserve`](Queue::reserve) put on the job.
/// Read a received message as a job, or say why it is being discarded.
///
/// No `message_id`: what the client hands over is the receipt handle, which
/// is valid for one receive and identifies nothing afterwards.
fn decode_message(
    queue: &str,
    queue_url: &str,
    message: &SqsMessage,
) -> std::result::Result<QueuedJob, Box<QueueMessageDiscarded>> {
    serde_json::from_str(&message.body).map_err(|e| {
        Box::new(
            QueueMessageDiscarded::new(Exception::from_std(&e), "sqs", queue, None)
                .with_extra("queue_url", queue_url)
                .with_extra("receive_count", message.receive_count),
        )
    })
}

fn receipt_handle(job: &QueuedJob) -> Result<&str> {
    job.delivery_handle.as_deref().ok_or_else(|| {
        // Reachable only if a job was constructed rather than reserved, which is
        // a programming error rather than an SQS one.
        Error::internal("this job carries no SQS receipt handle, so it was not reserved from SQS")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const URL: &str = "https://sqs.eu-west-2.amazonaws.com/123456789012/jobs";

    async fn queue() -> SqsQueue {
        SqsQueue::new(&AwsConnector::with_credentials("id", "secret", "eu-west-2").await, URL)
    }

    fn job() -> QueuedJob {
        QueuedJob {
            id: "job-1".to_string(),
            name: "test.job".to_string(),
            queue: "default".to_string(),
            payload: json!({ "x": 1 }),
            attempts: 0,
            max_attempts: 3,
            available_at: chrono::Utc::now(),
            created_at: chrono::Utc::now(),
            unique_key: None,
            delivery_handle: None,
            traceparent: None,
        }
    }

    #[tokio::test]
    async fn the_driver_is_named() {
        let queue = queue().await;
        assert_eq!(queue.name(), "sqs");
        assert_eq!(queue.queue_url(), URL);
    }

    #[tokio::test]
    async fn the_timings_are_configurable() {
        let queue = queue()
            .await
            .with_visibility_timeout(Duration::from_secs(600))
            .with_wait_time(Duration::from_secs(20));

        assert_eq!(queue.visibility, Duration::from_secs(600));
        assert_eq!(queue.wait_time, Duration::from_secs(20));
    }

    fn message(body: &str) -> SqsMessage {
        SqsMessage {
            body: body.to_string(),
            receipt_handle: "AQEB-handle".to_string(),
            receive_count: 2,
        }
    }

    #[test]
    fn an_unparseable_message_becomes_a_discard_naming_the_queue() {
        let discarded = *decode_message("default", URL, &message("not a job")).unwrap_err();

        assert_eq!(discarded.connection, "sqs");
        assert_eq!(discarded.queue, "default");
        assert_eq!(discarded.message_id, None, "a receipt handle is not an id");
        assert_eq!(discarded.meta.extra["queue_url"], URL);
        assert_eq!(discarded.meta.extra["receive_count"], 2);
        assert!(!discarded.exception.message.is_empty());
    }

    #[test]
    fn a_job_message_decodes() {
        let body = serde_json::to_string(&job()).unwrap();
        assert_eq!(decode_message("default", URL, &message(&body)).unwrap().id, "job-1");
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_discard_reaches_the_process_wide_reporter() {
        let capture = rainier_events::report::capture();
        let discarded = *decode_message("sqs-discard-test", URL, &message("{")).unwrap_err();
        crate::reporting::report(discarded).await;

        assert!(capture.reports().into_iter().any(|r| matches!(
            &r.failure,
            rainier_events::Failure::QueueMessageDiscarded(d) if d.queue == "sqs-discard-test"
        )));
    }

    #[test]
    fn a_job_without_a_receipt_handle_cannot_be_acknowledged() {
        // Reachable only by constructing a job rather than reserving one, which
        // is a programming error and says so.
        let err = receipt_handle(&job()).unwrap_err();
        assert!(err.message().contains("not reserved from SQS"), "{}", err.message());
    }

    #[test]
    fn a_reserved_job_carries_its_handle() {
        let mut reserved = job();
        reserved.delivery_handle = Some("AQEB-handle".to_string());

        assert_eq!(receipt_handle(&reserved).unwrap(), "AQEB-handle");
    }

    #[test]
    fn a_job_round_trips_through_its_serialised_body() {
        // The body is the whole job, so a worker in another process reconstructs
        // exactly what was pushed.
        let original = job();
        let decoded: QueuedJob =
            serde_json::from_str(&serde_json::to_string(&original).unwrap()).unwrap();

        assert_eq!(decoded.id, original.id);
        assert_eq!(decoded.name, original.name);
        assert_eq!(decoded.max_attempts, original.max_attempts);
    }

    // The operations need a live queue. Run with:
    //   cargo test -p rainier-queue --features sqs -- --ignored
    // against a queue named by RAINIER_TEST_QUEUE_URL.
    #[tokio::test]
    #[ignore = "needs a live SQS queue"]
    async fn a_job_round_trips_through_sqs() {
        let url = std::env::var("RAINIER_TEST_QUEUE_URL").expect("RAINIER_TEST_QUEUE_URL");
        let queue = SqsQueue::new(&AwsConnector::from_env().await, url)
            .with_wait_time(Duration::from_secs(5));

        assert_eq!(queue.push(job()).await.unwrap(), "job-1");

        let reserved = queue.reserve("default").await.unwrap().expect("a message");
        assert_eq!(reserved.name, "test.job");
        assert!(reserved.attempts >= 1, "SQS counts the delivery");

        queue.acknowledge(&reserved).await.unwrap();
    }
}
