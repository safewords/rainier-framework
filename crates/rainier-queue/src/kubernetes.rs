//! Run a reserved job in a Kubernetes `batch/v1 Job` pod instead of in
//! the worker process.
//!
//! The regular [`Queue`](crate::Queue) path is the right default: cheap,
//! batched, and perfect for the thousands of small deferred actions a web
//! application makes. A small number of jobs don't fit it, though — the
//! ones that need a dedicated pod sized for them. The example that
//! triggered this module: an NCMEC CyberTipline uploader that reads a
//! multi-gigabyte confirmed-CSAM video into memory and streams it to
//! NCMEC. On a general worker pod sized for the ordinary queue, one of
//! those blows past the memory limit and OOM-kills the worker, taking
//! out every unrelated job it was draining. On a one-shot pod with a
//! memory request matched to the file, it finishes and the pod dies.
//!
//! # The queue is still the authority
//!
//! Dispatching is **unchanged**: `QueueManager::dispatch` writes to the
//! ordinary queue backend regardless of whether the job will eventually
//! run on Kubernetes. `jobs` and `failed_jobs` records are produced the
//! same way, retries are owned by [`WorkerOptions::tries`](
//! crate::WorkerOptions::tries), and `QueueManager::fake` captures the
//! dispatch for tests without any Kubernetes machinery.
//!
//! What changes is who executes the handler. When the [`Worker`](
//! crate::Worker) reserves a job whose
//! [`crate::Job::kubernetes`] returns `Some(spec)`
//! **and** the worker has a [`KubernetesDispatcher`] configured, the
//! worker launches a one-shot `batch/v1 Job` from the spec, watches it,
//! and translates its terminal state back into its own
//! [`Outcome`](crate::Outcome):
//!
//! * `Complete` → `Ok(())` and the queue row is acknowledged.
//! * `Failed`   → `Err(…)` carrying the pod's last log line, which the
//!   worker's existing retry logic treats like any other failure —
//!   released for retry, then moved to `failed_jobs` on the final try.
//!
//! The worker's slot is held for the pod's lifetime, so the queue's own
//! per-queue concurrency ceilings still cap how many Kubernetes Jobs can
//! be in flight at once. The job's `backoff_limit` on the Kubernetes
//! side is deliberately `0` by default: retries are the queue's job.
//!
//! # Reattach on worker restart
//!
//! The one-shot Job's name is derived deterministically from the queue
//! job id and the attempt number. If a worker crashes while watching a
//! Job, another worker that reserves the same queue row (after
//! `retry_after`) computes the same name and reattaches to the existing
//! Job's watch rather than launching a duplicate pod. The underlying
//! guarantee is Kubernetes': `metadata.name` on a `batch/v1 Job` is a
//! unique key in the namespace, so a `create` with the same name returns
//! `AlreadyExists`.
//!
//! # Feature-gated
//!
//! The [`KubernetesJobSpec`] type is always available (every `Job` has a
//! [`kubernetes`](crate::Job::kubernetes) method, feature or no feature).
//! The [`KubernetesDispatcher`] and [`run_single_job`] helper live
//! behind the `kubernetes` feature so a consumer that doesn't need them
//! doesn't pull `kube-rs` + `k8s-openapi`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// What a job tells the dispatcher it needs when it runs on Kubernetes.
///
/// Resource strings follow the Kubernetes quantity format
/// (`"500m"`, `"2Gi"`, …). An application constructs this with
/// [`KubernetesJobSpec::new`] and fills whichever fields matter.
///
/// Image, service account, and namespace are left optional on the spec
/// so the dispatcher can fill them from its own configuration (image
/// typically from the current pod's `DownwardAPI`, namespace from
/// `KUBERNETES_NAMESPACE`). An explicit value on the spec always wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesJobSpec {
    /// `resources.requests.memory` on the pod. Example: `"2Gi"`.
    pub memory_request: String,
    /// `resources.limits.memory` on the pod. Example: `"4Gi"`.
    pub memory_limit: String,
    /// `resources.requests.cpu` on the pod. Example: `"500m"`.
    pub cpu_request: String,
    /// `resources.limits.cpu` on the pod. Example: `"1"` (one vCPU).
    pub cpu_limit: String,

    /// Container image the pod runs. `None` → the dispatcher fills it
    /// from its own default (typically the current pod's image).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,

    /// `spec.template.spec.serviceAccountName`. `None` → inherit the
    /// dispatcher's default service account (ordinarily `default`).
    /// A CSAM-handling job wants its own narrowly-scoped SA.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_account: Option<String>,

    /// Namespace to create the Job in. `None` → the dispatcher's own
    /// namespace (from `KUBERNETES_NAMESPACE`, else `"default"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,

    /// `spec.template.spec.nodeSelector`. Lets a job pin itself to
    /// sensitive-content nodes with the appropriate taints and
    /// isolation. Empty by default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub node_selector: BTreeMap<String, String>,

    /// `spec.ttlSecondsAfterFinished`. How long the completed `Job`
    /// resource (and its logs) linger before Kubernetes garbage-collects
    /// it. `0` reaps immediately; `60` keeps it for a minute in case an
    /// operator wants to look. Default `60`.
    #[serde(default = "default_ttl_seconds_after_finished")]
    pub ttl_seconds_after_finished: i32,

    /// `spec.backoffLimit` — how many times Kubernetes retries a failed
    /// pod before marking the Job failed.
    ///
    /// **Default `0`.** Retries are the queue worker's responsibility
    /// ([`crate::Job::TRIES`], released + reserved again), so a pod failure
    /// should fail the Job once and come straight back to the worker.
    /// Raising this to `1` or above gives Kubernetes a second attempt
    /// at the pod before the worker ever sees the failure, which is
    /// usually not what the application wants.
    #[serde(default = "default_backoff_limit")]
    pub backoff_limit: i32,

    /// Enables an `emptyDir { medium: Memory }` volume mounted at
    /// `/scratch` for CSAM-handling and other temporary-content work —
    /// anything the pod writes there lives in tmpfs and dies with the
    /// pod. Default `false` because most Kubernetes-dispatched jobs
    /// don't need it; a CSAM uploader does.
    #[serde(default)]
    pub tmpfs_scratch: bool,

    /// A whole pod template (`PodTemplateSpec`, as JSON) to build the
    /// Job's pod on: volumes (image volumes, Secrets, ConfigMaps, PVCs),
    /// tolerations, affinity, security contexts, `envFrom`, extra resource
    /// names, init containers, sidecars — anything a pod can say.
    ///
    /// The dispatcher overlays only what it owns: on the container named
    /// `job` (else the first; one is added if there is none) the args, the
    /// image when the template has none, the job's env, and the four
    /// resource quantities when they are non-empty; on the pod
    /// `restartPolicy: Never` and its labels. Everything else in the
    /// template is kept as written.
    ///
    /// `None` → the dispatcher's own template
    /// ([`KubernetesDispatcher::with_pod_template`], or the file named by
    /// `RAINIER_K8S_POD_TEMPLATE`), else a bare pod. Read with the
    /// Kubernetes 1.37 schema; a field newer than that is dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_template: Option<serde_json::Value>,

    /// Extra environment on the job's container. Wins over the template's
    /// variable of the same name; the dispatcher's own (`RAINIER_JOB_*`)
    /// win over both.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,

    /// Extra labels on the Job and its pod. The dispatcher's own
    /// (`rainier.job/*`, `app.kubernetes.io/managed-by`) win.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,

    /// Annotations on the pod (an autoscaler's `safe-to-evict`, a
    /// scrape config), added to the template's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub annotations: BTreeMap<String, String>,

    /// `spec.template.spec.priorityClassName`: which of several Pending
    /// pods the scheduler places first when the cluster is full, and
    /// which it may preempt. Wins over the template's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_class_name: Option<String>,

    /// `spec.activeDeadlineSeconds` on the Job: Kubernetes ends it after
    /// this long *running or pending*. The worker's own timeout is the
    /// usual limit; this one also holds when no worker is watching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_deadline_seconds: Option<i64>,
}

const fn default_ttl_seconds_after_finished() -> i32 {
    60
}
const fn default_backoff_limit() -> i32 {
    0
}

impl KubernetesJobSpec {
    /// A spec with the four resource strings filled and everything
    /// else at its default.
    pub fn new(
        memory_request: impl Into<String>,
        memory_limit: impl Into<String>,
        cpu_request: impl Into<String>,
        cpu_limit: impl Into<String>,
    ) -> Self {
        Self {
            memory_request: memory_request.into(),
            memory_limit: memory_limit.into(),
            cpu_request: cpu_request.into(),
            cpu_limit: cpu_limit.into(),
            image: None,
            service_account: None,
            namespace: None,
            node_selector: BTreeMap::new(),
            ttl_seconds_after_finished: default_ttl_seconds_after_finished(),
            backoff_limit: default_backoff_limit(),
            tmpfs_scratch: false,
            pod_template: None,
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
            priority_class_name: None,
            active_deadline_seconds: None,
        }
    }

