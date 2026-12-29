//! S3 — the service interface.
//!
//! Everything that knows what S3 *is*: its operations, how absence is reported,
//! how a listing paginates, what a directory marker looks like. No filesystem
//! semantics — this module has never heard of a path, a traversal, or a URL
//! prefix.

use std::fmt::Write as _;
use std::time::Duration;

use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::Client;
use rainier_support::{Error, Result};

use crate::aws::{sdk_error, AwsConnector};

/// One object as a listing reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Object {
    /// The full key.
    pub key: String,
    /// Size in bytes.
    pub size: u64,
    /// When it was last written, as seconds since the epoch.
    pub last_modified: Option<i64>,
}

/// What a `HEAD` reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Head {
    /// Size in bytes.
    pub size: u64,
    /// When it was last written, as seconds since the epoch.
    pub last_modified: Option<i64>,
    /// The `Content-Type` recorded against the object.
    ///
    /// `None` when the object was stored without one. Not defaulted to
    /// `application/octet-stream`: a caller comparing this against what a
    /// client declared needs to tell "the bucket says octet-stream" apart from
    /// "the bucket says nothing", and only one of those is a mismatch.
    pub content_type: Option<String>,
}

/// Talks to one S3 bucket.
///
/// Works against S3, Cloudflare R2, MinIO, B2 and Wasabi without knowing which:
/// they differ only in endpoint and addressing, and both are
/// [`AwsConnector`]'s business.
#[derive(Clone)]
pub struct S3Client {
    client: Client,
    bucket: String,
}

impl S3Client {
    /// A client for `bucket`.
    pub fn new(connector: &AwsConnector, bucket: impl Into<String>) -> Self {
        Self { client: connector.s3(), bucket: bucket.into() }
    }

    /// Use an SDK client you built yourself.
    pub fn with_client(client: Client, bucket: impl Into<String>) -> Self {
        Self { client, bucket: bucket.into() }
    }

    /// The bucket name.
    #[must_use]
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    /// The SDK client, for an operation this does not expose — a multipart
    /// upload, object tagging, a presigned `PUT`.
    #[must_use]
    pub fn inner(&self) -> &Client {
        &self.client
    }

    /// Read an object. `None` if there is no such key.
    pub async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let output = match self.client.get_object().bucket(&self.bucket).key(key).send().await {
            Ok(output) => output,
            Err(e) if is_not_found(&e) => return Ok(None),
            Err(e) => return Err(sdk_error(&format!("S3 get_object `{key}`"), e)),
        };

        let bytes = output
            .body
            .collect()
            .await
            .map_err(|e| Error::internal(format!("could not read `{key}`: {e}")))?;

