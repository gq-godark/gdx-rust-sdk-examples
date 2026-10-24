// Client configuration — builder pattern for GodarkClient

use std::collections::HashMap;
use std::env;
use std::time::Duration;

use crate::decimals::InstrumentDecimals;
use crate::error::GodarkError;
use crate::types::AccountId;

/// Default edge base URL (host only). The transport appends `/ws/v1` at
/// connect time.
///
/// Public mainnet is not currently exposed; testnet is the live network for
/// SDK users today and is the SDK default. For local development, override
/// to a localnet edge (`ws://127.0.0.1:13300`) via [`Environment::Localnet`],
/// the `base_url` builder, `GODARK_EDGE_URL`, or `GDX_EDGE_URL`. Either
/// `<host>` or `<host>/ws/v1` resolve to the same endpoint.
const DEFAULT_EDGE_BASE_URL: &str = "wss://api.godark-dex.com";
const DEVNET_EDGE_BASE_URL: &str = "wss://api.devnet.godark-dex.com";
const LOCALNET_EDGE_BASE_URL: &str = "ws://127.0.0.1:13300";

/// Sequencer HPKE static public key for public testnet (64 hex).
const TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX: &str =
    "a9fdd7f26c0de36d82811e9fe1df2509960cd5b25eef037355e209b9222bea7d";

/// Sequencer HPKE static public key for public devnet (64 hex).
const DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX: &str =
    "a6807e2f6cd04b54cc19be2fd4faea2a1239f1e2896912d91222678ab54cdd45";

const DEFAULT_SYMBOLS_JSON: &str = include_str!("../shared/symbols.json");

/// Named deployment target. Selects the default edge / REST URL and, when known,
/// a baked-in sequencer HPKE public key pin.
///
/// Explicit `.base_url(...)` / `.hpke_static_public_key_hex(...)` and env vars
/// still win over these presets. Localnet has no baked pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Public testnet (`wss://api.godark-dex.com`).
    #[default]
    Testnet,
    /// Public devnet (`wss://api.devnet.godark-dex.com`).
    Devnet,
    /// Local `gdx up` edge (`ws://127.0.0.1:13300`).
    Localnet,
}

impl Environment {
    /// Default edge base URL for this environment (host only).
    #[must_use]
    pub const fn edge_base_url(self) -> &'static str {
        match self {
            Self::Testnet => DEFAULT_EDGE_BASE_URL,
            Self::Devnet => DEVNET_EDGE_BASE_URL,
            Self::Localnet => LOCALNET_EDGE_BASE_URL,
        }
    }

    /// Default REST base URL for this environment.
    #[must_use]
    pub const fn rest_base_url(self) -> &'static str {
        match self {
            Self::Testnet => "https://api.godark-dex.com",
            Self::Devnet => "https://api.devnet.godark-dex.com",
            Self::Localnet => "http://127.0.0.1:13300",
        }
    }

    /// Sequencer HPKE static public key (64 hex) when baked in for this environment.
    ///
    /// Testnet and Devnet return a pin; Localnet returns `None` (set via builder or env).
    #[must_use]
    pub const fn hpke_static_public_key_hex(self) -> Option<&'static str> {
        match self {
            Self::Testnet => Some(TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX),
            Self::Devnet => Some(DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX),
            Self::Localnet => None,
        }
    }
}

/// Tunable WebSocket transport (TLS verify, headers, timeouts).
#[derive(Clone)]
pub struct TransportConfig {
    /// When `true`, accept invalid TLS certificates (dev only; not for production).
    pub tls_skip_verify: bool,
    pub extra_headers: HashMap<String, String>,
    pub connect_timeout: Duration,
    pub command_timeout: Duration,
    /// No inbound message for this duration triggers disconnect (see transport heartbeat).
    pub stale_timeout: Duration,
    pub heartbeat_interval: Duration,
    /// Consecutive heartbeat intervals without inbound traffic before stale disconnect.
    pub missed_heartbeat_limit: u32,
}

impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            tls_skip_verify: false,
            extra_headers: HashMap::new(),
            connect_timeout: Duration::from_secs(30),
            command_timeout: Duration::from_secs(30),
            stale_timeout: Duration::from_secs(120),
            heartbeat_interval: Duration::from_secs(30),
            missed_heartbeat_limit: 2,
        }
    }
}