    /// A spec that takes its resources from the pod template: the four
    /// quantities are left empty, so the template's (or none) apply.
    pub fn from_template(template: serde_json::Value) -> Self {
        Self::new("", "", "", "").with_pod_template(template)
    }

    /// Builder: build the pod on this `PodTemplateSpec` (JSON) — see
    /// [`pod_template`](Self::pod_template).
    pub fn with_pod_template(mut self, template: serde_json::Value) -> Self {
        self.pod_template = Some(template);
        self
    }

    /// Builder: one more environment variable on the job's container.
    pub fn with_env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    /// Builder: one more label on the Job and its pod.
    pub fn with_label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }

    /// Builder: one more annotation on the pod.
    pub fn with_annotation(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.annotations.insert(key.into(), value.into());
        self
    }

    /// Builder: the pod's `priorityClassName`.
    pub fn with_priority_class(mut self, name: impl Into<String>) -> Self {
        self.priority_class_name = Some(name.into());
        self
    }

    /// Builder: the Job's `activeDeadlineSeconds`.
    pub fn with_active_deadline_seconds(mut self, seconds: i64) -> Self {
        self.active_deadline_seconds = Some(seconds);
        self
    }

    /// Builder: pin the pod to a specific image rather than inheriting.
    pub fn with_image(mut self, image: impl Into<String>) -> Self {
        self.image = Some(image.into());
        self
    }

    /// Builder: run under a specific `ServiceAccount` rather than the
    /// dispatcher's default. CSAM-handling pods should always set this.
    pub fn with_service_account(mut self, name: impl Into<String>) -> Self {
        self.service_account = Some(name.into());
        self
    }

    /// Builder: create the `Job` in a specific namespace.
    pub fn with_namespace(mut self, namespace: impl Into<String>) -> Self {
        self.namespace = Some(namespace.into());
        self
    }

    /// Builder: add a nodeSelector key/value. Chainable for several keys.
    pub fn with_node_selector(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.node_selector.insert(key.into(), value.into());
        self
    }

    /// Builder: how long to keep the finished `Job` and its logs. `0`
    /// reaps immediately.
    pub fn with_ttl_seconds_after_finished(mut self, seconds: i32) -> Self {
        self.ttl_seconds_after_finished = seconds;
        self
    }

    /// Builder: mount `/scratch` as `emptyDir { medium: Memory }`. For
    /// pods handling sensitive content that must not touch disk.
    pub fn with_tmpfs_scratch(mut self) -> Self {
        self.tmpfs_scratch = true;
        self
    }

    /// Builder: Kubernetes-side retry count. Prefer leaving this at `0`
    /// (the default) — the queue worker owns retries.
    pub fn with_backoff_limit(mut self, limit: i32) -> Self {
        self.backoff_limit = limit;
        self
    }
}

/// The CLI argument the dispatcher sets on the pod's container so the
/// binary knows it is executing a single serialised job rather than
/// starting a long-lived worker. The application's own CLI matches on
/// this and calls [`run_single_job`].
///
/// Namespaced with a dash so it can't collide with a short-flag.
pub const SINGLE_JOB_SUBCOMMAND: &str = "--rainier-run-single-job";

/// Env var the dispatcher sets on the pod carrying the serialised job
/// payload. Env vars have a per-pod 1 MiB cap in Kubernetes; a payload
/// larger than that would need a ConfigMap, not supported in this
/// prototype — the use case (match ids, upload ids) is tens of bytes.
pub const PAYLOAD_ENV: &str = "RAINIER_JOB_PAYLOAD";

/// Env var the dispatcher sets carrying the job's wire name
/// ([`Job::NAME`](crate::Job::NAME)) so the pod can look it up in the
/// [`JobRegistry`](crate::JobRegistry).
pub const JOB_NAME_ENV: &str = "RAINIER_JOB_NAME";

/// Env var the dispatcher sets carrying the queue row's id, so the pod's
/// `JobContext` reports the same id the worker reserved and the queue's
/// `jobs` row references. Lets a single confirmed-CSAM artifact be
/// correlated across the queue row, the Kubernetes Job, and the pod's
/// own log lines.
pub const QUEUED_ID_ENV: &str = "RAINIER_QUEUED_JOB_ID";

/// Env var the dispatcher sets carrying the attempt number this worker
/// invocation is on. Starts at `1` and increments each time the queue
/// worker releases and re-reserves this row.
pub const ATTEMPT_ENV: &str = "RAINIER_JOB_ATTEMPT";

/// Env var naming a file holding the dispatcher's default pod template, a
/// `PodTemplateSpec` as JSON (a chart renders it with `toJson` into a
/// ConfigMap and mounts it). Read once by
/// [`KubernetesDispatcher::try_in_cluster`]; a file that is named but cannot
/// be read or parsed fails it, rather than launching pods without their
/// volumes.
pub const POD_TEMPLATE_ENV: &str = "RAINIER_K8S_POD_TEMPLATE";

#[cfg(feature = "kubernetes")]
mod dispatcher {
    //! The `kube-rs` + `k8s-openapi` half of the module. Only compiled
    //! when the `kubernetes` feature is enabled.

    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::Duration;

    use k8s_openapi::api::authorization::v1::{
        ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
    };
    use k8s_openapi::api::batch::v1::{Job as K8sJob, JobSpec};
    use k8s_openapi::api::core::v1::{
        Container, EmptyDirVolumeSource, EnvVar, Pod, PodTemplateSpec, Volume, VolumeMount,
    };
    use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
    use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
    use kube::api::{Api, DeleteParams, ListParams, LogParams, PostParams};
    use kube::runtime::wait::{await_condition, Condition};
    use kube::Client;
    use rainier_events::report::{ConfigurationFailed, FailureEvent, QueueOperationFailed};
    use rainier_events::Exception;
    use rainier_support::{Error, ErrorKind, Result};

    use super::{
        KubernetesJobSpec, ATTEMPT_ENV, JOB_NAME_ENV, PAYLOAD_ENV, POD_TEMPLATE_ENV, QUEUED_ID_ENV,
        SINGLE_JOB_SUBCOMMAND,
    };

    /// Label the dispatcher stamps on every Job it creates. The
    /// orchestrator-side watch loop filters by this when looking up a
    /// Job's pod for log capture.
    const LABEL_JOB_NAME: &str = "rainier.job/name";
    /// Label carrying the queue row's id, so a Kubernetes Job can be
    /// traced back to the `jobs` row that produced it.
    const LABEL_QUEUED_ID: &str = "rainier.job/queued-id";
    /// How many lines of the pod's log to include in the failure error.
    /// A whole log can be hundreds of MiB; the tail is what diagnoses
    /// the failure and `kubectl logs` is still there for the rest.
    const FAILURE_LOG_TAIL_LINES: i64 = 100;

    /// Runs a reserved queue job as a Kubernetes `batch/v1 Job` pod and
    /// watches it to completion.
    ///
    /// Not a dispatcher of queue messages — the ordinary queue is still
    /// the dispatch surface. This is a *runner* the [`Worker`](
    /// crate::Worker) consults for jobs whose
    /// [`crate::Job::kubernetes`] returns `Some`. The
    /// type name is kept for backward compatibility; the shape it
    /// implements is a runner.
    #[derive(Clone)]
    pub struct KubernetesDispatcher {
        inner: Arc<Inner>,
    }

    struct Inner {
        client: Client,
        /// Default namespace to create Jobs in. Set from
        /// `KUBERNETES_NAMESPACE` at construction time; a spec may
        /// override per-job.
        default_namespace: String,
        /// Default container image. Typically the current pod's image,
        /// obtained via `DownwardAPI`.
        default_image: Option<String>,
        /// Default service account.
        default_service_account: Option<String>,
        /// The pod every Job is built on when its spec brings no template
        /// of its own.
        default_pod_template: Option<PodTemplateSpec>,
    }

    impl KubernetesDispatcher {
        /// Build a dispatcher from an existing `kube::Client`. Prefer
        /// [`try_in_cluster`](Self::try_in_cluster) when running inside
        /// a pod — it fills the namespace, image, and service account
        /// from the pod's own environment.
        pub fn new(client: Client, default_namespace: impl Into<String>) -> Self {
            Self {
                inner: Arc::new(Inner {
                    client,
                    default_namespace: default_namespace.into(),
                    default_image: None,
                    default_service_account: None,
                    default_pod_template: None,
                }),
            }
        }

        /// Builder: build every Job's pod on `template` unless its spec
        /// brings its own — see [`KubernetesJobSpec::pod_template`].
        pub fn with_pod_template(self, template: PodTemplateSpec) -> Self {
            Self {
                inner: Arc::new(Inner {
                    client: self.inner.client.clone(),
                    default_namespace: self.inner.default_namespace.clone(),
                    default_image: self.inner.default_image.clone(),
                    default_service_account: self.inner.default_service_account.clone(),
                    default_pod_template: Some(template),
                }),
            }
        }