        Ok(Some(bytes.to_vec()))
    }

    /// Read an object a chunk at a time, calling `on_chunk` with each.
    ///
    /// `Ok(false)` if there is no such key.
    ///
    /// The chunks are whatever the transport hands over — the SDK's frames, not
    /// a size chosen here. A caller that needs fixed-size blocks has to buffer;
    /// re-chunking for everyone would copy every byte an extra time to serve the
    /// callers that do not care.
    pub async fn get_streaming(
        &self,
        key: &str,
        on_chunk: &mut (dyn FnMut(&[u8]) -> Result<()> + Send),
    ) -> Result<bool> {
        let mut output = match self.client.get_object().bucket(&self.bucket).key(key).send().await {
            Ok(output) => output,
            Err(e) if is_not_found(&e) => return Ok(false),
            Err(e) => return Err(sdk_error(&format!("S3 get_object `{key}`"), e)),
        };

        // `try_next` rather than `collect`: `collect` is what makes the whole
        // object resident, which is the entire thing this avoids.
        while let Some(chunk) = output
            .body
            .try_next()
            .await
            .map_err(|e| Error::internal(format!("could not read `{key}`: {e}")))?
        {
            on_chunk(&chunk)?;
        }

        Ok(true)
    }

    /// Write an object.
    pub async fn put(&self, key: &str, body: Vec<u8>, content_type: &str) -> Result<()> {
        self.client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .body(body.into())
            .content_type(content_type)
            .send()
            .await
            .map_err(|e| sdk_error(&format!("S3 put_object `{key}`"), e))?;

        Ok(())
    }

    /// Delete an object.
    ///
    /// Returns nothing, because **S3 cannot tell you whether it was there**: it
    /// answers `204` either way. A caller that needs to know has to
    /// [`head`](Self::head) first.
    pub async fn delete(&self, key: &str) -> Result<()> {
        self.client
            .delete_object()
            .bucket(&self.bucket)
            .key(key)
            .send()
            .await
            .map_err(|e| sdk_error(&format!("S3 delete_object `{key}`"), e))?;

        Ok(())
    }

    /// An object's size and modification time, without its body.
    pub async fn head(&self, key: &str) -> Result<Option<S3Head>> {
        let output = match self.client.head_object().bucket(&self.bucket).key(key).send().await {
            Ok(output) => output,
            Err(e) if is_not_found(&e) => return Ok(None),
            Err(e) => return Err(sdk_error(&format!("S3 head_object `{key}`"), e)),
        };

        Ok(Some(S3Head {
            size: output.content_length().unwrap_or(0).max(0) as u64,
            last_modified: output.last_modified().map(aws_sdk_s3::primitives::DateTime::secs),
            content_type: output.content_type().map(str::to_string),
        }))
    }

    /// Every object directly under `prefix`.
    ///
    /// Shallow: `delimiter("/")` stops it returning everything beneath the
    /// prefix. Paginated to the end, because a bucket can hold more than one page
    /// and stopping at the first would silently truncate the answer.
    ///
    /// Directory markers — keys ending in `/`, which some tools create — are
    /// **excluded**: they are not objects a caller can read.
    pub async fn list(&self, prefix: &str) -> Result<Vec<S3Object>> {
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .delimiter("/")
            .into_paginator()
            .send();

        let mut out = Vec::new();
        while let Some(page) = pages.next().await {
            let page = page.map_err(|e| sdk_error(&format!("S3 list_objects `{prefix}`"), e))?;

            for object in page.contents() {
                let Some(key) = object.key() else { continue };
                if key.ends_with('/') {
                    continue;
                }

                out.push(S3Object {
                    key: key.to_string(),
                    size: object.size().unwrap_or(0).max(0) as u64,
                    last_modified: object
                        .last_modified()
                        .map(aws_sdk_s3::primitives::DateTime::secs),
                });
            }
        }

        Ok(out)
    }

    /// The **common prefixes** directly under `prefix` — S3's answer to "what
    /// directories are in here".
    ///
    /// A bucket has no directories; it has keys with slashes in them. Asking for
    /// them is `delimiter("/")` again, but reading a different half of the
    /// response: [`list`](Self::list) takes `contents` and this takes
    /// `common_prefixes`, which is the set of distinct next segments S3 rolled
    /// the deeper keys up into. Deriving the same set by listing every key
    /// underneath and cutting at the first slash would work and would download
    /// the whole subtree to do it.
    ///
    /// The trailing delimiter is stripped, so what comes back is a prefix that
    /// can be handed straight back to [`list`](Self::list) rather than one that
    /// has to be trimmed at every call site.
    ///
    /// Paginated to the end, for the same reason `list` is: a prefix with more
    /// children than fit in a page would otherwise silently answer with the
    /// first page and look complete.
    pub async fn list_prefixes(&self, prefix: &str) -> Result<Vec<String>> {
        let mut pages = self
            .client
            .list_objects_v2()
            .bucket(&self.bucket)
            .prefix(prefix)
            .delimiter("/")
            .into_paginator()
            .send();

        let mut out = Vec::new();
        while let Some(page) = pages.next().await {
            let page = page.map_err(|e| sdk_error(&format!("S3 list_objects `{prefix}`"), e))?;

            for common in page.common_prefixes() {
                let Some(found) = common.prefix() else { continue };
                out.push(found.trim_suffix('/').to_string());
            }
        }

        Ok(out)
    }

    /// A **presigned** `GET` URL for one object, good for `expires_in`.
    ///
    /// The SDK's presigner, not a signature assembled here. That matters beyond
    /// not rewriting SigV4: the signing credential comes from the same provider
    /// every other call uses, so a temporary one — an instance role, a task
    /// role, IRSA — is picked up *and* carries its `X-Amz-Security-Token`. A
    /// hand-rolled signer that omits that token produces a URL which validates
    /// as a signature and is then rejected as an unknown key, which reads as
    /// "presigning is broken" rather than "the token is missing".
    ///
    /// Nothing is sent: the URL is computed locally from the credential, so this
    /// costs no request and works while the object does not yet exist.
    ///
    /// SigV4 caps a query-string signature at **seven days**, and the SDK
    /// refuses to build a longer one. Refused rather than silently clamped: a
    /// link that expires six days before the caller asked is worse than being
    /// told the ask was impossible.
    pub async fn presigned_get_url(&self, key: &str, expires_in: Duration) -> Result<String> {
        let config = PresigningConfig::expires_in(expires_in).map_err(|_| {
            Error::bad_request(format!(
                "a presigned URL cannot last {} seconds; SigV4 caps a signed URL at 7 days",
                expires_in.as_secs()
            ))
        })?;

        let request = self
            .client
            .get_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(config)
            .await
            .map_err(|e| sdk_error(&format!("S3 presign get_object `{key}`"), e))?;

        Ok(request.uri().to_string())
    }

    /// A presigned **PUT** URL: a client may upload to this key, once, until it
    /// expires.
    ///
    /// # It is weaker than a POST policy, and that is forced
    ///
    /// An S3 POST policy signs *conditions* — a size range, a content type —
    /// so the bucket refuses an oversized or wrong-typed upload itself. A
    /// presigned PUT signs a URL and nothing else: whoever holds it may write
    /// any bytes, of any size, to that one key until it expires.
    ///
    /// Cloudflare R2 answers `501 NotImplemented` to a POST policy, so on R2
    /// this is the only option. Compensate where the URL cannot:
    ///
    /// - keep `expires_in` short, because the URL *is* the capability;
    /// - check the size after the fact, since nothing enforced it during;
    /// - never derive the key from client input, because the URL fixes the key
    ///   and that is the one condition it does carry.
    pub async fn presigned_put_url(&self, key: &str, expires_in: Duration) -> Result<String> {
        let config = PresigningConfig::expires_in(expires_in).map_err(|_| {
            Error::bad_request(format!(
                "a presigned URL cannot last {} seconds; SigV4 caps a signed URL at 7 days",
                expires_in.as_secs()
            ))
        })?;

        let request = self
            .client
            .put_object()
            .bucket(&self.bucket)
            .key(key)
            .presigned(config)
            .await
            .map_err(|e| sdk_error(&format!("S3 presign put_object `{key}`"), e))?;

        Ok(request.uri().to_string())
    }

    /// Copy an object **server-side**.
    ///
    /// `false` if the source did not exist. Server-side matters: the alternative
    /// is reading the object and writing it back, which for a large one is a great
    /// deal of pointless traffic through the calling process.
    pub async fn copy(&self, from: &str, to: &str) -> Result<bool> {
        match self
            .client
            .copy_object()
            .bucket(&self.bucket)
            .key(to)
            .copy_source(copy_source(&self.bucket, from))
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if is_not_found(&e) => Ok(false),
            Err(e) => Err(sdk_error(&format!("S3 copy_object `{from}`"), e)),
        }
    }

    /// Copy an object **server-side** from another bucket.
    ///
    /// Same reason as [`copy`](Self::copy): the alternative is reading the
    /// whole object into the calling process and writing it back, which
    /// for a multi-gigabyte CSAM artifact is a worker-pod OOM waiting to
    /// happen.
    ///
    /// The current client's credentials must have `s3:GetObject` on
    /// `source_bucket/source_key` — i.e. the two buckets live in the same
    /// account, or cross-account read is explicitly granted. Across
    /// different providers (R2 ↔ AWS, for instance) this reliably fails
    /// at the API with an access error, which is the signal the caller
    /// uses to fall back to a client-mediated copy.
    ///
    /// `false` if the source did not exist.
    pub async fn copy_from(
        &self,
        source_bucket: &str,
        source_key: &str,
        dest_key: &str,
    ) -> Result<bool> {
        match self
            .client
            .copy_object()
            .bucket(&self.bucket)
            .key(dest_key)
            .copy_source(copy_source(source_bucket, source_key))
            .send()
            .await
        {
            Ok(_) => Ok(true),
            Err(e) if is_not_found(&e) => Ok(false),
            Err(e) => Err(sdk_error(
                &format!(
                    "S3 copy_object from `{source_bucket}/{source_key}` into `{}/{dest_key}`",
                    self.bucket
                ),
                e,
            )),
        }
    }
}