/// Resolved configuration for a GodarkClient.
///
/// Construct via [`GodarkConfigBuilder`]. New fields are `pub(crate)` so
/// external struct-literal construction is not required to keep pace.
#[derive(Clone)]
#[non_exhaustive]
pub struct GodarkConfig {
    /// Legacy opaque WebSocket login token (`api_key`). Empty when using
    /// `api_key_id` + `private_key` (those Ed25519-sign `GET /ws/v1`; the
    /// private key never goes on the socket).
    pub auth_token: String,
    pub base_url: String,
    pub auto_reconnect: bool,
    pub symbol_map: HashMap<String, u64>,
    pub transport: TransportConfig,
    /// Pre-configured account. The edge binds the account to the API key and
    /// does not return it on REST. Resolved from `.account()` or
    /// `GODARK_ACCOUNT` / `GDX_ACCOUNT`. WebSocket login still prefers the
    /// account in the login reply, then this value.
    pub account: Option<AccountId>,
    /// Pinned sequencer HPKE static X25519 public key (64 hex).
    /// From `.hpke_static_public_key_hex()`, `GDX_HPKE_STATIC_PUBLIC_KEY`, or Environment preset.
    pub hpke_static_public_key_hex: Option<String>,
    /// How long [`Confirmation::Book`](crate::types::Confirmation::Book)
    /// waits for an OPEN/reject/fill/cancel update after the fast ack.
    /// Always positive; use [`Confirmation::Ack`](crate::types::Confirmation::Ack)
    /// to skip waiting. Set via
    /// [`GodarkConfigBuilder::place_order_terminal_timeout`].
    pub(crate) place_order_terminal_timeout: Duration,
    /// When true, caller supplied custom symbols via builder; skip edge fetch.
    pub(crate) explicit_symbol_map: bool,
    /// API key id plus PKCS#8 PEM private key. WebSocket login signs
    /// `GET /ws/v1`. REST signs each protected request.
    pub(crate) api_key_id: Option<String>,
    pub(crate) private_key: Option<String>,
    /// Per-`symbol_id` price/quantity decimal scales (from instruments).
    pub(crate) instrument_decimals: HashMap<u64, InstrumentDecimals>,
}

/// `Debug` placeholder for a secret: shows whether it is set, never its value.
pub(crate) fn redact(secret: &Option<String>) -> Option<&'static str> {
    secret.as_ref().map(|_| "<redacted>")
}

impl std::fmt::Debug for TransportConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Header values can carry credentials; show names only.
        let mut header_names: Vec<&str> = self.extra_headers.keys().map(String::as_str).collect();
        header_names.sort_unstable();
        f.debug_struct("TransportConfig")
            .field("tls_skip_verify", &self.tls_skip_verify)
            .field("extra_headers", &header_names)
            .field("connect_timeout", &self.connect_timeout)
            .field("command_timeout", &self.command_timeout)
            .field("stale_timeout", &self.stale_timeout)
            .field("heartbeat_interval", &self.heartbeat_interval)
            .field("missed_heartbeat_limit", &self.missed_heartbeat_limit)
            .finish()
    }
}

impl std::fmt::Debug for GodarkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let auth_token = (!self.auth_token.is_empty()).then_some("<redacted>");
        f.debug_struct("GodarkConfig")
            .field("auth_token", &auth_token)
            .field("base_url", &self.base_url)
            .field("auto_reconnect", &self.auto_reconnect)
            .field("symbol_map", &self.symbol_map)
            .field("transport", &self.transport)
            .field("account", &self.account)
            .field(
                "hpke_static_public_key_hex",
                &self.hpke_static_public_key_hex,
            )
            .field(
                "place_order_terminal_timeout",
                &self.place_order_terminal_timeout,
            )
            .field("explicit_symbol_map", &self.explicit_symbol_map)
            .field("api_key_id", &self.api_key_id)
            .field("private_key", &redact(&self.private_key))
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for GodarkConfigBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GodarkConfigBuilder")
            .field("api_key", &redact(&self.api_key))
            .field("api_key_id", &self.api_key_id)
            .field("private_key", &redact(&self.private_key))
            .field("base_url", &self.base_url)
            .field("environment", &self.environment)
            .field("auto_reconnect", &self.auto_reconnect)
            .field("transport", &self.transport)
            .field("account_input", &self.account_input)
            .field(
                "hpke_static_public_key_hex",
                &self.hpke_static_public_key_hex,
            )
            .field(
                "place_order_terminal_timeout",
                &self.place_order_terminal_timeout,
            )
            .finish_non_exhaustive()
    }
}