        /// The pod template every Job is built on by default, if any.
        pub fn default_pod_template(&self) -> Option<&PodTemplateSpec> {
            self.inner.default_pod_template.as_ref()
        }

        /// Build a dispatcher using the current pod's service-account
        /// token (`/var/run/secrets/kubernetes.io/serviceaccount/*`).
        /// Returns `None` when `KUBERNETES_SERVICE_HOST` is unset —
        /// i.e. the application isn't running in a cluster.
        ///
        /// The namespace comes from `KUBERNETES_NAMESPACE` (set by the
        /// pod's `DownwardAPI`); the image + default service account
        /// are read from `RAINIER_K8S_DEFAULT_IMAGE` + `RAINIER_K8S_DEFAULT_SA`
        /// if the deployment sets them (also via `DownwardAPI` or
        /// static env), otherwise left `None`.
        pub async fn try_in_cluster() -> Result<Option<Self>> {
            if std::env::var("KUBERNETES_SERVICE_HOST").is_err() {
                return Ok(None);
            }
            // rustls 0.23 requires a process-level CryptoProvider before any
            // TLS handshake, and kube-rs does not install one itself —
            // `Client::try_default()` would panic on first use otherwise.
            // `install_default` returns Err if a provider is already
            // installed (an application that uses rainier-http-client's
            // `install_tls_provider` will have beaten us to it, and both
            // call `ring::default_provider()` so the second call is a no-op
            // on the same provider).
            // rustls 0.23.48 deprecates the ring provider (no post-quantum key exchange).
            // Ring stays until the framework moves to aws-lc-rs as one change.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let client = Client::try_default()
                .await
                .map_err(|e| Error::internal(format!("building in-cluster kube client: {e}")))?;
            let namespace = match std::env::var("KUBERNETES_NAMESPACE") {
                Ok(namespace) => namespace,
                Err(_) => {
                    tracing::warn!(
                        "KUBERNETES_NAMESPACE not set via DownwardAPI; falling back to `default`"
                    );
                    crate::reporting::report(namespace_defaulted()).await;
                    "default".into()
                }
            };
            let default_image = std::env::var("RAINIER_K8S_DEFAULT_IMAGE").ok();
            let default_sa = std::env::var("RAINIER_K8S_DEFAULT_SA").ok();
            let default_pod_template = match std::env::var(POD_TEMPLATE_ENV) {
                Ok(path) if !path.trim().is_empty() => Some(read_pod_template(&path)?),
                _ => None,
            };
            Ok(Some(Self {
                inner: Arc::new(Inner {
                    client,
                    default_namespace: namespace,
                    default_image,
                    default_service_account: default_sa,
                    default_pod_template,
                }),
            }))
        }

        /// Namespace this dispatcher writes to by default.
        pub fn default_namespace(&self) -> &str {
            &self.inner.default_namespace
        }

        /// Ask the API what the current pod's ServiceAccount is actually
        /// allowed to do with `batch/v1 Jobs` and `pods/log` in the
        /// dispatcher's default namespace, via `SelfSubjectAccessReview`.
        /// The returned [`RbacReport`] names each verb and whether it was
        /// granted so the application can decide how strict to be — a
        /// cheap boot-time check beats a surprise 403 at the first
        /// dispatch.
        ///
        /// SSAR is a dry run: it asks the API server's authorizer, it
        /// does not actually create or list anything. Safe to call on
        /// every boot even without the `create` permission.
        pub async fn verify_rbac(&self) -> Result<RbacReport> {
            let api: Api<SelfSubjectAccessReview> = Api::all(self.inner.client.clone());
            let namespace = self.inner.default_namespace.clone();

            let can_create = check_verb(&api, &namespace, "batch", "jobs", "create").await?;
            let can_get = check_verb(&api, &namespace, "batch", "jobs", "get").await?;
            let can_watch = check_verb(&api, &namespace, "batch", "jobs", "watch").await?;
            let can_read_pod_logs = check_verb(&api, &namespace, "", "pods/log", "get").await?;

            Ok(RbacReport { namespace, can_create, can_get, can_watch, can_read_pod_logs })
        }

        /// Launch a Kubernetes Job for a reserved queue row and watch it
        /// to a terminal state. Called by the worker in place of running
        /// the job's `handle()` in-process.
        ///
        /// `job_name` is [`Job::NAME`](crate::Job::NAME) — the wire name
        /// the pod uses to look the job up in its own `JobRegistry`.
        /// `queued_id` is the queue row's id, used as the stable half of
        /// the Kubernetes Job's name so a worker that restarts
        /// mid-watch reattaches to the running Job rather than
        /// launching a duplicate. `attempt` participates in the name
        /// too, because the worker's retry logic produces a fresh
        /// attempt and a fresh Job per failure.
        ///
        /// Returns:
        /// * `Ok(())` when the Kubernetes Job reaches `Complete`.
        /// * `Err` with the pod's log tail when it reaches `Failed`.
        /// * `Err("timed out …")` when `timeout` elapses — the Job is
        ///   deleted so the kubelet terminates the pod.
        pub async fn run_and_watch(
            &self,
            job_name: &str,
            payload: &serde_json::Value,
            spec: &KubernetesJobSpec,
            queued_id: &str,
            attempt: u32,
            timeout: Option<Duration>,
        ) -> Result<()> {
            self.run(job_name, payload, spec, queued_id, attempt, timeout, false).await.0
        }

        /// [`run_and_watch`](Self::run_and_watch), and how long the pod took
        /// to start and to run.
        ///
        /// Costs one more API call than `run_and_watch` — a pod list, once
        /// the Job is terminal and before it is deleted — which is why the
        /// worker only uses it with the `telemetry` feature. A job that
        /// timed out is deleted on the spot and reports no pod timings.
        pub async fn run_and_watch_measured(
            &self,
            job_name: &str,
            payload: &serde_json::Value,
            spec: &KubernetesJobSpec,
            queued_id: &str,
            attempt: u32,
            timeout: Option<Duration>,
        ) -> (Result<()>, PodTiming) {
            self.run(job_name, payload, spec, queued_id, attempt, timeout, true).await
        }

        #[allow(clippy::too_many_arguments)]
        async fn run(
            &self,
            job_name: &str,
            payload: &serde_json::Value,
            spec: &KubernetesJobSpec,
            queued_id: &str,
            attempt: u32,
            timeout: Option<Duration>,
            measure: bool,
        ) -> (Result<()>, PodTiming) {
            let mut timing = PodTiming::default();
            let dispatched = chrono::Utc::now();
            let result: Result<()> = async {
                let namespace =
                    spec.namespace.clone().unwrap_or_else(|| self.inner.default_namespace.clone());

                let payload_str = serde_json::to_string(payload).map_err(|e| {
                    Error::internal(format!(
                        "serialising job `{job_name}` payload for Kubernetes dispatch: {e}"
                    ))
                })?;
                if payload_str.len() > 900_000 {
                    return Err(Error::internal(format!(
                    "job `{job_name}` payload is {} bytes; the Kubernetes dispatcher caps env-var \
                     payloads at ~900 KiB. Switch this job to a ConfigMap payload (not yet \
                     implemented) or shrink the payload.",
                    payload_str.len()
                )));
                }

                let k8s_name = kubernetes_name_for(job_name, queued_id, attempt);
                let k8s_job = render_job(
                    job_name,
                    &k8s_name,
                    queued_id,
                    attempt,
                    spec,
                    &payload_str,
                    &Defaults {
                        image: self.inner.default_image.as_deref(),
                        service_account: self.inner.default_service_account.as_deref(),
                        pod_template: self.inner.default_pod_template.as_ref(),
                    },
                )?;

                let jobs_api: Api<K8sJob> = Api::namespaced(self.inner.client.clone(), &namespace);
                match jobs_api.create(&PostParams::default(), &k8s_job).await {
                    Ok(_) => tracing::info!(
                        job_name,
                        queued_id,
                        attempt,
                        namespace = %namespace,
                        k8s_name = %k8s_name,
                        "created kubernetes job"
                    ),
                    Err(kube::Error::Api(err)) if err.code == 409 => {
                        tracing::info!(
                            job_name,
                            queued_id,
                            attempt,
                            namespace = %namespace,
                            k8s_name = %k8s_name,
                            "kubernetes job already exists — reattaching to its watch"
                        );
                    }
                    Err(e) => {
                        return Err(Error::internal(format!(
                            "creating batch/v1 Job for `{job_name}` in namespace \
                         `{namespace}`: {e}"
                        )));
                    }
                }

                let outcome = match timeout {
                    Some(limit) => match tokio::time::timeout(
                        limit,
                        watch_to_terminal(
                            &jobs_api,
                            &self.inner.client,
                            &namespace,
                            &k8s_name,
                            queued_id,
                        ),
                    )
                    .await
                    {
                        Ok(result) => result,
                        Err(_) => {
                            tracing::warn!(
                                job_name,
                                queued_id,
                                attempt,
                                namespace = %namespace,
                                k8s_name = %k8s_name,
                                ?limit,
                                "kubernetes job exceeded its timeout; deleting"
                            );
                            delete_job(&jobs_api, &k8s_name, queued_id).await;
                            timing.timed_out = true;
                            Err(Error::internal(format!(
                                "kubernetes job `{k8s_name}` exceeded its {limit:?} timeout"
                            )))
                        }
                    },
                    None => {
                        watch_to_terminal(
                            &jobs_api,
                            &self.inner.client,
                            &namespace,
                            &k8s_name,
                            queued_id,
                        )
                        .await
                    }
                };

                // Before the delete below, which takes the pod with it.
                if measure && !timing.timed_out {
                    let measured = measure_pod(
                        &self.inner.client,
                        &namespace,
                        &k8s_name,
                        queued_id,
                        dispatched,
                    )
                    .await;
                    timing.start = measured.start;
                    timing.run = measured.run;
                }

                if outcome.is_ok() && spec.ttl_seconds_after_finished == 0 {
                    // Succeeded with ttl=0 — delete the Job so the pod and
                    // its logs vanish immediately. Not an error if the TTL
                    // controller already reaped it.
                    delete_job(&jobs_api, &k8s_name, queued_id).await;
                }

                outcome
            }
            .await;
            (result, timing)
        }
    }