impl std::fmt::Debug for S3Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Client").field("bucket", &self.bucket).finish_non_exhaustive()
    }
}

/// Whether an SDK error means "no such object".
///
/// S3 reports absence two ways, and both have to be recognised: `GetObject`
/// answers `NoSuchKey`, while `HeadObject` answers a bare `NotFound` because a
/// `HEAD` has no body to put a richer code in.
pub fn is_not_found<E, R>(error: &SdkError<E, R>) -> bool
where
    E: ProvideErrorMetadata,
{
    match error {
        SdkError::ServiceError(service) => {
            matches!(service.err().code(), Some("NoSuchKey" | "NotFound" | "NoSuchBucket"))
        }
        _ => false,
    }
}

/// An `x-amz-copy-source` value: the bucket and the key, the key
/// percent-encoded apart from its `/`.
///
/// S3 URL-decodes the header and reads `?versionId=` from it, so a key sent
/// as it is names a different object whenever it holds a `%`, a `+` or a
/// `?`: `a%2Fb` would copy `a/b`, and `a?versionId=…` an old version of `a`.
fn copy_source(bucket: &str, key: &str) -> String {
    let mut source = String::with_capacity(bucket.len() + key.len() + 1);
    source.push_str(bucket);
    source.push('/');
    for byte in key.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                source.push(byte as char);
            }
            _ => {
                let _ = write!(source, "%{byte:02X}");
            }
        }
    }
    source
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_copy_source_names_the_key_it_was_given() {
        use super::copy_source;
        assert_eq!(copy_source("media", "uploads/a b.png"), "media/uploads/a%20b.png");
        // Sent bare, S3 would decode these into another object or version.
        assert_eq!(copy_source("media", "a%2Fb"), "media/a%252Fb");
        assert_eq!(copy_source("media", "a?versionId=1"), "media/a%3FversionId%3D1");
        assert_eq!(copy_source("media", "a+b"), "media/a%2Bb");
    }

    /// A presigned PUT, against real storage.
    ///
    /// Ignored: needs credentials and a network. Run it when the presigning
    /// changes, or against a new provider:
    ///
    /// ```sh
    /// AWS_ENDPOINT_URL=… AWS_ACCESS_KEY_ID=… AWS_SECRET_ACCESS_KEY=…     ///   AWS_DEFAULT_REGION=auto S3_TEST_BUCKET=…     ///   cargo test -p rainier-drivers --lib a_presigned_put_is_accepted -- --ignored --nocapture
    /// ```
    ///
    /// It exists because the sibling POST-policy path is signed correctly and
    /// still refused by Cloudflare R2 with a bare `501 NotImplemented`. Whether
    /// a provider *implements* a signing mode is not something the signature
    /// can tell you — only bytes landing can.
    #[tokio::test]
    #[ignore = "needs S3 credentials and a network"]
    async fn a_presigned_put_is_accepted() {
        let Ok(bucket) = std::env::var("S3_TEST_BUCKET") else {
            panic!("set S3_TEST_BUCKET to a bucket these credentials may write to");
        };

        let connector = crate::aws::AwsConnector::from_env().await;
        let client = S3Client::new(&connector, bucket);

        let key = format!("presign-probe-{}.txt", std::process::id());
        let url = client
            .presigned_put_url(&key, Duration::from_secs(300))
            .await
            .expect("signing a PUT url");

        // Plain HTTP, no SDK: the point is that the URL alone carries the
        // authorisation, which is what a browser will rely on.
        let status = std::process::Command::new("curl")
            .args([
                "-s",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "-X",
                "PUT",
                "--data",
                "probe",
                &url,
            ])
            .output()
            .expect("curl is available")
            .stdout;
        let status = String::from_utf8_lossy(&status).trim().to_string();

        assert!(status.starts_with('2'), "the bucket refused a presigned PUT: HTTP {status}");
        println!("presigned PUT accepted: {key} -> {status}");
    }
    use super::*;

    async fn client() -> S3Client {
        S3Client::new(
            &AwsConnector::with_credentials("id", "secret", "us-east-1").await,
            "my-bucket",
        )
    }

    #[tokio::test]
    async fn it_remembers_its_bucket() {
        assert_eq!(client().await.bucket(), "my-bucket");
    }

    #[tokio::test]
    async fn an_r2_connector_produces_a_client_the_same_way() {
        // The point of keeping endpoint handling in the connector: nothing here
        // knows which service it is talking to.
        let r2 = AwsConnector::with_credentials("id", "secret", "auto")
            .await
            .endpoint("https://account.r2.cloudflarestorage.com");

        assert_eq!(S3Client::new(&r2, "bucket").bucket(), "bucket");
        assert!(r2.is_path_style(), "an endpoint override implies path style");
    }

    #[tokio::test]
    async fn a_presigned_url_is_built_locally_and_carries_its_own_expiry() {
        // No network: the signature is computed from the credential, which is
        // why this can be asserted on at all.
        let url =
            client().await.presigned_get_url("a/b.txt", Duration::from_mins(15)).await.unwrap();

        assert!(url.starts_with("https://my-bucket.s3.us-east-1.amazonaws.com/a/b.txt"), "{url}");
        assert!(url.contains("X-Amz-Expires=900"), "{url}");
        assert!(url.contains("X-Amz-Signature="), "{url}");
        assert!(url.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256"), "{url}");
    }

    #[tokio::test]
    async fn a_presigned_url_beyond_seven_days_is_refused_rather_than_clamped() {
        // A link that expires six days before the caller asked is worse than
        // being told the ask was impossible.
        let error = client()
            .await
            .presigned_get_url("a/b.txt", Duration::from_hours(192))
            .await
            .unwrap_err();

        assert_eq!(error.status(), 400);
        assert!(error.message().contains("7 days"), "{}", error.message());
    }

    #[test]
    fn a_listed_object_carries_what_a_caller_needs() {
        let object =
            S3Object { key: "a/b.txt".to_string(), size: 12, last_modified: Some(1_705_314_600) };

        assert_eq!(object.key, "a/b.txt");
        assert_eq!(object.size, 12);
    }
}