impl GodarkConfig {
    /// Timeout used when `place_order` confirmation is [`Confirmation::Book`](crate::types::Confirmation::Book).
    #[must_use]
    pub fn place_order_terminal_timeout(&self) -> Duration {
        self.place_order_terminal_timeout
    }
}

/// Builder for GodarkClient configuration.
pub struct GodarkConfigBuilder {
    api_key: Option<String>,
    api_key_id: Option<String>,
    private_key: Option<String>,
    base_url: Option<String>,
    environment: Environment,
    auto_reconnect: bool,
    symbol_map: HashMap<String, u64>,
    transport: TransportConfig,
    account_input: Option<String>,
    hpke_static_public_key_hex: Option<String>,
    place_order_terminal_timeout: Option<Duration>,
    explicit_symbol_map: bool,
}

impl GodarkConfigBuilder {
    pub fn new() -> Self {
        let symbols: HashMap<String, u64> =
            serde_json::from_str(DEFAULT_SYMBOLS_JSON).expect("default symbols.json must be valid");

        Self {
            api_key: None,
            api_key_id: None,
            private_key: None,
            base_url: None,
            environment: Environment::Testnet,
            auto_reconnect: true,
            symbol_map: symbols,
            transport: TransportConfig::default(),
            account_input: None,
            hpke_static_public_key_hex: None,
            place_order_terminal_timeout: None,
            explicit_symbol_map: false,
        }
    }

    /// Select a named deployment. Defaults to [`Environment::Testnet`].
    pub fn environment(mut self, environment: Environment) -> Self {
        self.environment = environment;
        self
    }

    pub fn transport(mut self, transport: TransportConfig) -> Self {
        self.transport = transport;
        self
    }

    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn api_key_id(mut self, id: impl Into<String>) -> Self {
        self.api_key_id = Some(id.into());
        self
    }

    /// PKCS#8 PEM Ed25519 private key, or a path to that PEM. Also reads
    /// `GODARK_PRIVATE_KEY` / `GDX_PRIVATE_KEY` and the `_PATH` variants.
    pub fn private_key(mut self, pem_or_path: impl Into<String>) -> Self {
        self.private_key = Some(pem_or_path.into());
        self
    }

    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    pub fn auto_reconnect(mut self, enabled: bool) -> Self {
        self.auto_reconnect = enabled;
        self
    }

    /// How long book confirmation waits after the fast ack (must be > 0).
    /// Defaults to the transport `command_timeout`.
    pub fn place_order_terminal_timeout(mut self, timeout: Duration) -> Self {
        self.place_order_terminal_timeout = Some(timeout);
        self
    }

    /// Set the account explicitly. REST does not receive it from the edge
    /// (the key selects the account). WebSocket login uses the login reply
    /// when present, then this value. Falls back to `GODARK_ACCOUNT` /
    /// `GDX_ACCOUNT` at build time. Local stack:
    /// `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.
    pub fn account(mut self, account: impl Into<String>) -> Self {
        self.account_input = Some(account.into());
        self
    }

    /// Pin the sequencer HPKE static X25519 public key (64 hex characters).
    pub fn hpke_static_public_key_hex(mut self, key: impl Into<String>) -> Self {
        self.hpke_static_public_key_hex = Some(key.into());
        self
    }

    pub fn symbol(mut self, name: impl Into<String>, id: u64) -> Self {
        self.explicit_symbol_map = true;
        self.symbol_map.insert(name.into(), id);
        self
    }