    /// How a Kubernetes job's pod spent its time — see
    /// [`KubernetesDispatcher::run_and_watch_measured`].
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct PodTiming {
        /// From creating the `batch/v1 Job` to its container starting:
        /// scheduling, the image pull, init containers.
        pub start: Option<Duration>,
        /// From the container starting to it finishing.
        pub run: Option<Duration>,
        /// Whether the job was deleted for running past its timeout.
        pub timed_out: bool,
    }

    /// Read a finished job's pod, best-effort: a pod that cannot be listed
    /// costs the measurement, never the job.
    async fn measure_pod(
        client: &Client,
        namespace: &str,
        k8s_name: &str,
        queued_id: &str,
        dispatched: chrono::DateTime<chrono::Utc>,
    ) -> PodTiming {
        let pods_api: Api<Pod> = Api::namespaced(client.clone(), namespace);
        let selector = format!("job-name={k8s_name}");
        match pods_api.list(&ListParams::default().labels(&selector)).await {
            Ok(list) => {
                list.items.first().map(|pod| pod_timing(pod, dispatched)).unwrap_or_default()
            }
            Err(e) => {
                tracing::debug!(k8s_name, error = %e, "could not list pods to time the job");
                report_call("kubernetes_measure_pod", queued_id, k8s_name, &e).await;
                PodTiming::default()
            }
        }
    }

