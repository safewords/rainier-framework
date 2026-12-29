//! Named providers — [`Sso`], and the [`SsoConfig`] section that declares
//! them.
//!
//! ```ignore
//! // config: services.sso
//! // {
//! //   "github":  { "client_id": "…", "client_secret": "…", "redirect": "https://app/auth/github/callback" },
//! //   "work":    { "driver": "oidc", "issuer": "https://login.example.com", … },
//! //   "azure":   { "driver": "microsoft", "tenant": "contoso.onmicrosoft.com", … }
//! // }
//! let sso = Sso::from_config(&config, http)?;
//! sso.driver("github")?.redirect(&request).await
//! ```

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use rainier_http_client::Transport;
use rainier_support::{Error, Result};
use serde::{Deserialize, Serialize};

use crate::api::Api;
use crate::provider::{ClientAuth, ClientCredentials, OAuth2Provider, Provider};
use crate::providers::{self, GitHub, GitLab, KnownEndpoints, Oidc};

/// One provider's declaration.
///
/// `Debug` prints no secret.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// `github`, `gitlab`, `discord`, `x`, `google`, `microsoft` or `oidc`.
    /// Defaults to the entry's own name, so a `github` entry needs none.
    #[serde(default)]
    pub driver: Option<String>,
    /// The client id.
    pub client_id: String,
    /// The client secret.
    pub client_secret: String,
    /// The callback URL, as registered.
    #[serde(alias = "redirect_uri")]
    pub redirect: String,
    /// Scopes to request instead of the driver's defaults.
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    /// Extra authorize-URL parameters.
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
    /// For `oidc`: the issuer to discover.
    #[serde(default)]
    pub issuer: Option<String>,
    /// For `oidc`: where this server reaches the issuer, when that is not its
    /// public URL. See [`Oidc::reached_at`](crate::providers::Oidc::reached_at).
    #[serde(default)]
    pub internal_url: Option<String>,
    /// For `oidc`: the issuer's sign-out page, to end its session without
    /// reading its discovery document first. See
    /// [`Oidc::signs_out_at`](crate::providers::Oidc::signs_out_at).
    #[serde(default)]
    pub sign_out_url: Option<String>,
    /// For `oidc`: the issuer's authorize page. Name it with `token_url` and
    /// `keys_url`, and the discovery document is never read. See
    /// [`Oidc::at_known_endpoints`](crate::providers::Oidc::at_known_endpoints).
    #[serde(default)]
    pub authorize_url: Option<String>,
    /// For `oidc`: the issuer's token endpoint, by its public URL.
    #[serde(default)]
    pub token_url: Option<String>,
    /// For `oidc`: the issuer's JWKS, by its public URL.
    #[serde(default)]
    pub keys_url: Option<String>,
    /// For `oidc`: the issuer's userinfo endpoint, by its public URL. Used
    /// only with the three above; without it userinfo is never called.
    #[serde(default)]
    pub userinfo_url: Option<String>,
    /// How long each call to the provider may take, in seconds; 30 when
    /// absent. A sign-in or a refresh makes several, so keep it well under the
    /// server's own request timeout.
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    /// For `microsoft`: the tenant. `common` when absent.
    #[serde(default)]
    pub tenant: Option<String>,
    /// For `gitlab` and `github`: a self-hosted instance's base URL.
    #[serde(default)]
    pub base_url: Option<String>,
    /// What every `state` begins with. See
    /// [`OAuth2Provider::state_prefix`].
    #[serde(default)]
    pub state_prefix: Option<String>,
    /// Authenticate to the token endpoint with HTTP Basic instead of form
    /// fields.
    #[serde(default)]
    pub basic_auth: bool,
}

impl std::fmt::Debug for ProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderConfig")
            .field("driver", &self.driver)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[redacted]")
            .field("redirect", &self.redirect)
            .field("issuer", &self.issuer)
            .field("internal_url", &self.internal_url)
            .field("sign_out_url", &self.sign_out_url)
            .field("authorize_url", &self.authorize_url)
            .field("token_url", &self.token_url)
            .field("keys_url", &self.keys_url)
            .field("userinfo_url", &self.userinfo_url)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

/// Every provider an application declares, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SsoConfig {
    /// The declarations.
    pub providers: BTreeMap<String, ProviderConfig>,
}

/// The drivers [`Sso::from_config`] knows.
pub const DRIVERS: &[&str] = &["github", "gitlab", "discord", "x", "google", "microsoft", "oidc"];