    pub fn build(self) -> Result<GodarkConfig, GodarkError> {
        let (auth_token, api_key_id, private_key) =
            match (self.api_key_id, self.private_key, self.api_key) {
                (Some(id), pem, None) => {
                    let pem = resolve_private_key(pem.as_deref()).ok_or_else(|| {
                        GodarkError::Config("private_key is required when using api_key_id".into())
                    })?;
                    (String::new(), Some(id), Some(pem))
                }
                (None, None, Some(key)) => (key, None, None),
                (_, Some(_), Some(_)) | (Some(_), _, Some(_)) => {
                    return Err(GodarkError::Config(
                        "use either api_key or (api_key_id, private_key), not both".into(),
                    ));
                }
                (None, Some(_), _) => {
                    return Err(GodarkError::Config(
                        "api_key_id and private_key must be provided together".into(),
                    ));
                }
                (None, None, None) => {
                    return Err(GodarkError::Config(
                        "provide api_key or both api_key_id and private_key".into(),
                    ));
                }
            };

        let base_url = resolve_edge_base_url_with_default(
            self.base_url.as_deref(),
            self.environment.edge_base_url(),
        );

        let account = match self.account_input {
            Some(raw) => Some(
                raw.trim()
                    .parse()
                    .map_err(|err| GodarkError::Config(format!("invalid account: {err}")))?,
            ),
            None => resolve_account_env(),
        };
        let environment = self.environment;
        let pin_env = if self
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_some()
        {
            infer_environment_from_edge_url(&base_url)
        } else {
            environment
        };
        let hpke_static_public_key_hex = self
            .hpke_static_public_key_hex
            .or_else(resolve_hpke_static_public_key_env)
            .or_else(|| pin_env.hpke_static_public_key_hex().map(str::to_string));

        let place_order_terminal_timeout = self
            .place_order_terminal_timeout
            .unwrap_or(self.transport.command_timeout);
        if place_order_terminal_timeout.is_zero() {
            return Err(GodarkError::Config(
                "place_order_terminal_timeout must be greater than zero".into(),
            ));
        }
        Ok(GodarkConfig {
            auth_token,
            base_url,
            auto_reconnect: self.auto_reconnect,
            symbol_map: self.symbol_map,
            transport: self.transport,
            account,
            hpke_static_public_key_hex,
            place_order_terminal_timeout,
            explicit_symbol_map: self.explicit_symbol_map,
            api_key_id,
            private_key,
            instrument_decimals: crate::instruments::offline_instrument_decimals(),
        })
    }
}

impl Default for GodarkConfigBuilder {
    fn default() -> Self {
        Self::new()
    }
}

fn infer_environment_from_edge_url(base: &str) -> Environment {
    let mut host = base.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://", "wss://", "ws://"] {
        if let Some(rest) = host.strip_prefix(prefix) {
            host = rest.to_string();
            break;
        }
    }
    if let Some(i) = host.find('/') {
        host.truncate(i);
    }
    if let Some(i) = host.find(':') {
        host.truncate(i);
    }
    if host == "127.0.0.1" || host == "localhost" || host.ends_with(".localhost") {
        return Environment::Localnet;
    }
    if host.contains("devnet") {
        return Environment::Devnet;
    }
    if host.contains("godark-dex.com") {
        return Environment::Testnet;
    }
    Environment::Testnet
}