    /// k8s-openapi carries times as `jiff` timestamps; the queue measures in `chrono`.
    fn chrono_time(
        at: &k8s_openapi::apimachinery::pkg::apis::meta::v1::Time,
    ) -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::from_timestamp(at.0.as_second(), at.0.subsec_nanosecond().unsigned_abs())
    }

    /// The timings one pod's first container records.
    pub(crate) fn pod_timing(pod: &Pod, dispatched: chrono::DateTime<chrono::Utc>) -> PodTiming {
        let Some(state) = pod
            .status
            .as_ref()
            .and_then(|status| status.container_statuses.as_ref())
            .and_then(|statuses| statuses.first())
            .and_then(|status| status.state.as_ref())
        else {
            return PodTiming::default();
        };

        let (started, finished) = match (&state.terminated, &state.running) {
            (Some(terminated), _) => (
                terminated.started_at.as_ref().and_then(chrono_time),
                terminated.finished_at.as_ref().and_then(chrono_time),
            ),
            (None, Some(running)) => (running.started_at.as_ref().and_then(chrono_time), None),
            (None, None) => (None, None),
        };

        let span = |from: chrono::DateTime<chrono::Utc>, to: chrono::DateTime<chrono::Utc>| {
            (to - from).to_std().ok()
        };

        PodTiming {
            start: started.and_then(|started| span(dispatched, started)),
            run: started.zip(finished).and_then(|(started, finished)| span(started, finished)),
            timed_out: false,
        }
    }

    #[cfg(test)]
    mod timing_tests {
        use super::*;
        use k8s_openapi::api::core::v1::{
            ContainerState, ContainerStateTerminated, ContainerStatus, PodStatus,
        };
        use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;

        fn finished_pod(started: &str, finished: &str) -> Pod {
            Pod {
                status: Some(PodStatus {
                    container_statuses: Some(vec![ContainerStatus {
                        state: Some(ContainerState {
                            terminated: Some(ContainerStateTerminated {
                                started_at: Some(Time(started.parse().unwrap())),
                                finished_at: Some(Time(finished.parse().unwrap())),
                                ..Default::default()
                            }),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            }
        }

        #[test]
        fn a_pod_reports_its_start_latency_and_its_run() {
            let dispatched = "2026-10-21T10:00:00Z".parse().unwrap();
            let pod = finished_pod("2026-10-21T10:00:12Z", "2026-10-21T10:01:12Z");

            let timing = pod_timing(&pod, dispatched);
            assert_eq!(timing.start, Some(Duration::from_secs(12)));
            assert_eq!(timing.run, Some(Duration::from_secs(60)));
        }

        #[test]
        fn a_pod_with_no_status_reports_nothing_rather_than_guessing() {
            assert_eq!(pod_timing(&Pod::default(), chrono::Utc::now()), PodTiming::default());
        }
    }

    /// A `kube::runtime::wait::Condition` matching a Kubernetes Job that
    /// has reached `Complete` **or** `Failed` with `status: "True"`.
    ///
    /// Both conditions are terminal, so `await_condition` returns on
    /// either. The caller then inspects the delivered Job to tell
    /// Complete from Failed.
    ///
    /// A Job that no longer exists is terminal too. `await_condition` hands
    /// the condition `None` for a deleted object and returns only when it
    /// says yes; answering no left a deleted Job — a cancel, an operator's
    /// `kubectl delete` — watched until the worker's timeout, its slot held
    /// and its reservation renewed the whole time. `watch_to_terminal` reads
    /// the `None` as deleted-before-it-ended, which the worker treats as a
    /// failure unless `Job::skip` says otherwise.
    fn job_terminal() -> impl Condition<K8sJob> {
        |obj: Option<&K8sJob>| -> bool {
            let Some(job) = obj else { return true };
            job.status
                .as_ref()
                .and_then(|s| s.conditions.as_ref())
                .map(|cs| {
                    cs.iter().any(|c| {
                        c.status == "True" && (c.type_ == "Complete" || c.type_ == "Failed")
                    })
                })
                .unwrap_or(false)
        }
    }

    #[cfg(test)]
    mod terminal_tests {
        use super::*;
        use k8s_openapi::api::batch::v1::{JobCondition, JobStatus};

        fn with(condition: &str, status: &str) -> K8sJob {
            K8sJob {
                status: Some(JobStatus {
                    conditions: Some(vec![JobCondition {
                        type_: condition.into(),
                        status: status.into(),
                        ..Default::default()
                    }]),
                    ..Default::default()
                }),
                ..Default::default()
            }
        }

        #[test]
        fn a_job_ends_complete_failed_or_deleted_and_not_before() {
            let ended = job_terminal();
            assert!(ended.matches_object(Some(&with("Complete", "True"))));
            assert!(ended.matches_object(Some(&with("Failed", "True"))));
            assert!(ended.matches_object(None), "a deleted Job has ended");
            assert!(!ended.matches_object(Some(&with("Complete", "False"))));
            assert!(!ended.matches_object(Some(&with("Suspended", "True"))));
            assert!(!ended.matches_object(Some(&K8sJob::default())), "running");
        }
    }

    /// Watch `k8s_name` until it reaches a terminal condition. Returns
    /// `Ok(())` on `Complete`, `Err(…)` with the pod's log tail on
    /// `Failed`.
    ///
    /// Uses `kube::runtime::wait::await_condition`, which holds a
    /// long-lived `watch` connection and reacts to the Job's state
    /// change as the API server emits it — no polling tick, so a Job
    /// that completes in 400 ms doesn't sit for the rest of the poll
    /// interval before the worker notices. On the API end this is one
    /// resourceVersion-tracked watch per in-flight Job rather than
    /// one `get` every three seconds, which also keeps the API server
    /// load flat as more pods come online.
    async fn watch_to_terminal(
        jobs_api: &Api<K8sJob>,
        client: &Client,
        namespace: &str,
        k8s_name: &str,
        queued_id: &str,
    ) -> Result<()> {
        // `await_condition` returns Ok(Some(obj)) when the condition
        // becomes true, Ok(None) only when the object is deleted
        // before terminating (treat as a failure — somebody removed
        // the Job out from under us), or Err on an unrecoverable
        // watch failure.
        let final_state = await_condition(jobs_api.clone(), k8s_name, job_terminal())
            .await
            .map_err(|e| Error::internal(format!("watching kubernetes job `{k8s_name}`: {e}")))?;

        let Some(job) = final_state else {
            return Err(Error::internal(format!(
                "kubernetes job `{k8s_name}` was deleted before it reached a terminal state"
            )));
        };

        // Which terminal condition fired. `job_terminal` only returned
        // true if one of them is `status: "True"`, so this always finds
        // the matching entry.
        let Some(condition) =
            job.status.as_ref().and_then(|s| s.conditions.as_ref()).and_then(|cs| {
                cs.iter()
                    .find(|c| c.status == "True" && (c.type_ == "Complete" || c.type_ == "Failed"))
            })
        else {
            return Err(Error::internal(format!(
                "kubernetes job `{k8s_name}` was reported terminal by the watch, but no \
                 Complete or Failed condition was `True` on inspection — the API server \
                 appears to have raced its own status update"
            )));
        };

        if condition.type_ == "Complete" {
            return Ok(());
        }

        // Failed. Capture the pod's log tail for the failed_jobs record;
        // the clone is cheap and keeps the condition's borrows separate
        // from the async-boundary that fetch_pod_log_tail crosses.
        let reason = condition.reason.clone().unwrap_or_else(|| "unspecified".into());
        let message = condition.message.clone().unwrap_or_else(|| "no message".into());
        let logs = fetch_pod_log_tail(client, namespace, k8s_name, queued_id).await;
        Err(Error::internal(format!(
            "kubernetes job `{k8s_name}` failed ({reason}: {message}){}",
            if logs.is_empty() { String::new() } else { format!("\n--- pod log tail ---\n{logs}") }
        )))
    }

    /// Best-effort log fetch for a failed Job's pod. Returns the empty
    /// string on any error — a missing log is not worth upgrading the
    /// job's failure into a different one — and reports the error, since
    /// the failed-job record it would have explained now goes without.
    async fn fetch_pod_log_tail(
        client: &Client,
        namespace: &str,
        k8s_name: &str,
        queued_id: &str,
    ) -> String {
        let pods_api: Api<Pod> = Api::namespaced(client.clone(), namespace);
        let selector = format!("job-name={k8s_name}");
        let pods = match pods_api.list(&ListParams::default().labels(&selector)).await {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(k8s_name, error = %e, "could not list pods for failed job");
                report_call("kubernetes_list_pods", queued_id, k8s_name, &e).await;
                return String::new();
            }
        };
        let Some(pod) = pods.items.into_iter().next() else { return String::new() };
        let Some(name) = pod.metadata.name else { return String::new() };
        match pods_api
            .logs(
                &name,
                &LogParams { tail_lines: Some(FAILURE_LOG_TAIL_LINES), ..LogParams::default() },
            )
            .await
        {
            Ok(logs) => logs,
            Err(e) => {
                tracing::warn!(pod = %name, error = %e, "could not read pod logs for failed job");
                report_call("kubernetes_read_logs", queued_id, k8s_name, &e).await;
                String::new()
            }
        }
    }

    async fn delete_job(jobs_api: &Api<K8sJob>, k8s_name: &str, queued_id: &str) {
        // `propagation_policy: Background` so the GC sweeps the pods on
        // its own. `Foreground` would make this call block until the
        // pods are gone, which inside a worker's handler would hold the
        // concurrency slot longer than necessary.
        let params = DeleteParams {
            propagation_policy: Some(kube::api::PropagationPolicy::Background),
            ..DeleteParams::default()
        };
        if let Err(e) = jobs_api.delete(k8s_name, &params).await {
            // 404 = already gone (ttl controller beat us), fine.
            if !matches!(&e, kube::Error::Api(err) if err.code == 404) {
                tracing::warn!(k8s_name, error = %e, "could not delete kubernetes job");
                // A timed-out job's pod keeps running until somebody does.
                report_call("kubernetes_delete_job", queued_id, k8s_name, &e).await;
            }
        }
    }

    /// Report a Kubernetes API call the dispatcher worked around.
    ///
    /// Through the process-wide reporter: the dispatcher holds nothing of the
    /// application. Carries the Kubernetes Job's name under
    /// `"kubernetes_job"`, as the worker's report of the same attempt does.
    async fn report_call(operation: &str, queued_id: &str, k8s_name: &str, error: &kube::Error) {
        crate::reporting::report(call_failed(operation, queued_id, k8s_name, error)).await;
    }

    fn call_failed(
        operation: &str,
        queued_id: &str,
        k8s_name: &str,
        error: &kube::Error,
    ) -> QueueOperationFailed {
        QueueOperationFailed::new(
            Exception::from_std(error),
            Some("kubernetes".to_string()),
            None,
            operation,
            Some(queued_id.to_string()),
        )
        .with_extra("kubernetes_job", k8s_name)
    }

    /// `KUBERNETES_NAMESPACE` was missing and `default` was used instead.
    fn namespace_defaulted() -> ConfigurationFailed {
        ConfigurationFailed::new(
            Exception::message(
                ErrorKind::Internal,
                "KUBERNETES_NAMESPACE is not set (expose it through the DownwardAPI); \
                 Kubernetes jobs are created in the `default` namespace",
            ),
            "KUBERNETES_NAMESPACE",
        )
    }

    async fn check_verb(
        api: &Api<SelfSubjectAccessReview>,
        namespace: &str,
        group: &str,
        resource: &str,
        verb: &str,
    ) -> Result<bool> {
        let review = SelfSubjectAccessReview {
            spec: SelfSubjectAccessReviewSpec {
                resource_attributes: Some(ResourceAttributes {
                    namespace: Some(namespace.to_string()),
                    verb: Some(verb.to_string()),
                    group: Some(group.to_string()),
                    resource: Some(resource.to_string()),
                    ..ResourceAttributes::default()
                }),
                non_resource_attributes: None,
            },
            ..SelfSubjectAccessReview::default()
        };
        let answer = api.create(&PostParams::default(), &review).await.map_err(|e| {
            Error::internal(format!(
                "SelfSubjectAccessReview for `{verb}` on {group}/{resource}: {e}"
            ))
        })?;
        Ok(answer.status.map(|s| s.allowed).unwrap_or(false))
    }

    /// What `batch/v1 Jobs` operations the dispatcher's current
    /// credentials may perform in [`KubernetesDispatcher::default_namespace`].
    /// Returned by [`KubernetesDispatcher::verify_rbac`]; the application
    /// decides what to do with it (warn, hard-fail, continue).
    #[derive(Debug, Clone)]
    pub struct RbacReport {
        /// The namespace the checks were made against.
        pub namespace: String,
        /// Required to launch any Kubernetes Job.
        pub can_create: bool,
        /// Required by the watcher to poll the Job's status.
        pub can_get: bool,
        /// Required by any future informer-based watch replacement.
        pub can_watch: bool,
        /// Required by the failure path's pod-log capture.
        pub can_read_pod_logs: bool,
    }

    impl RbacReport {
        /// Whether the minimum needed to run and watch a Job is present.
        /// `can_read_pod_logs` is a quality-of-service bit — missing it
        /// means failed Jobs come back without the pod's log tail — so
        /// it is not required here.
        pub fn is_dispatch_ready(&self) -> bool {
            self.can_create && self.can_get
        }

        /// Short human-readable summary suitable for a boot-time log line.
        pub fn summary(&self) -> String {
            let ok = |b: bool| if b { "ok" } else { "MISSING" };
            format!(
                "namespace={} create={} get={} watch={} pods/log:get={}",
                self.namespace,
                ok(self.can_create),
                ok(self.can_get),
                ok(self.can_watch),
                ok(self.can_read_pod_logs),
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// What the dispatcher fills in when a spec leaves it out.
    pub(crate) struct Defaults<'a> {
        pub image: Option<&'a str>,
        pub service_account: Option<&'a str>,
        pub pod_template: Option<&'a PodTemplateSpec>,
    }

    /// Read the dispatcher's default pod template: JSON, a `PodTemplateSpec`.
    pub(crate) fn read_pod_template(path: &str) -> Result<PodTemplateSpec> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            Error::internal(format!("reading the pod template {POD_TEMPLATE_ENV}={path}: {e}"))
        })?;
        serde_json::from_str(&raw).map_err(|e| {
            Error::internal(format!(
                "the pod template {POD_TEMPLATE_ENV}={path} is not a PodTemplateSpec in JSON: {e}"
            ))
        })
    }

    /// The `batch/v1 Job` for one attempt: the spec's pod template (else the
    /// dispatcher's, else a bare pod) with the dispatcher's overlay — see
    /// [`KubernetesJobSpec::pod_template`] for exactly what it owns.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_job(
        job_name: &str,
        k8s_name: &str,
        queued_id: &str,
        attempt: u32,
        spec: &KubernetesJobSpec,
        payload: &str,
        defaults: &Defaults<'_>,
    ) -> Result<K8sJob> {
        let template: PodTemplateSpec = match &spec.pod_template {
            Some(raw) => serde_json::from_value(raw.clone()).map_err(|e| {
                Error::internal(format!(
                    "job `{job_name}`'s pod template is not a PodTemplateSpec: {e}"
                ))
            })?,
            None => defaults.pod_template.cloned().unwrap_or_default(),
        };
        let mut meta = template.metadata.unwrap_or_default();
        let mut pod = template.spec.unwrap_or_default();

        // The job's container: `job` by name, else the first, else a new one.
        let index = match pod.containers.iter().position(|c| c.name == "job") {
            Some(i) => i,
            None if !pod.containers.is_empty() => 0,
            None => {
                pod.containers.push(Container { name: "job".into(), ..Container::default() });
                0
            }
        };
        let container = &mut pod.containers[index];

        let image = spec
            .image
            .clone()
            .or_else(|| container.image.clone())
            .or_else(|| defaults.image.map(str::to_string))
            .ok_or_else(|| {
                Error::internal(
                    "no image to run the Kubernetes job in — set it on the spec or its pod \
                     template, or configure RAINIER_K8S_DEFAULT_IMAGE on the dispatcher's pod",
                )
            })?;
        container.image = Some(image);
        container.args = Some(vec![SINGLE_JOB_SUBCOMMAND.into()]);

        // Env: the template's, then the spec's, then the dispatcher's —
        // each replacing a variable of the same name.
        let ours = [
            (JOB_NAME_ENV, job_name.to_string()),
            (PAYLOAD_ENV, payload.to_string()),
            (QUEUED_ID_ENV, queued_id.to_string()),
            (ATTEMPT_ENV, attempt.to_string()),
            ("RAINIER_K8S_JOB_NAME", k8s_name.to_string()),
        ];
        let mut env = container.env.take().unwrap_or_default();
        let mut set = |name: &str, value: String| {
            env.retain(|e| e.name != name);
            env.push(EnvVar { name: name.into(), value: Some(value), value_from: None });
        };
        for (name, value) in &spec.env {
            set(name, value.clone());
        }
        for (name, value) in ours {
            set(name, value);
        }
        container.env = Some(env);

        // Resources: the spec's quantities where it gives them.
        let mut resources = container.resources.take().unwrap_or_default();
        let mut requests = resources.requests.take().unwrap_or_default();
        let mut limits = resources.limits.take().unwrap_or_default();
        let put = |map: &mut BTreeMap<String, Quantity>, key: &str, value: &str| {
            if !value.trim().is_empty() {
                map.insert(key.to_string(), Quantity(value.to_string()));
            }
        };
        put(&mut requests, "memory", &spec.memory_request);
        put(&mut requests, "cpu", &spec.cpu_request);
        put(&mut limits, "memory", &spec.memory_limit);
        put(&mut limits, "cpu", &spec.cpu_limit);
        resources.requests = (!requests.is_empty()).then_some(requests);
        resources.limits = (!limits.is_empty()).then_some(limits);
        container.resources = Some(resources);

        if spec.tmpfs_scratch {
            let mounts = container.volume_mounts.get_or_insert_with(Vec::new);
            if !mounts.iter().any(|m| m.name == "scratch") {
                mounts.push(VolumeMount {
                    name: "scratch".into(),
                    mount_path: "/scratch".into(),
                    ..VolumeMount::default()
                });
            }
            let volumes = pod.volumes.get_or_insert_with(Vec::new);
            if !volumes.iter().any(|v| v.name == "scratch") {
                volumes.push(Volume {
                    name: "scratch".into(),
                    empty_dir: Some(EmptyDirVolumeSource {
                        medium: Some("Memory".into()),
                        ..EmptyDirVolumeSource::default()
                    }),
                    ..Volume::default()
                });
            }
        }

        pod.restart_policy = Some("Never".into());
        if let Some(account) = spec.service_account.clone() {
            pod.service_account_name = Some(account);
        } else if pod.service_account_name.is_none() {
            pod.service_account_name = defaults.service_account.map(str::to_string);
        }
        if !spec.node_selector.is_empty() {
            pod.node_selector.get_or_insert_with(BTreeMap::new).extend(spec.node_selector.clone());
        }
        if let Some(class) = spec.priority_class_name.clone() {
            pod.priority_class_name = Some(class);
        }

        let mut labels = spec.labels.clone();
        labels.extend(labels_for(job_name, k8s_name, queued_id));
        let mut pod_labels = meta.labels.take().unwrap_or_default();
        pod_labels.extend(labels.clone());
        meta.labels = Some(pod_labels);
        if !spec.annotations.is_empty() {
            meta.annotations.get_or_insert_with(BTreeMap::new).extend(spec.annotations.clone());
        }
        // The pod is named by its Job.
        meta.name = None;
        meta.generate_name = None;

        Ok(K8sJob {
            metadata: ObjectMeta {
                name: Some(k8s_name.into()),
                labels: Some(labels),
                ..ObjectMeta::default()
            },
            spec: Some(JobSpec {
                template: PodTemplateSpec { metadata: Some(meta), spec: Some(pod) },
                ttl_seconds_after_finished: Some(spec.ttl_seconds_after_finished),
                backoff_limit: Some(spec.backoff_limit),
                active_deadline_seconds: spec.active_deadline_seconds,
                ..JobSpec::default()
            }),
            ..K8sJob::default()
        })
    }

    fn labels_for(job_name: &str, k8s_name: &str, queued_id: &str) -> BTreeMap<String, String> {
        let mut labels = BTreeMap::new();
        labels.insert("app.kubernetes.io/managed-by".into(), "rainier-queue".into());
        labels.insert(LABEL_JOB_NAME.into(), slugify(job_name));
        labels.insert("rainier.job/instance".into(), k8s_name.into());
        labels.insert(LABEL_QUEUED_ID.into(), label_safe(queued_id));
        labels
    }

    /// Deterministic Kubernetes Job name for a (queue job id, attempt)
    /// pair. Kubernetes constrains `metadata.name` to DNS-1123 (lowercase
    /// alphanumeric + `-`, max 63 chars) and uniqueness within the
    /// namespace; both are what reattach-on-worker-restart needs.
    pub(crate) fn kubernetes_name_for(job_name: &str, queued_id: &str, attempt: u32) -> String {
        // 16 chars of slug (readable), 10 chars of hash (unique even if
        // two queued ids slugify the same), 2-digit attempt. Keeps the
        // name well under the 63-char DNS-1123 label limit.
        let slug_short: String = slugify(job_name).chars().take(16).collect();
        let hash = short_hash(queued_id);
        format!("rainier-{slug_short}-{hash}-{attempt}")
    }

    /// A short, printable, deterministic digest of `id` for use inside a
    /// DNS-1123 label. 10 lowercase hex chars = 40 bits, plenty for
    /// distinguishing a single application's in-flight queue rows.
    fn short_hash(id: &str) -> String {
        // A FNV-1a 64 is enough: this needs collision resistance within
        // the set of outstanding queue job ids, not cryptographic
        // strength. Keeps the module from pulling a hash crate.
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut h = FNV_OFFSET;
        for b in id.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(FNV_PRIME);
        }
        format!("{h:010x}").chars().take(10).collect()
    }

    /// Kubernetes names and labels are RFC 1123 (lowercase alphanumeric
    /// plus `-`, max 253 chars). Rainier job names use dots by
    /// convention — `mail.welcome`, `moderation.photodna-move-to-quarantine`
    /// — so this replaces anything invalid with `-`.
    fn slugify(name: &str) -> String {
        let s: String =
            name.chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
        let s: String = s
            .trim_matches('-')
            .chars()
            .scan(false, |prev_dash, c| {
                let is_dash = c == '-';
                if is_dash && *prev_dash {
                    Some(None)
                } else {
                    *prev_dash = is_dash;
                    Some(Some(c))
                }
            })
            .flatten()
            .take(50)
            .collect();
        if s.is_empty() {
            "job".into()
        } else {
            s
        }
    }

    /// Label values follow the same rules as names, with a 63-char cap.
    fn label_safe(value: &str) -> String {
        slugify(value).chars().take(63).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn kubernetes_name_fits_within_the_dns1123_label_limit() {
            let name = kubernetes_name_for(
                "moderation.photodna-promote-to-radioactive-waste",
                "abcdef0123456789",
                1,
            );
            assert!(name.len() <= 63, "{name} is {} chars", name.len());
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
            assert!(name.starts_with("rainier-"));
        }

        #[test]
        fn kubernetes_name_is_deterministic_for_the_same_inputs() {
            let a = kubernetes_name_for("mail.welcome", "17f1234-abcd", 1);
            let b = kubernetes_name_for("mail.welcome", "17f1234-abcd", 1);
            assert_eq!(a, b, "same (name, id, attempt) must yield the same k8s name");
        }

        #[test]
        fn attempts_produce_distinct_names_so_a_retry_is_its_own_job() {
            let first = kubernetes_name_for("mail.welcome", "17f1234", 1);
            let second = kubernetes_name_for("mail.welcome", "17f1234", 2);
            assert_ne!(first, second);
        }

        #[test]
        fn different_queued_ids_produce_different_names() {
            let a = kubernetes_name_for("mail.welcome", "17f1234", 1);
            let b = kubernetes_name_for("mail.welcome", "17f1235", 1);
            assert_ne!(a, b);
        }

        use k8s_openapi::api::core::v1::PodSpec;

        fn none() -> Defaults<'static> {
            Defaults {
                image: Some("registry.example/app:1"),
                service_account: None,
                pod_template: None,
            }
        }

        fn pod(job: &K8sJob) -> &PodSpec {
            job.spec.as_ref().unwrap().template.spec.as_ref().unwrap()
        }

        fn env_of(job: &K8sJob, name: &str) -> Option<String> {
            pod(job).containers[0]
                .env
                .as_ref()
                .unwrap()
                .iter()
                .find(|e| e.name == name)
                .and_then(|e| e.value.clone())
        }

        /// What a speech-to-text worker needs and the old spec could not say:
        /// the model as an image volume, credentials from a Secret, a
        /// toleration, a hardened container, a read-only root with /tmp.
        fn worker_template() -> serde_json::Value {
            serde_json::json!({
                "metadata": { "labels": { "app": "transcription-worker" } },
                "spec": {
                    "tolerations": [{ "key": "power-hungry", "operator": "Exists", "effect": "PreferNoSchedule" }],
                    "securityContext": { "runAsNonRoot": true, "runAsUser": 65532 },
                    "volumes": [
                        { "name": "model", "image": { "reference": "registry.example/model:abc", "pullPolicy": "IfNotPresent" } },
                        { "name": "tmp", "emptyDir": {} }
                    ],
                    "containers": [{
                        "name": "job",
                        "image": "registry.example/transcription:9",
                        "envFrom": [{ "secretRef": { "name": "storage" } }],
                        "env": [
                            { "name": "MODEL_DIR", "value": "/opt/model" },
                            { "name": "LOG", "value": "info" },
                            { "name": "RAINIER_JOB_PAYLOAD", "value": "from the template, must lose" }
                        ],
                        "resources": { "requests": { "cpu": "2", "memory": "6Gi" }, "limits": { "cpu": "8" } },
                        "securityContext": { "readOnlyRootFilesystem": true },
                        "volumeMounts": [
                            { "name": "model", "mountPath": "/opt/model", "readOnly": true },
                            { "name": "tmp", "mountPath": "/tmp" }
                        ]
                    }]
                }
            })
        }

        #[test]
        fn a_pod_template_keeps_its_volumes_secrets_tolerations_and_security() {
            let spec = KubernetesJobSpec::from_template(worker_template());
            let job = render_job(
                "speech.transcribe",
                "rainier-x-1",
                "q1",
                1,
                &spec,
                "{\"id\":1}",
                &none(),
            )
            .unwrap();
            let pod = pod(&job);
            let volumes = pod.volumes.as_ref().unwrap();
            let model = volumes.iter().find(|v| v.name == "model").unwrap();
            assert_eq!(
                model.image.as_ref().unwrap().reference.as_deref(),
                Some("registry.example/model:abc")
            );
            assert_eq!(pod.tolerations.as_ref().unwrap()[0].key.as_deref(), Some("power-hungry"));
            assert_eq!(pod.security_context.as_ref().unwrap().run_as_user, Some(65532));
            let c = &pod.containers[0];
            assert_eq!(
                c.image.as_deref(),
                Some("registry.example/transcription:9"),
                "the template's image beats the default"
            );
            assert_eq!(
                c.env_from.as_ref().unwrap()[0].secret_ref.as_ref().unwrap().name,
                "storage"
            );
            assert_eq!(c.volume_mounts.as_ref().unwrap().len(), 2);
            assert_eq!(c.security_context.as_ref().unwrap().read_only_root_filesystem, Some(true));
            // Resources: the spec gave none, so the template's stand.
            let r = c.resources.as_ref().unwrap();
            assert_eq!(r.requests.as_ref().unwrap()["memory"].0, "6Gi");
            assert_eq!(r.limits.as_ref().unwrap()["cpu"].0, "8");
            assert_eq!(pod.restart_policy.as_deref(), Some("Never"));
            assert_eq!(c.args.as_ref().unwrap(), &vec![SINGLE_JOB_SUBCOMMAND.to_string()]);
        }

        #[test]
        fn the_dispatcher_owns_the_job_env_and_labels_and_the_spec_beats_the_template() {
            let spec = KubernetesJobSpec::from_template(worker_template())
                .with_env("LOG", "debug")
                .with_label("lane", "interactive")
                .with_label("rainier.job/name", "spoofed")
                .with_annotation("hardware-autoscaler.safewords.com/safe-to-evict", "false")
                .with_priority_class("interactive")
                .with_active_deadline_seconds(3600);
            let job = render_job(
                "speech.transcribe",
                "rainier-x-1",
                "q1",
                2,
                &spec,
                "{\"id\":1}",
                &none(),
            )
            .unwrap();
            assert_eq!(env_of(&job, "RAINIER_JOB_PAYLOAD").as_deref(), Some("{\"id\":1}"));
            assert_eq!(env_of(&job, "RAINIER_JOB_ATTEMPT").as_deref(), Some("2"));
            assert_eq!(env_of(&job, "LOG").as_deref(), Some("debug"));
            assert_eq!(env_of(&job, "MODEL_DIR").as_deref(), Some("/opt/model"));
            let names: Vec<_> = pod(&job).containers[0]
                .env
                .as_ref()
                .unwrap()
                .iter()
                .map(|e| e.name.clone())
                .collect();
            assert_eq!(names.iter().filter(|n| *n == "RAINIER_JOB_PAYLOAD").count(), 1);

            let template = &job.spec.as_ref().unwrap().template;
            let labels = template.metadata.as_ref().unwrap().labels.as_ref().unwrap();
            assert_eq!(labels["app"], "transcription-worker", "the template's label stays");
            assert_eq!(labels["lane"], "interactive");
            assert_eq!(labels["rainier.job/name"], "speech-transcribe", "ours win");
            assert_eq!(job.metadata.labels.as_ref().unwrap()["lane"], "interactive");
            assert_eq!(
                template.metadata.as_ref().unwrap().annotations.as_ref().unwrap()
                    ["hardware-autoscaler.safewords.com/safe-to-evict"],
                "false"
            );
            assert_eq!(pod(&job).priority_class_name.as_deref(), Some("interactive"));
            assert_eq!(job.spec.as_ref().unwrap().active_deadline_seconds, Some(3600));
        }

        #[test]
        fn the_spec_quantities_and_image_override_the_templates() {
            let spec = KubernetesJobSpec::new("8Gi", "10Gi", "4", "")
                .with_pod_template(worker_template())
                .with_image("registry.example/transcription:10")
                .with_tmpfs_scratch();
            let job = render_job("t", "rainier-t-1", "q", 1, &spec, "{}", &none()).unwrap();
            let c = &pod(&job).containers[0];
            let r = c.resources.as_ref().unwrap();
            assert_eq!(r.requests.as_ref().unwrap()["memory"].0, "8Gi");
            assert_eq!(r.requests.as_ref().unwrap()["cpu"].0, "4");
            assert_eq!(r.limits.as_ref().unwrap()["memory"].0, "10Gi");
            assert_eq!(
                r.limits.as_ref().unwrap()["cpu"].0,
                "8",
                "an empty quantity leaves the template's"
            );
            assert_eq!(c.image.as_deref(), Some("registry.example/transcription:10"));
            assert!(pod(&job).volumes.as_ref().unwrap().iter().any(|v| v.name == "scratch"));
            assert!(c.volume_mounts.as_ref().unwrap().iter().any(|m| m.mount_path == "/scratch"));
        }

        #[test]
        fn the_dispatchers_template_is_used_when_the_spec_has_none() {
            let template: PodTemplateSpec = serde_json::from_value(worker_template()).unwrap();
            let defaults = Defaults {
                image: None,
                service_account: Some("worker"),
                pod_template: Some(&template),
            };
            let spec = KubernetesJobSpec::new("", "", "", "");
            let job = render_job("t", "rainier-t-1", "q", 1, &spec, "{}", &defaults).unwrap();
            assert!(pod(&job).volumes.as_ref().unwrap().iter().any(|v| v.name == "model"));
            assert_eq!(pod(&job).service_account_name.as_deref(), Some("worker"));
        }

        #[test]
        fn a_bare_spec_still_renders_the_old_pod_and_needs_an_image() {
            let spec = KubernetesJobSpec::new("1Gi", "2Gi", "100m", "500m")
                .with_node_selector("role", "x");
            let job =
                render_job("mail.welcome", "rainier-m-1", "q", 1, &spec, "{}", &none()).unwrap();
            let p = pod(&job);
            assert_eq!(p.containers.len(), 1);
            assert_eq!(p.containers[0].name, "job");
            assert_eq!(p.node_selector.as_ref().unwrap()["role"], "x");
            assert!(p.volumes.is_none());
            let no_image = Defaults { image: None, service_account: None, pod_template: None };
            let err = render_job("m", "rainier-m-1", "q", 1, &spec, "{}", &no_image).unwrap_err();
            assert!(err.message().contains("no image"), "{}", err.message());
        }

        #[test]
        fn a_template_that_is_not_a_pod_template_is_refused_not_ignored() {
            let spec = KubernetesJobSpec::from_template(
                serde_json::json!({ "spec": { "containers": "nope" } }),
            );
            assert!(render_job("t", "rainier-t-1", "q", 1, &spec, "{}", &none()).is_err());
            let dir = std::env::temp_dir().join(format!("rainier-template-{}", std::process::id()));
            std::fs::write(&dir, "not json").unwrap();
            assert!(read_pod_template(dir.to_str().unwrap()).is_err());
            std::fs::write(&dir, serde_json::to_string(&worker_template()).unwrap()).unwrap();
            assert!(read_pod_template(dir.to_str().unwrap())
                .unwrap()
                .spec
                .unwrap()
                .volumes
                .is_some());
            let _ = std::fs::remove_file(&dir);
        }
    }

    #[cfg(test)]
    // The capture's guard is held across awaits on purpose: it is what keeps
    // two captures apart, on a current-thread runtime.
    #[allow(clippy::await_holding_lock)]
    mod reporting_tests {
        use super::*;
        use rainier_events::report::capture;
        use rainier_events::Failure;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        fn client_for(url: &str) -> Client {
            // rustls 0.23.48 deprecates the ring provider (no post-quantum key exchange).
            // Ring stays until the framework moves to aws-lc-rs as one change.
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            Client::try_from(kube::Config::new(url.parse().unwrap())).unwrap()
        }

        /// Nothing listens here, so every call fails to connect.
        fn unreachable() -> Client {
            client_for("http://127.0.0.1:1")
        }

        /// An API server that lists one pod and answers everything else —
        /// the pod's log included — with a 500.
        async fn half_working() -> Client {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let mut buffer = vec![0u8; 16 * 1024];
                        let read = socket.read(&mut buffer).await.unwrap_or(0);
                        let head = String::from_utf8_lossy(&buffer[..read]).to_string();
                        let path = head.split_whitespace().nth(1).unwrap_or_default();
                        let (status, body) = if path.contains("/log") {
                            (
                                "500 Internal Server Error",
                                r#"{"kind":"Status","apiVersion":"v1","metadata":{},"status":"Failure","message":"logs unavailable","reason":"InternalError","code":500}"#,
                            )
                        } else {
                            (
                                "200 OK",
                                r#"{"kind":"PodList","apiVersion":"v1","metadata":{},"items":[{"metadata":{"name":"pod-1"}}]}"#,
                            )
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            client_for(&format!("http://{address}"))
        }

        /// The queue operations reported for the queued job `id`.
        fn reported_for(
            capture: &rainier_events::report::Capture,
            id: &str,
        ) -> Vec<QueueOperationFailed> {
            capture
                .reports()
                .into_iter()
                .filter_map(|r| match r.failure {
                    Failure::QueueOperation(f) if f.job_id.as_deref() == Some(id) => Some(f),
                    _ => None,
                })
                .collect()
        }

        #[tokio::test]
        async fn pods_that_cannot_be_listed_for_a_failed_job_are_reported() {
            let capture = capture();
            let logs = fetch_pod_log_tail(&unreachable(), "ns", "rainier-x-1", "k8s-list").await;

            assert!(logs.is_empty(), "the job's own failure is unchanged");
            let reported = reported_for(&capture, "k8s-list");
            assert_eq!(reported.len(), 1);
            assert_eq!(reported[0].operation, "kubernetes_list_pods");
            assert_eq!(reported[0].connection.as_deref(), Some("kubernetes"));
            assert_eq!(reported[0].meta.extra["kubernetes_job"], "rainier-x-1");
        }

        #[tokio::test]
        async fn logs_that_cannot_be_read_for_a_failed_job_are_reported() {
            let client = half_working().await;
            let capture = capture();
            let logs = fetch_pod_log_tail(&client, "ns", "rainier-x-2", "k8s-logs").await;

            assert!(logs.is_empty());
            let reported = reported_for(&capture, "k8s-logs");
            assert_eq!(reported.len(), 1, "{reported:?}");
            assert_eq!(reported[0].operation, "kubernetes_read_logs");
            assert!(reported[0].exception.message.contains("logs unavailable"));
        }

        #[tokio::test]
        async fn a_job_that_cannot_be_deleted_is_reported() {
            let capture = capture();
            let api: Api<K8sJob> = Api::namespaced(unreachable(), "ns");
            delete_job(&api, "rainier-x-3", "k8s-delete").await;

            let reported = reported_for(&capture, "k8s-delete");
            assert_eq!(reported.len(), 1);
            assert_eq!(reported[0].operation, "kubernetes_delete_job");
        }

        #[tokio::test]
        async fn pods_that_cannot_be_measured_are_reported() {
            let capture = capture();
            let timing =
                measure_pod(&unreachable(), "ns", "rainier-x-4", "k8s-measure", chrono::Utc::now())
                    .await;

            assert_eq!(timing, PodTiming::default());
            let reported = reported_for(&capture, "k8s-measure");
            assert_eq!(reported.len(), 1);
            assert_eq!(reported[0].operation, "kubernetes_measure_pod");
        }

        #[test]
        fn a_missing_namespace_is_a_configuration_failure() {
            let failure = namespace_defaulted();
            assert_eq!(failure.setting, "KUBERNETES_NAMESPACE");
            assert!(failure.exception.message.contains("`default`"));
        }
    }
}

#[cfg(feature = "kubernetes")]
pub(crate) use dispatcher::kubernetes_name_for;
#[cfg(feature = "kubernetes")]
pub use dispatcher::{KubernetesDispatcher, PodTiming, RbacReport};

/// Run a single serialised job and return. The pod-side entry point for
/// a job dispatched via [`KubernetesDispatcher`].
///
/// The application's CLI matches on [`SINGLE_JOB_SUBCOMMAND`], reads
/// [`JOB_NAME_ENV`] + [`PAYLOAD_ENV`] + [`QUEUED_ID_ENV`] + [`ATTEMPT_ENV`],
/// and calls this with the framework-level [`JobRegistry`](crate::JobRegistry)
/// + a built [`JobContext`](crate::JobContext).
///
/// On success the process exits 0; on error the process exits non-zero
/// and the queue worker watching on the orchestrator side treats that
/// as a job failure (released for retry, then `failed_jobs` on the
/// final attempt).
///
/// Not feature-gated: a service that implements its own dispatcher (not
/// via `kube-rs`) still wants this helper for the pod-side half.
pub async fn run_single_job(
    registry: &crate::JobRegistry,
    name: &str,
    payload: serde_json::Value,
    context: std::sync::Arc<crate::JobContext>,
) -> rainier_support::Result<()> {
    use crate::job::QueuedJob;
    let queued = QueuedJob {
        id: context.id().to_string(),
        name: name.to_string(),
        payload,
        queue: context.queue().to_string(),
        attempts: context.attempt(),
        max_attempts: context.max_attempts(),
        unique_key: None,
        delivery_handle: None,
        traceparent: None,
        available_at: chrono::Utc::now(),
        created_at: chrono::Utc::now(),
    };
    registry.run(&queued, context).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_serialises_and_deserialises_round_trip() {
        let spec = KubernetesJobSpec::new("2Gi", "4Gi", "500m", "1")
            .with_image("ghcr.io/example/svc:1.2.3")
            .with_service_account("csam-uploader")
            .with_namespace("app-production")
            .with_node_selector("role", "sensitive-content")
            .with_ttl_seconds_after_finished(0)
            .with_tmpfs_scratch()
            .with_pod_template(serde_json::json!({"spec": {"containers": [{"name": "job"}]}}))
            .with_env("A", "1")
            .with_label("lane", "batch")
            .with_annotation("note", "x")
            .with_priority_class("batch")
            .with_active_deadline_seconds(60);
        let s = serde_json::to_string(&spec).unwrap();
        let round: KubernetesJobSpec = serde_json::from_str(&s).unwrap();
        assert_eq!(spec, round);
    }

    #[test]
    fn a_defaulted_spec_omits_optional_fields_in_the_wire_form() {
        let s =
            serde_json::to_string(&KubernetesJobSpec::new("1Gi", "2Gi", "100m", "500m")).unwrap();
        assert!(!s.contains("image"), "image should be absent when None: {s}");
        assert!(!s.contains("serviceAccount") && !s.contains("service_account"), "{s}");
    }

    #[test]
    fn the_default_backoff_limit_is_zero_so_retries_live_in_the_queue_worker() {
        // Load-bearing: raising this to one would let Kubernetes retry a
        // failing pod before the queue worker ever sees the failure, so
        // Job::TRIES stops being the authority on how many attempts the
        // work gets.
        let spec = KubernetesJobSpec::new("1Gi", "2Gi", "100m", "500m");
        assert_eq!(spec.backoff_limit, 0);
    }
}