fn known_endpoints(name: &str, config: &ProviderConfig) -> Result<Option<KnownEndpoints>> {
    let named = |url: &Option<String>| url.clone().filter(|url| !url.is_empty());
    let userinfo = named(&config.userinfo_url);
    match (named(&config.authorize_url), named(&config.token_url), named(&config.keys_url)) {
        (Some(authorize), Some(token), Some(keys)) => {
            Ok(Some(KnownEndpoints { authorize, token, keys, userinfo }))
        }
        (None, None, None) if userinfo.is_none() => Ok(None),
        _ => Err(Error::internal(format!(
            "the `{name}` sign-in provider names some of its endpoints: name `authorize_url`, \
             `token_url` and `keys_url` together, or none of them to discover them"
        ))),
    }
}

/// Build one provider from its declaration.
pub fn build(name: &str, config: &ProviderConfig, api: Api) -> Result<OAuth2Provider> {
    let credentials =
        ClientCredentials::new(&config.client_id, &config.client_secret, &config.redirect);
    let driver = config.driver.as_deref().unwrap_or(name);
    let api = match config.timeout_seconds {
        Some(seconds) => api.timeout(Duration::from_secs(seconds)),
        None => api,
    };

    let provider = match driver {
        "github" => match &config.base_url {
            Some(base) => OAuth2Provider::new(name, credentials, GitHub::enterprise(base), api)
                .scopes(["read:user", "user:email"]),
            None => providers::github(credentials, api),
        },
        "gitlab" => match &config.base_url {
            Some(base) => {
                OAuth2Provider::new(name, credentials, GitLab::at(base), api).scopes(["read_user"])
            }
            None => providers::gitlab(credentials, api),
        },
        "discord" => providers::discord(credentials, api),
        "x" | "twitter" => providers::x(credentials, api),
        "google" => providers::google(credentials, api),
        "microsoft" => {
            providers::microsoft(config.tenant.as_deref().unwrap_or("common"), credentials, api)
        }
        "oidc" => {
            let issuer = config.issuer.as_deref().ok_or_else(|| {
                Error::internal(format!(
                    "the `{name}` sign-in provider is OIDC and names no `issuer`"
                ))
            })?;
            let mut source = Oidc::new(issuer, &credentials.client_id);
            if let Some(url) = config.internal_url.as_deref().filter(|url| !url.is_empty()) {
                source = source.reached_at(url);
            }
            if let Some(url) = config.sign_out_url.as_deref().filter(|url| !url.is_empty()) {
                source = source.signs_out_at(url);
            }
            if let Some(endpoints) = known_endpoints(name, config)? {
                source = source.at_known_endpoints(endpoints);
            }
            OAuth2Provider::new(name, credentials, source, api)
                .scopes(["openid", "email", "profile"])
        }
        other => {
            return Err(Error::internal(format!(
                "the `{name}` sign-in provider names the driver `{other}`; the drivers are {}",
                DRIVERS.join(", ")
            )))
        }
    };

    // A built-in registered under another name — `work` for an `oidc` — is
    // still known by the name it was declared under.
    let mut provider = provider.renamed(name);
    if let Some(scopes) = &config.scopes {
        provider = provider.scopes(scopes.iter().cloned());
    }
    for (key, value) in &config.parameters {
        provider = provider.with_parameter(key, value);
    }
    if let Some(prefix) = &config.state_prefix {
        provider = provider.state_prefix(prefix)?;
    }
    if config.basic_auth {
        provider = provider.client_auth(ClientAuth::Basic);
    }
    Ok(provider)
}

/// Providers by name.
#[derive(Default, Clone)]
pub struct Sso {
    providers: BTreeMap<String, Arc<dyn Provider>>,
}

impl Sso {
    /// No providers.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every provider `config` declares, calling out through `http`.
    pub fn from_config(config: &SsoConfig, http: Arc<dyn Transport>) -> Result<Self> {
        let mut sso = Self::new();
        for (name, declaration) in &config.providers {
            let provider = build(name, declaration, Api::new(Arc::clone(&http)))?;
            sso = sso.register(Arc::new(provider));
        }
        Ok(sso)
    }

    /// Add a provider, under its own name.
    #[must_use]
    pub fn register(mut self, provider: Arc<dyn Provider>) -> Self {
        self.providers.insert(provider.name().to_string(), provider);
        self
    }

    /// The provider named `name`.
    ///
    /// # Errors
    ///
    /// A `404` naming the ones that exist — `name` is usually a route
    /// parameter, so an unknown one is a bad URL rather than a server fault.
    pub fn driver(&self, name: &str) -> Result<Arc<dyn Provider>> {
        self.providers.get(name).cloned().ok_or_else(|| {
            Error::not_found(format!(
                "there is no `{name}` sign-in provider; there is {}",
                self.names().join(", ")
            ))
        })
    }

    /// Whether `name` is registered.
    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.providers.contains_key(name)
    }

    /// Every registered name, sorted.
    pub fn names(&self) -> Vec<&str> {
        self.providers.keys().map(String::as_str).collect()
    }
}

impl std::fmt::Debug for Sso {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sso").field("providers", &self.names()).finish()
    }
}