/// Resolve a PKCS#8 PEM: constructor arg wins, then env. A path to a PEM file
/// is read when the value does not contain `BEGIN`.
pub fn resolve_private_key(explicit: Option<&str>) -> Option<String> {
    let raw = if let Some(v) = explicit {
        let trimmed = v.trim();
        if !trimmed.is_empty() {
            Some(trimmed.to_string())
        } else {
            None
        }
    } else {
        [
            "GODARK_PRIVATE_KEY",
            "GDX_PRIVATE_KEY",
            "GODARK_PRIVATE_KEY_PATH",
            "GDX_PRIVATE_KEY_PATH",
        ]
        .into_iter()
        .find_map(|key| {
            env::var(key).ok().and_then(|v| {
                let trimmed = v.trim().to_string();
                (!trimmed.is_empty()).then_some(trimmed)
            })
        })
    }?;
    if raw.contains("BEGIN") {
        if !raw.contains('\n') {
            return Some(raw.replace("\\n", "\n"));
        }
        return Some(raw);
    }
    if let Ok(s) = std::fs::read_to_string(&raw) {
        let trimmed = s.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    Some(raw)
}

/// Resolve account from `GODARK_ACCOUNT` or `GDX_ACCOUNT` environment variables.
fn resolve_account_env() -> Option<AccountId> {
    for key in &["GODARK_ACCOUNT", "GDX_ACCOUNT"] {
        if let Ok(v) = env::var(key) {
            if let Ok(account) = v.trim().parse() {
                return Some(account);
            }
        }
    }
    None
}

fn resolve_hpke_static_public_key_env() -> Option<String> {
    for key in &[
        "GDX_HPKE_STATIC_PUBLIC_KEY",
        "GDX_HPKE_STATIC_PUBKEY",
        "GODARK_HPKE_STATIC_PUBLIC_KEY",
        "VITE_GDX_HPKE_STATIC_PUBKEY",
    ] {
        if let Ok(value) = env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

#[cfg(test)]
fn resolve_edge_base_url(explicit: Option<&str>) -> String {
    resolve_edge_base_url_with_default(explicit, DEFAULT_EDGE_BASE_URL)
}

/// Resolve edge base URL: explicit arg > env vars > `default`.
fn resolve_edge_base_url_with_default(explicit: Option<&str>, default: &str) -> String {
    if let Some(url) = explicit {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    for key in &["GODARK_EDGE_URL", "GDX_EDGE_URL"] {
        if let Ok(v) = env::var(key) {
            let trimmed = v.trim().to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    default.to_string()
}

/// Resolve a base URL to the canonical edge WebSocket endpoint `<base>/ws/v1`.
///
/// Trailing slashes are stripped first, then:
/// - if the input already ends with `/ws/v1` it is returned unchanged;
/// - if the input ends with the legacy `/ws` suffix it is upgraded to `/ws/v1`;
/// - otherwise `/ws/v1` is appended.
pub(crate) fn ws_url(base_url: &str) -> String {
    let url = base_url.trim_end_matches('/');
    if url.ends_with("/ws/v1") {
        url.to_string()
    } else if let Some(stripped) = url.strip_suffix("/ws") {
        format!("{stripped}/ws/v1")
    } else {
        format!("{url}/ws/v1")
    }
}

/// Construct the GoMarket WebSocket URL from a base URL.
///
/// Strips a trailing `/ws/v1` or legacy `/ws` suffix from the base before
/// appending `/ws/gomarket`, so that any of `<host>`, `<host>/ws`, or
/// `<host>/ws/v1` resolve to `<host>/ws/gomarket`.
pub(crate) fn gomarket_url(base_url: &str) -> String {
    let mut url = base_url.trim_end_matches('/').to_string();
    if let Some(stripped) = url.strip_suffix("/ws/v1") {
        url = stripped.to_string();
    } else if let Some(stripped) = url.strip_suffix("/ws") {
        url = stripped.to_string();
    }
    format!("{url}/ws/gomarket")
}

/// True when the resolved URL is the public-docs `/ws/v1` path (ignores trailing slash / query).
pub fn is_docs_wire_url(url: &str) -> bool {
    let cut = url.split(['?', '#']).next().unwrap_or(url);
    cut.trim_end_matches('/').ends_with("/ws/v1")
}

fn env_first(keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Ok(v) = env::var(key) {
            let trimmed = v.trim().to_string();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn env_truthy(keys: &[&str]) -> bool {
    for key in keys {
        if let Ok(v) = env::var(key) {
            let raw = v.trim().to_lowercase();
            if matches!(raw.as_str(), "1" | "true" | "yes" | "on") {
                return true;
            }
        }
    }
    false
}

/// Resolve the market-data WebSocket URL.
///
/// Hosted edges default to `/ws/v1`. Override with `GODARK_MARKET_DATA_WS_URL`,
/// or set `GODARK_MARKET_DATA_USE_GOMARKET=1` for `/ws/gomarket`.
pub fn resolve_market_data_ws_url(base_url: &str) -> String {
    if let Some(override_url) = env_first(&["GODARK_MARKET_DATA_WS_URL", "GDX_MARKET_DATA_WS_URL"])
    {
        return override_url;
    }
    if env_truthy(&[
        "GODARK_MARKET_DATA_USE_GOMARKET",
        "GDX_MARKET_DATA_USE_GOMARKET",
    ]) {
        return gomarket_url(base_url.trim());
    }
    ws_url(base_url.trim())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::{
        gomarket_url, resolve_edge_base_url, resolve_private_key, ws_url, Environment,
        GodarkConfigBuilder, GodarkError,
    };

    /// Serialize tests that mutate process environment variables.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn test_builder_api_key_pair() {
        let cfg = GodarkConfigBuilder::new()
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert!(cfg.auth_token.is_empty());
        assert_eq!(cfg.api_key_id.as_deref(), Some("id"));
        assert!(cfg
            .private_key
            .as_deref()
            .unwrap_or("")
            .contains("BEGIN PRIVATE KEY"));
    }

    #[test]
    fn one_line_escaped_pem_signs() {
        let multi = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f\n-----END PRIVATE KEY-----\n";
        let one = multi.replace('\n', "\\n");
        let resolved = resolve_private_key(Some(&one)).expect("pem");
        assert_eq!(resolved, multi);
        use ed25519_dalek::pkcs8::DecodePrivateKey;
        use ed25519_dalek::{Signer, SigningKey};
        let sign = |pem: &str| {
            SigningKey::from_pkcs8_pem(pem)
                .expect("key")
                .sign(b"1700000000000GET/ws/v1")
                .to_bytes()
        };
        assert_eq!(sign(&resolved), sign(multi));
        let v2 = "-----BEGIN PRIVATE KEY-----\nMFECAQEwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f\ngSEAA6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=\n-----END PRIVATE KEY-----\n";
        assert_eq!(sign(v2), sign(multi));
    }

    const KEY_ENV: [&str; 4] = [
        "GODARK_PRIVATE_KEY",
        "GDX_PRIVATE_KEY",
        "GODARK_PRIVATE_KEY_PATH",
        "GDX_PRIVATE_KEY_PATH",
    ];

    fn take_key_env() -> Vec<(&'static str, Option<String>)> {
        KEY_ENV
            .iter()
            .map(|k| {
                let old = std::env::var(k).ok();
                std::env::remove_var(k);
                (*k, old)
            })
            .collect()
    }

    fn restore_key_env(saved: Vec<(&'static str, Option<String>)>) {
        for (k, v) in saved {
            match v {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }

    #[test]
    fn test_builder_api_key_id_requires_private_key() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = take_key_env();
        let err = GodarkConfigBuilder::new()
            .api_key_id("id")
            .build()
            .unwrap_err();
        restore_key_env(saved);
        assert!(matches!(err, GodarkError::Config(ref msg) if msg.contains("private_key")));
    }

    #[test]
    fn test_builder_legacy_rejects_private_key() {
        let err = GodarkConfigBuilder::new()
            .api_key("k")
            .private_key("pem")
            .build()
            .unwrap_err();
        assert!(matches!(err, GodarkError::Config(ref msg) if msg.contains("not both")));
    }

    #[test]
    fn test_builder_private_key_from_env() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = take_key_env();
        std::env::set_var("GDX_PRIVATE_KEY", "env-pem");
        let cfg = GodarkConfigBuilder::new().api_key_id("id").build();
        restore_key_env(saved);
        let cfg = cfg.unwrap();
        assert!(cfg.auth_token.is_empty());
        assert_eq!(cfg.private_key.as_deref(), Some("env-pem"));
    }

    #[test]
    fn test_builder_private_key_path_from_env() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = take_key_env();
        let path = std::env::temp_dir().join(format!("godark-cfg-{}.pem", std::process::id()));
        std::fs::write(
            &path,
            "-----BEGIN PRIVATE KEY-----\nx\n-----END PRIVATE KEY-----\n",
        )
        .unwrap();
        std::env::set_var("GODARK_PRIVATE_KEY_PATH", &path);
        let cfg = GodarkConfigBuilder::new().api_key_id("id").build();
        restore_key_env(saved);
        std::fs::remove_file(&path).ok();
        let pem = cfg.unwrap().private_key.unwrap_or_default();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----"), "{pem}");
    }

    #[test]
    fn test_resolve_private_key_prefers_constructor() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("GDX_PRIVATE_KEY", "from-env");
        assert_eq!(
            resolve_private_key(Some("explicit")),
            Some("explicit".into())
        );
        std::env::remove_var("GDX_PRIVATE_KEY");
    }

    #[test]
    fn test_resolve_private_key_from_godark_env() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("GODARK_PRIVATE_KEY", "godark-pw");
        std::env::set_var("GDX_PRIVATE_KEY", "gdx-pw");
        assert_eq!(resolve_private_key(None), Some("godark-pw".into()));
        std::env::remove_var("GODARK_PRIVATE_KEY");
        std::env::remove_var("GDX_PRIVATE_KEY");
    }

    #[test]
    fn test_builder_place_order_terminal_timeout_default() {
        let cfg = GodarkConfigBuilder::new().api_key("k").build().unwrap();
        assert_eq!(
            cfg.place_order_terminal_timeout(),
            cfg.transport.command_timeout
        );
    }

    #[test]
    fn test_builder_place_order_terminal_timeout_custom() {
        use std::time::Duration;
        let cfg = GodarkConfigBuilder::new()
            .api_key("k")
            .place_order_terminal_timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        assert_eq!(cfg.place_order_terminal_timeout(), Duration::from_secs(5));
    }

    #[test]
    fn test_builder_legacy_api_key() {
        let cfg = GodarkConfigBuilder::new().api_key("mykey").build().unwrap();
        assert_eq!(cfg.auth_token, "mykey");
    }

    #[test]
    fn test_builder_both_auth_modes_errors() {
        let err = GodarkConfigBuilder::new()
            .api_key("k")
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap_err();
        assert!(matches!(err, GodarkError::Config(ref msg) if msg.contains("not both")));
    }

    #[test]
    fn test_builder_no_auth_errors() {
        let err = GodarkConfigBuilder::new().build().unwrap_err();
        assert!(matches!(err, GodarkError::Config(ref msg) if msg.contains("provide api_key")));
    }

    #[test]
    fn test_builder_incomplete_pair_errors() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::remove_var("GODARK_PRIVATE_KEY");
        std::env::remove_var("GDX_PRIVATE_KEY");
        let err = GodarkConfigBuilder::new()
            .api_key_id("id")
            .build()
            .unwrap_err();
        assert!(matches!(err, GodarkError::Config(ref msg) if msg.contains("private_key")));
    }

    #[test]
    fn test_builder_default_symbols() {
        let cfg = GodarkConfigBuilder::new().api_key("k").build().unwrap();
        assert_eq!(cfg.symbol_map.get("BTC-USDC-PERP"), Some(&1));
        assert_eq!(cfg.symbol_map.get("ETH-USDC-PERP"), Some(&2));
        // SOL is id 5 in prod (id 3 is BNB); see new-sdks parity audit.
        assert_eq!(cfg.symbol_map.get("SOL-USDC-PERP"), Some(&5));
    }

    #[test]
    fn test_default_symbols_from_shared_json() {
        let raw: HashMap<String, u64> =
            serde_json::from_str(super::DEFAULT_SYMBOLS_JSON).expect("parse");
        assert_eq!(raw.len(), 3);
    }

    #[test]
    fn test_builder_custom_symbol() {
        let cfg = GodarkConfigBuilder::new()
            .api_key("k")
            .symbol("DOGE-USDC-PERP", 8)
            .build()
            .unwrap();
        assert_eq!(cfg.symbol_map.get("DOGE-USDC-PERP"), Some(&8));
    }

    #[test]
    fn test_builder_auto_reconnect_default() {
        let cfg = GodarkConfigBuilder::new().api_key("k").build().unwrap();
        assert!(cfg.auto_reconnect);
    }

    #[test]
    fn test_transport_config_heartbeat_defaults() {
        use std::time::Duration;

        use super::TransportConfig;

        let cfg = TransportConfig::default();
        assert_eq!(cfg.heartbeat_interval, Duration::from_secs(30));
        assert_eq!(cfg.stale_timeout, Duration::from_secs(120));
        assert_eq!(cfg.missed_heartbeat_limit, 2);
    }

    #[test]
    fn test_builder_default_environment_uses_baked_hpke_pin() {
        let _guard = ENV_LOCK.lock().unwrap();
        for key in [
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
        ] {
            std::env::remove_var(key);
        }

        let cfg = GodarkConfigBuilder::new()
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert_eq!(cfg.base_url, "wss://api.godark-dex.com");
        assert_eq!(
            cfg.hpke_static_public_key_hex.as_deref(),
            Some(super::TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
    }

    #[test]
    fn test_builder_devnet_url_and_baked_hpke_pin() {
        let _guard = ENV_LOCK.lock().unwrap();
        for key in [
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
        ] {
            std::env::remove_var(key);
        }

        let cfg = GodarkConfigBuilder::new()
            .environment(Environment::Devnet)
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert_eq!(cfg.base_url, "wss://api.devnet.godark-dex.com");
        assert_eq!(
            cfg.hpke_static_public_key_hex.as_deref(),
            Some(super::DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
    }

    #[test]
    fn test_builder_localnet_has_no_baked_hpke_pin() {
        let _guard = ENV_LOCK.lock().unwrap();
        for key in [
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
        ] {
            std::env::remove_var(key);
        }

        let cfg = GodarkConfigBuilder::new()
            .environment(Environment::Localnet)
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert_eq!(cfg.base_url, "ws://127.0.0.1:13300");
        assert_eq!(cfg.hpke_static_public_key_hex, None);
    }

    #[test]
    fn test_builder_explicit_hpke_pin() {
        let cfg = GodarkConfigBuilder::new()
            .environment(Environment::Testnet)
            .hpke_static_public_key_hex("11".repeat(32))
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert_eq!(
            cfg.hpke_static_public_key_hex.as_deref(),
            Some("1111111111111111111111111111111111111111111111111111111111111111")
        );
    }

    #[test]
    fn test_builder_env_hpke_overrides_environment_preset() {
        let _guard = ENV_LOCK.lock().unwrap();
        for key in [
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
        ] {
            std::env::remove_var(key);
        }
        let env_pin = "22".repeat(32);
        std::env::set_var("GDX_HPKE_STATIC_PUBLIC_KEY", &env_pin);

        let cfg = GodarkConfigBuilder::new()
            .environment(Environment::Testnet)
            .api_key_id("id")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        assert_eq!(
            cfg.hpke_static_public_key_hex.as_deref(),
            Some(env_pin.as_str())
        );

        std::env::remove_var("GDX_HPKE_STATIC_PUBLIC_KEY");
    }

    #[test]
    fn test_builder_invalid_account_is_an_error() {
        let err = GodarkConfigBuilder::new()
            .api_key("k")
            .account("not-a-base58-account")
            .build()
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("invalid account"), "{msg}");
    }

    #[test]
    fn test_resolve_edge_base_url_explicit() {
        assert_eq!(
            resolve_edge_base_url(Some("wss://custom.example")),
            "wss://custom.example"
        );
    }

    #[test]
    fn test_resolve_edge_base_url_default() {
        let _guard = ENV_LOCK.lock().unwrap();
        let old_godark = std::env::var("GODARK_EDGE_URL").ok();
        let old_gdx = std::env::var("GDX_EDGE_URL").ok();
        std::env::remove_var("GODARK_EDGE_URL");
        std::env::remove_var("GDX_EDGE_URL");

        assert_eq!(resolve_edge_base_url(None), "wss://api.godark-dex.com");

        if let Some(v) = old_godark {
            std::env::set_var("GODARK_EDGE_URL", v);
        }
        if let Some(v) = old_gdx {
            std::env::set_var("GDX_EDGE_URL", v);
        }
    }

    #[test]
    fn test_ws_url_appends_ws() {
        assert_eq!(ws_url("wss://example.com"), "wss://example.com/ws/v1");
    }

    #[test]
    fn test_ws_url_no_double_ws() {
        assert_eq!(ws_url("wss://example.com/ws"), "wss://example.com/ws/v1");
    }

    #[test]
    fn test_ws_url_idempotent_v1() {
        assert_eq!(ws_url("wss://x.com/ws/v1"), "wss://x.com/ws/v1");
    }

    #[test]
    fn test_ws_url_trailing_slash_v1() {
        assert_eq!(ws_url("wss://x.com/ws/v1/"), "wss://x.com/ws/v1");
    }

    #[test]
    fn test_gomarket_url_strips_ws() {
        assert_eq!(
            gomarket_url("wss://example.com/ws"),
            "wss://example.com/ws/gomarket"
        );
    }

    #[test]
    fn test_gomarket_url_strips_ws_v1() {
        assert_eq!(gomarket_url("wss://x.com/ws/v1"), "wss://x.com/ws/gomarket");
    }

    #[test]
    fn test_gomarket_url_plain() {
        assert_eq!(
            gomarket_url("wss://example.com"),
            "wss://example.com/ws/gomarket"
        );
    }
}
