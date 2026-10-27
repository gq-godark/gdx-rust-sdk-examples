//! REST trading client for the GoDark DEX.
//!
//! 1. Protected requests are Ed25519 signed with the API key's PKCS#8 private
//!    key (`API-Key`, `API-Timestamp`, `API-Signature`). The edge resolves the account from the
//!    key and does not mint a JWT. Callers set the account with `.account()`
//!    or `GODARK_ACCOUNT` / `GDX_ACCOUNT`. Local stack account:
//!    `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.
//! 2. Encrypted orders: one-shot HPKE per request (`encapped_key` + `request_id`,
//!    `OrderHeader.conn_id = 0`) matching gdx-edge / gdx-sequencer.
//! 3. Private Get Order is an encrypted `get_order` on `POST /api/v1/orders`.
//!    The reply is a decrypted `GetOrderReply` / `OrderRow`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::config::{resolve_private_key, Environment};
use crate::enums::{OrderStatus, OrderType, Side, TimeInForce};
use crate::error::GodarkError;
use crate::hpke::{self, parse_pinned_static_public_key};
use crate::order_error_code::{make_order_error_from_code, make_order_error_from_json};
use crate::order_recovery;
use crate::proto_bridge;
use crate::rest_transport::{RestSigner, RestTransport};
use crate::session::CryptoSession;
use crate::types::{
    AccountId, AccountMarginUpdate, LeverageSettings, MeProfile, OpenOrdersSnapshot, OrderAck,
    OrderRow, PositionsSnapshot,
};

const DEFAULT_SYMBOLS_JSON: &str = include_str!("../shared/symbols.json");

/// Translate a `ws[s]://host[:port][/...]` URL to its sibling `http[s]://`
/// URL so a single `EDGE_URL` env var can configure both the WebSocket and
/// REST clients (the localnet edge serves both protocols on the same
/// listener; matches the C++ / Python SDKs).
fn derive_http_from_ws(url: &str) -> Option<String> {
    let rewritten = if let Some(rest) = url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        return None;
    };
    Some(strip_ws_suffix(&rewritten))
}

/// Drop a trailing `/ws/v1` or `/ws` so a WebSocket URL can mint REST tokens
/// against the same origin (`https://host/api/v1/...`, not `https://host/ws/v1/api/...`).
fn strip_ws_suffix(url: &str) -> String {
    let cut = url.split(['?', '#']).next().unwrap_or(url);
    let trimmed = cut.trim_end_matches('/');
    if let Some(idx) = trimmed.find("/ws/v1") {
        return trimmed[..idx].to_string();
    }
    if let Some(stripped) = trimmed.strip_suffix("/ws") {
        return stripped.to_string();
    }
    trimmed.to_string()
}

/// Resolve the REST base URL by checking, in order:
///   1. The explicit `rest_base_url` builder field.
///   2. `GODARK_REST_URL` / `GDX_REST_URL`.
///   3. `GODARK_EDGE_URL` / `GDX_EDGE_URL` / `GODARK_BASE_URL` (with
///      `ws[s]://` rewritten to `http[s]://`).
///   4. The environment preset default (testnet unless overridden).
pub(crate) fn resolve_rest_base_url(explicit: Option<String>) -> String {
    resolve_rest_base_url_with_default(explicit, Environment::Testnet.rest_base_url())
}

fn resolve_rest_base_url_with_default(explicit: Option<String>, default: &str) -> String {
    if let Some(url) = explicit {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            if let Some(http_url) = derive_http_from_ws(trimmed) {
                return http_url.trim_end_matches('/').to_string();
            }
            return trimmed.to_string();
        }
    }
    for key in &["GODARK_REST_URL", "GDX_REST_URL"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim().trim_end_matches('/').to_string();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
    }
    for key in &["GODARK_EDGE_URL", "GDX_EDGE_URL", "GODARK_BASE_URL"] {
        if let Ok(v) = std::env::var(key) {
            if let Some(http_url) = derive_http_from_ws(v.trim()) {
                let trimmed = http_url.trim_end_matches('/').to_string();
                if !trimmed.is_empty() {
                    return trimmed;
                }
            }
        }
    }
    default.trim_end_matches('/').to_string()
}

/// REST-local sequencer HPKE pins (baked for testnet/devnet; localnet env-only).
/// WS trading pins remain in [`crate::config::Environment`] for a later change.
const REST_TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX: &str =
    "a9fdd7f26c0de36d82811e9fe1df2509960cd5b25eef037355e209b9222bea7d";
const REST_DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX: &str =
    "a6807e2f6cd04b54cc19be2fd4faea2a1239f1e2896912d91222678ab54cdd45";

/// Infer [`Environment`] from a REST origin for HPKE pin selection.
pub(crate) fn infer_environment_from_rest_url(rest_base: &str) -> Environment {
    let mut host = rest_base.trim().to_ascii_lowercase();
    for prefix in ["https://", "http://", "wss://", "ws://"] {
        if let Some(rest) = host.strip_prefix(prefix) {
            host = rest.to_string();
            break;
        }
    }
    let host = host
        .split('/')
        .next()
        .unwrap_or(host.as_str())
        .split(':')
        .next()
        .unwrap_or("");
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

fn rest_baked_hpke_pin(env: Environment) -> Option<&'static str> {
    match env {
        Environment::Testnet => Some(REST_TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX),
        Environment::Devnet => Some(REST_DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX),
        Environment::Localnet => None,
    }
}

/// Resolve the REST HPKE pin: explicit → env vars → baked Testnet/Devnet → None.
pub(crate) fn resolve_rest_hpke_pin(explicit: Option<String>, env: Environment) -> Option<String> {
    if let Some(value) = explicit {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    for key in &[
        "GDX_HPKE_STATIC_PUBLIC_KEY",
        "GDX_HPKE_STATIC_PUBKEY",
        "GODARK_HPKE_STATIC_PUBLIC_KEY",
        "VITE_GDX_HPKE_STATIC_PUBKEY",
    ] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    rest_baked_hpke_pin(env).map(str::to_string)
}

fn json_u128(value: &Value, key: &str) -> Option<u128> {
    value.get(key).and_then(|field| {
        field
            .as_u64()
            .map(u128::from)
            .or_else(|| field.as_str().and_then(|raw| raw.parse().ok()))
    })
}

fn json_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|field| {
        field
            .as_u64()
            .or_else(|| field.as_str().and_then(|raw| raw.parse().ok()))
    })
}

/// Builder for [`GodarkRestClient`] — separate from `GodarkConfigBuilder` (WS) to
/// keep the WS surface unchanged and allow REST-only consumers to compose a client
/// without touching WS-specific knobs (TLS, heartbeat, etc.).
pub struct GodarkRestClientBuilder {
    api_key: Option<String>,
    api_key_id: Option<String>,
    private_key: Option<String>,
    rest_base_url: Option<String>,
    /// When unset, inferred from the resolved REST base URL for HPKE pin selection.
    environment: Option<Environment>,
    account_input: Option<String>,
    hpke_static_public_key_hex: Option<String>,
    symbol_map: HashMap<String, u64>,
    explicit_symbol_map: bool,
}

impl GodarkRestClientBuilder {
    pub fn new() -> Self {
        let symbol_map: HashMap<String, u64> =
            serde_json::from_str(DEFAULT_SYMBOLS_JSON).expect("default symbols.json");
        Self {
            api_key: None,
            api_key_id: None,
            private_key: None,
            rest_base_url: None,
            environment: None,
            account_input: None,
            hpke_static_public_key_hex: None,
            symbol_map,
            explicit_symbol_map: false,
        }
    }

    /// Select a named deployment. When unset, the REST base URL is used to
    /// infer the environment for HPKE pin baking (defaults URL to testnet).
    /// Explicit `.rest_base_url(...)` / env vars still win over the URL preset.
    pub fn environment(mut self, environment: Environment) -> Self {
        self.environment = Some(environment);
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

    pub fn private_key(mut self, pem_or_path: impl Into<String>) -> Self {
        self.private_key = Some(pem_or_path.into());
        self
    }

    pub fn rest_base_url(mut self, url: impl Into<String>) -> Self {
        self.rest_base_url = Some(url.into());
        self
    }

    /// Account the edge binds to this API key. REST does not return it.
    /// Local stack: `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.
    pub fn account(mut self, id: impl Into<String>) -> Self {
        self.account_input = Some(id.into());
        self
    }

    pub fn hpke_static_public_key_hex(mut self, key: impl Into<String>) -> Self {
        self.hpke_static_public_key_hex = Some(key.into());
        self
    }

    pub fn symbol(mut self, name: impl Into<String>, id: u64) -> Self {
        self.explicit_symbol_map = true;
        self.symbol_map.insert(name.into(), id);
        self
    }

    pub fn build(self) -> Result<GodarkRestClient, GodarkError> {
        let (api_key_id, private_key, legacy_auth_token) =
            match (self.api_key_id, self.private_key, self.api_key) {
                (Some(id), pem, None) => {
                    let pem = resolve_private_key(pem.as_deref()).ok_or_else(|| {
                        GodarkError::Config("private_key is required when using api_key_id".into())
                    })?;
                    (Some(id), Some(pem), None)
                }
                (None, None, Some(key)) => (None, None, Some(key)),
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

        let base_url = resolve_rest_base_url_with_default(
            self.rest_base_url,
            self.environment
                .unwrap_or(Environment::Testnet)
                .rest_base_url(),
        );

        let account = match self.account_input {
            Some(raw) => Some(
                raw.trim()
                    .parse()
                    .map_err(|err| GodarkError::Config(format!("invalid account: {err}")))?,
            ),
            None => {
                let mut from_env = None;
                for k in &["GODARK_ACCOUNT", "GDX_ACCOUNT"] {
                    if let Ok(v) = std::env::var(k) {
                        if let Ok(account) = v.trim().parse() {
                            from_env = Some(account);
                            break;
                        }
                    }
                }
                from_env
            }
        };

        let environment = self
            .environment
            .unwrap_or_else(|| infer_environment_from_rest_url(&base_url));
        let hpke_static_public_key_hex =
            resolve_rest_hpke_pin(self.hpke_static_public_key_hex, environment);

        let signer = match (api_key_id, private_key) {
            (Some(id), Some(pem)) => Some(RestSigner::from_pem(id, &pem)?),
            _ => None,
        };
        let _ = legacy_auth_token;

        Ok(GodarkRestClient {
            http: RestTransport::new(base_url.clone()),
            rest_base_url: base_url,
            next_request_id: AtomicU64::new(1),
            hpke_static_public_key_hex,
            symbol_map: self.symbol_map,
            explicit_symbol_map: self.explicit_symbol_map,
            instrument_decimals: crate::instruments::offline_instrument_decimals(),
            signer,
            connected: false,
            account,
        })
    }
}

impl Default for GodarkRestClientBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for GodarkRestClientBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::config::redact;
        f.debug_struct("GodarkRestClientBuilder")
            .field("api_key", &redact(&self.api_key))
            .field("api_key_id", &self.api_key_id)
            .field("private_key", &redact(&self.private_key))
            .field("rest_base_url", &self.rest_base_url)
            .field("environment", &self.environment)
            .field("account_input", &self.account_input)
            .field(
                "hpke_static_public_key_hex",
                &self.hpke_static_public_key_hex,
            )
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for GodarkRestClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GodarkRestClient")
            .field("rest_base_url", &self.rest_base_url)
            .field("account", &self.account)
            .field("connected", &self.connected)
            .field("signer", &self.signer)
            .field(
                "hpke_static_public_key_hex",
                &self.hpke_static_public_key_hex,
            )
            .finish_non_exhaustive()
    }
}

/// REST trading orchestrator. Encrypts every order client-side; the edge only forwards.
pub struct GodarkRestClient {
    http: RestTransport,
    rest_base_url: String,
    next_request_id: AtomicU64,
    hpke_static_public_key_hex: Option<String>,
    symbol_map: HashMap<String, u64>,
    explicit_symbol_map: bool,
    instrument_decimals: HashMap<u64, crate::decimals::InstrumentDecimals>,
    signer: Option<RestSigner>,
    connected: bool,
    account: Option<AccountId>,
}

impl GodarkRestClient {
    pub fn builder() -> GodarkRestClientBuilder {
        GodarkRestClientBuilder::new()
    }

    pub fn account(&self) -> Option<AccountId> {
        self.account
    }

    fn resolve_symbol(&self, symbol: &str) -> Result<u64, GodarkError> {
        self.symbol_map.get(symbol).copied().ok_or_else(|| {
            GodarkError::Config(format!(
                "Unknown symbol '{symbol}'. Known: {:?}",
                self.symbol_map.keys().collect::<Vec<_>>()
            ))
        })
    }

    fn resolve_decimals(&self, symbol_id: u64) -> crate::decimals::InstrumentDecimals {
        self.instrument_decimals
            .get(&symbol_id)
            .copied()
            .unwrap_or(crate::decimals::InstrumentDecimals::FALLBACK)
    }

    fn current_account(&self) -> Result<AccountId, GodarkError> {
        self.account
            .ok_or_else(|| GodarkError::Session("account missing — set via builder or env".into()))
    }

    fn current_signer(&self) -> Result<&RestSigner, GodarkError> {
        if !self.connected {
            return Err(GodarkError::Session(
                "Not connected — call .connect() first".into(),
            ));
        }
        self.signer.as_ref().ok_or_else(|| {
            GodarkError::Config(
                "REST requests are Ed25519-signed with api_key_id and private_key".into(),
            )
        })
    }

    /// Load instruments (unsigned) and require an explicit account.
    ///
    /// The edge resolves the account from the API key and does not return it.
    /// Set `.account()` or `GODARK_ACCOUNT` / `GDX_ACCOUNT` before connect.
    /// Local stack account: `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.
    pub async fn connect(&mut self) -> Result<(), GodarkError> {
        if self.signer.is_none() {
            return Err(GodarkError::Config(
                "REST requests are Ed25519-signed with api_key_id and private_key; legacy api_key cannot sign"
                    .into(),
            ));
        }
        if self.account.is_none() {
            return Err(GodarkError::Session(
                "account is not returned by the edge; set .account() or GODARK_ACCOUNT / GDX_ACCOUNT (local stack: 4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM)"
                    .into(),
            ));
        }
        if !self.explicit_symbol_map {
            let catalog = crate::instruments::load_catalog_from_edge(&self.rest_base_url).await;
            self.symbol_map = catalog.symbol_map;
            self.instrument_decimals = catalog.decimals;
        }
        self.connected = true;
        Ok(())
    }

    /// Drop the local session. There is no token to revoke.
    pub async fn disconnect(&mut self) -> Result<(), GodarkError> {
        self.connected = false;
        Ok(())
    }

    /// Place an encrypted order.
    ///
    /// `client_order_id`, when set, is sealed inside `PlaceOrderInput`.
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order(
        &mut self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: &str,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
        client_order_id: Option<String>,
    ) -> Result<OrderAck, GodarkError> {
        self.place_order_with_options(
            symbol,
            side,
            order_type,
            Some(quantity),
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            client_order_id,
            crate::types::PlaceOrderOptions::default(),
        )
        .await
    }

    /// Place an encrypted order with optional flags or quote-notional sizing.
    ///
    /// Pass `None` for `quantity` and set
    /// [`PlaceOrderOptions::quote_notional`](crate::types::PlaceOrderOptions::quote_notional)
    /// to size in quote currency. Exactly one sizing field must be set. Prices
    /// and sizes are human decimal strings (not `f64`).
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order_with_options(
        &mut self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: Option<&str>,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
        client_order_id: Option<String>,
        mut options: crate::types::PlaceOrderOptions,
    ) -> Result<OrderAck, GodarkError> {
        if client_order_id.is_some() {
            options.client_order_id = client_order_id;
        }
        let placed_client_order_id = options.client_order_id.clone();
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();

        let plaintext = proto_bridge::build_place_order_proto(
            symbol_id,
            side,
            order_type,
            quantity,
            uuid.as_bytes(),
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            &corr_id,
            options,
            timestamp_ns(),
            self.resolve_decimals(symbol_id),
        )?;

        match self
            .send_encrypted_order(EncryptedCall::new("place", symbol_id, &plaintext, &corr_id))
            .await
        {
            Ok(ack) => Ok(ack),
            Err(err) => {
                let query_id = placed_client_order_id.clone().unwrap_or_default();
                let place_symbol = symbol.to_string();
                order_recovery::recover_unconfirmed_place(
                    placed_client_order_id.as_deref(),
                    err,
                    || self.get_order_by_client_id_hint(&query_id, Some(place_symbol.as_str())),
                )
                .await
            }
        }
    }

    pub async fn cancel_order(
        &mut self,
        order_id: &str,
        symbol: &str,
    ) -> Result<OrderAck, GodarkError> {
        let symbol_id = self.resolve_symbol(symbol)?;
        self.cancel_order_for_symbol_id(order_id, symbol_id).await
    }

    async fn cancel_order_for_symbol_id(
        &mut self,
        order_id: &str,
        symbol_id: u64,
    ) -> Result<OrderAck, GodarkError> {
        if symbol_id == 0 {
            return Err(GodarkError::InvalidInput(
                "cannot cancel an order with symbol_id 0".into(),
            ));
        }
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        let plaintext =
            proto_bridge::build_cancel_order_proto(oid, uuid.as_bytes(), symbol_id, &corr_id);
        let ack = self
            .send_encrypted_order(
                EncryptedCall::new("cancel", symbol_id, &plaintext, &corr_id)
                    .route(EncryptedRoute::DeletePathId(order_id.to_string())),
            )
            .await?;
        Ok(ack)
    }

    /// Get Order by client id, then cancel that venue order on the row's symbol.
    /// Terminal rows are not cancelled.
    pub async fn cancel_order_by_client_id(
        &mut self,
        client_order_id: &str,
        symbol: &str,
    ) -> Result<OrderAck, GodarkError> {
        let row = self.get_order_by_client_id(client_order_id).await?;
        if is_terminal_status(row.order_status) {
            return Err(GodarkError::InvalidInput(
                "cannot cancel a terminal order".into(),
            ));
        }
        if row.symbol_id == 0 {
            return Err(GodarkError::InvalidInput(
                "cannot cancel an order with symbol_id 0".into(),
            ));
        }
        let _ = symbol;
        self.cancel_order_for_symbol_id(&row.order_id, row.symbol_id)
            .await
    }

    pub async fn modify_order(
        &mut self,
        order_id: &str,
        symbol: &str,
        new_price: Option<&str>,
        new_quantity: Option<&str>,
        new_trigger_price: Option<&str>,
    ) -> Result<OrderAck, GodarkError> {
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        let plaintext = proto_bridge::build_modify_order_proto(
            oid,
            uuid.as_bytes(),
            symbol_id,
            new_price,
            new_quantity,
            new_trigger_price,
            &corr_id,
            self.resolve_decimals(symbol_id),
        )?;
        self.send_encrypted_order(
            EncryptedCall::new("modify", symbol_id, &plaintext, &corr_id)
                .route(EncryptedRoute::PatchPathId(order_id.to_string())),
        )
        .await
    }

    /// Private Get Order by venue id. Decrypts `GetOrderReply`.
    pub async fn get_order(&mut self, order_id: &str) -> Result<OrderRow, GodarkError> {
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        if oid == 0 {
            return Err(GodarkError::InvalidInput(
                "get order requires a non-zero order_id".into(),
            ));
        }
        self.query_order(oid, None, None).await
    }

    /// Private Get Order by bot client id (`order_id` unset).
    pub async fn get_order_by_client_id(&mut self, coid: &str) -> Result<OrderRow, GodarkError> {
        self.get_order_by_client_id_hint(coid, None).await
    }

    async fn get_order_by_client_id_hint(
        &mut self,
        coid: &str,
        symbol_hint: Option<&str>,
    ) -> Result<OrderRow, GodarkError> {
        let id = proto_bridge::normalize_client_order_id(Some(coid))?
            .ok_or_else(|| GodarkError::InvalidInput("client_order_id is empty".into()))?;
        self.query_order(0, Some(&id), symbol_hint).await
    }

    async fn query_order(
        &mut self,
        order_id: u64,
        client_order_id: Option<&str>,
        symbol_hint: Option<&str>,
    ) -> Result<OrderRow, GodarkError> {
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let plaintext = proto_bridge::build_get_order_proto(
            uuid.as_bytes(),
            order_id,
            client_order_id,
            &corr_id,
        )?;
        let (sealed, raw) = self
            .send_encrypted(EncryptedCall::new(
                "get_order",
                order_recovery::query_symbol_id(
                    &self.symbol_map,
                    Some("BTC-USDC-PERP"),
                    symbol_hint,
                ),
                &plaintext,
                &corr_id,
            ))
            .await?;
        proto_bridge::interpret_get_order(self.decrypt_rest_node_response(&sealed, &raw)?)
    }

    fn admission_symbol_id(&self) -> u64 {
        order_recovery::query_symbol_id(&self.symbol_map, Some("BTC-USDC-PERP"), None)
    }

    /// Fetch cached per-symbol leverage settings via `GET /api/v1/leverage`.
    pub async fn get_leverage(&self) -> Result<LeverageSettings, GodarkError> {
        let data = self.http.get_leverage(self.current_signer()?).await?;
        serde_json::from_value(data)
            .map_err(|e| GodarkError::Connection(format!("parse leverage settings: {e}")))
    }

    /// Update leverage for `symbol` via encrypted `POST /api/v1/leverage`.
    pub async fn update_leverage(
        &mut self,
        symbol: &str,
        leverage: u32,
    ) -> Result<OrderAck, GodarkError> {
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let lev = leverage.max(1);
        let plaintext =
            proto_bridge::build_update_leverage_proto(uuid.as_bytes(), symbol_id, lev, &corr_id);
        self.send_encrypted_order(
            EncryptedCall::new("update_leverage", symbol_id, &plaintext, &corr_id)
                .route(EncryptedRoute::PostPath("/api/v1/leverage"))
                .leverage(lev),
        )
        .await
    }

    /// Live open orders via encrypted `POST /api/v1/openOrders`.
    pub async fn get_open_orders(&mut self) -> Result<OpenOrdersSnapshot, GodarkError> {
        match self
            .snapshot_rpc(
                "get_open_orders",
                proto_bridge::build_get_open_orders_proto,
                "/api/v1/openOrders",
            )
            .await?
        {
            proto_bridge::NodeResponseKind::OpenOrdersSnapshot(s) => Ok(s),
            other => Err(snapshot_rpc_error(other, "open_orders_snapshot")),
        }
    }

    /// Live positions via encrypted `POST /api/v1/positions`.
    pub async fn get_positions(&mut self) -> Result<PositionsSnapshot, GodarkError> {
        match self
            .snapshot_rpc(
                "get_positions",
                proto_bridge::build_get_positions_proto,
                "/api/v1/positions",
            )
            .await?
        {
            proto_bridge::NodeResponseKind::PositionsSnapshot(s) => Ok(s),
            other => Err(snapshot_rpc_error(other, "positions_snapshot")),
        }
    }

    /// Live account margin via encrypted `POST /api/v1/account`.
    pub async fn get_account(&mut self) -> Result<AccountMarginUpdate, GodarkError> {
        match self
            .snapshot_rpc(
                "get_account",
                proto_bridge::build_get_account_proto,
                "/api/v1/account",
            )
            .await?
        {
            proto_bridge::NodeResponseKind::AccountMarginUpdate(s) => Ok(s),
            other => Err(snapshot_rpc_error(other, "account_margin_update")),
        }
    }

    /// Bulk cancel-replace via encrypted `POST /api/v1/orders/massQuote`.
    pub async fn mass_quote(
        &mut self,
        symbol: &str,
        legs: &[crate::types::MassQuoteLegInput],
        post_only: Option<bool>,
    ) -> Result<crate::types::MassQuoteAck, GodarkError> {
        if legs.is_empty() || legs.len() > 20 {
            return Err(GodarkError::InvalidInput(
                "mass quote accepts 1..=20 legs".into(),
            ));
        }
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let plaintext = proto_bridge::build_mass_quote_proto(
            symbol_id,
            uuid.as_bytes(),
            legs,
            &corr_id,
            post_only,
            self.resolve_decimals(symbol_id),
        )?;
        let (sealed, raw) = self
            .send_encrypted(
                EncryptedCall::new("mass_quote", symbol_id, &plaintext, &corr_id)
                    .route(EncryptedRoute::PostPath("/api/v1/orders/massQuote")),
            )
            .await?;
        match self.decrypt_rest_node_response(&sealed, &raw)? {
            proto_bridge::NodeResponseKind::MassQuoteAck { ack, .. } => Ok(ack),
            other => Err(snapshot_rpc_error(other, "mass_quote_ack")),
        }
    }

    /// Cancel up to 20 resting orders via encrypted `POST /api/v1/orders`.
    pub async fn batch_cancel(
        &mut self,
        symbol: &str,
        order_ids: &[u64],
    ) -> Result<crate::types::BatchCancelAck, GodarkError> {
        if order_ids.is_empty() || order_ids.len() > 20 {
            return Err(GodarkError::InvalidInput(
                "batch cancel accepts 1..=20 order ids".into(),
            ));
        }
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let plaintext =
            proto_bridge::build_batch_cancel_proto(symbol_id, uuid.as_bytes(), order_ids, &corr_id);
        let (sealed, raw) = self
            .send_encrypted(EncryptedCall::new(
                "batch_cancel",
                symbol_id,
                &plaintext,
                &corr_id,
            ))
            .await?;
        match self.decrypt_rest_node_response(&sealed, &raw)? {
            proto_bridge::NodeResponseKind::BatchCancelAck(ack) => Ok(ack),
            other => Err(snapshot_rpc_error(other, "batch_cancel_ack")),
        }
    }

    /// Post-only amend up to 20 resting orders via encrypted `POST /api/v1/orders`.
    pub async fn batch_modify(
        &mut self,
        symbol: &str,
        legs: &[crate::types::BatchModifyLegInput],
    ) -> Result<crate::types::BatchModifyAck, GodarkError> {
        if legs.is_empty() || legs.len() > 20 {
            return Err(GodarkError::InvalidInput(
                "batch modify accepts 1..=20 legs".into(),
            ));
        }
        let symbol_id = self.resolve_symbol(symbol)?;
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let plaintext = proto_bridge::build_batch_modify_proto(
            symbol_id,
            uuid.as_bytes(),
            legs,
            &corr_id,
            self.resolve_decimals(symbol_id),
        )?;
        let (sealed, raw) = self
            .send_encrypted(EncryptedCall::new(
                "batch_modify",
                symbol_id,
                &plaintext,
                &corr_id,
            ))
            .await?;
        match self.decrypt_rest_node_response(&sealed, &raw)? {
            proto_bridge::NodeResponseKind::BatchModifyAck(ack) => Ok(ack),
            other => Err(snapshot_rpc_error(other, "batch_modify_ack")),
        }
    }

    /// Public funding-rate snapshot (`GET /api/v1/market-data/funding-rates`).
    pub async fn get_funding_rates(&self) -> Result<Value, GodarkError> {
        self.http.get_funding_rates().await
    }

    /// Public open-interest snapshot (`GET /api/v1/market-data/open-interest`).
    pub async fn get_open_interest(&self) -> Result<Value, GodarkError> {
        self.http.get_open_interest().await
    }

    /// Public 24h volume snapshot (`GET /api/v1/market-data/volume`).
    pub async fn get_volume(&self) -> Result<Value, GodarkError> {
        self.http.get_volume().await
    }

    async fn snapshot_rpc(
        &mut self,
        request_type: &str,
        build: fn(&[u8], &[u8]) -> Vec<u8>,
        path: &'static str,
    ) -> Result<proto_bridge::NodeResponseKind, GodarkError> {
        let uuid = self.current_account()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let plaintext = build(uuid.as_bytes(), &corr_id);
        // Sequencer ingress admission keys off header `symbol_id` gates. Symbol 0
        // has no gate and is shed as SEQUENCER_BUSY. Match the web client: pin BTC.
        let header_symbol_id = self.admission_symbol_id();
        let (sealed, raw) = self
            .send_encrypted(
                EncryptedCall::new(request_type, header_symbol_id, &plaintext, &corr_id)
                    .route(EncryptedRoute::PostPath(path)),
            )
            .await?;
        self.decrypt_rest_node_response(&sealed, &raw)
    }

    /// Browser-session profile (`GET /api/v1/auth/me`).
    ///
    /// That route accepts only a browser session cookie. This client signs
    /// API-key requests and does not send cookies, so the call is not available.
    /// Use [`Self::account()`] for the account supplied at connect.
    pub async fn get_me(&mut self) -> Result<MeProfile, GodarkError> {
        let _ = self;
        Err(GodarkError::Authentication(
            "/api/v1/auth/me requires a browser session cookie; this SDK does not send one".into(),
        ))
    }

    /// Poll [`Self::get_order`] until status is filled, cancelled, rejected, or triggered.
    pub async fn await_terminal_status(
        &mut self,
        order_id: &str,
        timeout: Duration,
    ) -> Result<OrderRow, GodarkError> {
        let deadline = Instant::now() + timeout;
        loop {
            let row = self.get_order(order_id).await?;
            if is_terminal_status(row.order_status) {
                return Ok(row);
            }
            if Instant::now() >= deadline {
                return Err(GodarkError::Timeout(format!(
                    "order {order_id} did not reach terminal status within {timeout:?}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    async fn send_encrypted_order(
        &mut self,
        call: EncryptedCall<'_>,
    ) -> Result<OrderAck, GodarkError> {
        let (sealed, raw) = self.send_encrypted(call).await?;
        if raw
            .get("encrypted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || raw.get("encrypted_body").is_some()
        {
            return self.decrypt_rest_ack(&sealed, &raw);
        }
        parse_order_ack(&raw)
    }

    async fn send_encrypted(
        &mut self,
        call: EncryptedCall<'_>,
    ) -> Result<(hpke::SealedSession, Value), GodarkError> {
        let EncryptedCall {
            request_type,
            symbol_id,
            plaintext,
            correlation_id,
            route,
            header_leverage,
        } = call;
        let signer = self.current_signer()?.clone();
        let uuid = self.current_account()?;
        let pin_hex = self.hpke_static_public_key_hex.as_deref().ok_or_else(|| {
            GodarkError::Config(
                "HPKE static public key unset; pass .hpke_static_public_key_hex() or set GDX_HPKE_STATIC_PUBLIC_KEY".into(),
            )
        })?;
        let recipient = parse_pinned_static_public_key(pin_hex)?;
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let (encapped, sealed) = CryptoSession::setup_rest(&recipient, uuid, request_id)?;
        let nonce = 0u64;
        let body_length = CryptoSession::body_length_for_plaintext(plaintext.len())?;

        let aad = proto_bridge::build_order_header_aad(
            uuid.as_bytes(),
            symbol_id,
            request_type,
            nonce,
            body_length,
            correlation_id,
            0,
        );

        let ciphertext = sealed
            .seal_c2s(&hpke::nonce_from_u64(nonce), &aad, plaintext)
            .map_err(|e| GodarkError::Encryption(format!("encrypt: {e}")))?;
        let mut header = json!({
            "symbol_id": symbol_id,
            "request_type": request_type,
            "nonce": nonce,
            "body_length": body_length,
        });
        if correlation_id.len() == 16 {
            let mut arr = [0u8; 16];
            arr.copy_from_slice(correlation_id);
            let value = u128::from_be_bytes(arr);
            if value != 0 {
                header["correlation_id"] = Value::String(format!("{value:032x}"));
            }
        }
        if let Some(lev) = header_leverage {
            header["leverage"] = json!(lev);
        }
        let body = json!({
            "header": header,
            "encrypted_body": BASE64.encode(&ciphertext),
            "encapped_key": BASE64.encode(&encapped),
            "request_id": request_id,
        });

        let raw = match route {
            EncryptedRoute::PostOrders => self.http.post_orders_encrypted(&signer, body).await?,
            EncryptedRoute::PostPath(path) => self.http.post_encrypted(path, &signer, body).await?,
            EncryptedRoute::DeletePathId(id) => {
                self.http
                    .delete_orders_encrypted(&signer, &id, body)
                    .await?
            }
            EncryptedRoute::PatchPathId(id) => {
                self.http.patch_orders_encrypted(&signer, &id, body).await?
            }
        };
        Ok((sealed, raw))
    }

    /// Decrypt the encrypted ACK returned by REST encrypted-order endpoints
    /// (Mradul's Zone A: edge never decrypts; SDK decrypts with session key).
    fn decrypt_rest_ack(
        &self,
        sealed: &hpke::SealedSession,
        raw: &Value,
    ) -> Result<OrderAck, GodarkError> {
        match self.decrypt_rest_node_response(sealed, raw)? {
            proto_bridge::NodeResponseKind::Ack {
                order_id,
                success,
                sequence,
                error_code,
                reject_text,
                ..
            } => {
                if !success {
                    return Err(make_order_error_from_code(
                        error_code,
                        reject_text.as_deref(),
                    ));
                }
                Ok(OrderAck {
                    order_id: order_id.to_string(),
                    success: true,
                    sequence: sequence.to_string(),
                    error_code: None,
                    error: None,
                })
            }
            _ => Err(GodarkError::Order {
                message: "Expected ack response".to_string(),
                error_code: None,
                user_message: None,
            }),
        }
    }

    fn decrypt_rest_node_response(
        &self,
        sealed: &hpke::SealedSession,
        raw: &Value,
    ) -> Result<proto_bridge::NodeResponseKind, GodarkError> {
        let ct_b64 = raw
            .get("encrypted_body")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ct = BASE64
            .decode(ct_b64)
            .map_err(|e| GodarkError::Encryption(format!("invalid encrypted_body b64: {e}")))?;
        let nonce = raw.get("nonce").and_then(|v| v.as_u64()).unwrap_or(0);
        let message_type = raw
            .get("message_type")
            .and_then(|v| v.as_str())
            .unwrap_or("ack");
        let fencing_epoch = raw
            .get("fencing_epoch")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let uuid = self.current_account()?;
        let aad = proto_bridge::build_response_header_aad(
            uuid.as_bytes(),
            message_type,
            ct.len() as u32,
            nonce,
            fencing_epoch,
            &json_u128(raw, "correlation_id")
                .filter(|value| *value != 0)
                .map(|value| value.to_be_bytes().to_vec())
                .unwrap_or_default(),
            json_u64(raw, "session_seq").unwrap_or_default(),
            0,
        );
        let plaintext = sealed
            .open_s2c(&hpke::nonce_from_u64(nonce), &aad, &ct)
            .map_err(|e| GodarkError::Encryption(format!("Failed to decrypt REST reply: {e}")))?;
        proto_bridge::parse_node_response_with_expected(&plaintext, Some(message_type))
    }
}

enum EncryptedRoute {
    PostOrders,
    PostPath(&'static str),
    DeletePathId(String),
    PatchPathId(String),
}

struct EncryptedCall<'a> {
    request_type: &'a str,
    symbol_id: u64,
    plaintext: &'a [u8],
    correlation_id: &'a [u8],
    route: EncryptedRoute,
    header_leverage: Option<u32>,
}

impl<'a> EncryptedCall<'a> {
    fn new(
        request_type: &'a str,
        symbol_id: u64,
        plaintext: &'a [u8],
        correlation_id: &'a [u8],
    ) -> Self {
        Self {
            request_type,
            symbol_id,
            plaintext,
            correlation_id,
            route: EncryptedRoute::PostOrders,
            header_leverage: None,
        }
    }

    fn route(mut self, route: EncryptedRoute) -> Self {
        self.route = route;
        self
    }

    fn leverage(mut self, leverage: u32) -> Self {
        self.header_leverage = Some(leverage);
        self
    }
}

fn snapshot_rpc_error(kind: proto_bridge::NodeResponseKind, expected: &str) -> GodarkError {
    match kind {
        proto_bridge::NodeResponseKind::Ack {
            success: false,
            error_code,
            reject_text,
            ..
        } => make_order_error_from_code(error_code, reject_text.as_deref()),
        other => GodarkError::Order {
            message: format!("expected {expected}, got {other:?}"),
            error_code: None,
            user_message: None,
        },
    }
}

pub(crate) fn parse_order_ack(v: &Value) -> Result<OrderAck, GodarkError> {
    if let Some(code) = crate::order_error_code::rejecting_json_error_code(v.get("error_code")) {
        let reason = v.get("error").and_then(|x| x.as_str()).map(String::from);
        return Err(make_order_error_from_json(reason, Some(code)));
    }
    let success = v.get("success").and_then(|x| x.as_bool()).unwrap_or(false);
    if !success {
        let reason = v.get("error").and_then(|x| x.as_str()).map(String::from);
        let code = v
            .get("error_code")
            .and_then(|x| x.as_str())
            .map(String::from);
        return Err(make_order_error_from_json(reason, code));
    }
    let order_id = v
        .get("order_id")
        .and_then(|x| {
            x.as_str()
                .map(String::from)
                .or_else(|| x.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    let sequence = v
        .get("sequence")
        .and_then(|x| {
            x.as_str()
                .map(String::from)
                .or_else(|| x.as_u64().map(|n| n.to_string()))
        })
        .unwrap_or_default();
    Ok(OrderAck {
        order_id,
        success: true,
        sequence,
        error_code: None,
        error: None,
    })
}

fn is_terminal_status(status: OrderStatus) -> bool {
    matches!(
        status,
        OrderStatus::Filled
            | OrderStatus::Cancelled
            | OrderStatus::Rejected
            | OrderStatus::Triggered
    )
}

fn timestamp_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn clear_env(keys: &[&str]) -> Vec<(String, Option<String>)> {
        keys.iter()
            .map(|k| {
                let prev = std::env::var(k).ok();
                std::env::remove_var(k);
                (k.to_string(), prev)
            })
            .collect()
    }

    fn restore_env(saved: Vec<(String, Option<String>)>) {
        for (k, v) in saved {
            if let Some(val) = v {
                std::env::set_var(&k, val);
            } else {
                std::env::remove_var(&k);
            }
        }
    }

    #[test]
    fn resolve_rest_base_url_rewrites_wss_explicit() {
        assert_eq!(
            resolve_rest_base_url(Some("wss://api.devnet.godark-dex.com".into())),
            "https://api.devnet.godark-dex.com"
        );
        assert_eq!(
            resolve_rest_base_url(Some("ws://127.0.0.1:13300".into())),
            "http://127.0.0.1:13300"
        );
        assert_eq!(
            resolve_rest_base_url(Some("wss://api.devnet.godark-dex.com/ws/v1".into())),
            "https://api.devnet.godark-dex.com"
        );
        assert_eq!(
            resolve_rest_base_url(Some("ws://127.0.0.1:13300/ws".into())),
            "http://127.0.0.1:13300"
        );
    }

    #[test]
    fn builder_rejects_no_credentials() {
        let res = GodarkRestClient::builder().build();
        assert!(matches!(res, Err(GodarkError::Config(_))));
    }

    #[test]
    fn builder_accepts_legacy_api_key() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GODARK_API_KEY",
            "GDX_API_KEY",
            "GODARK_ACCOUNT",
            "GDX_ACCOUNT",
        ]);
        let c = GodarkRestClient::builder()
            .api_key("k")
            .rest_base_url("http://localhost:4000")
            .build()
            .unwrap();
        assert_eq!(c.account(), None);
        restore_env(saved);
    }

    #[test]
    fn builder_devnet_environment_sets_rest_base_url() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GODARK_REST_URL",
            "GDX_REST_URL",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
            "GODARK_BASE_URL",
        ]);
        let c = GodarkRestClient::builder()
            .environment(Environment::Devnet)
            .api_key("k")
            .build()
            .unwrap();
        assert_eq!(c.rest_base_url, "https://api.devnet.godark-dex.com");
        restore_env(saved);
    }

    const TEST_PEM: &str = "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
";

    #[test]
    fn builder_accepts_key_id_with_pem() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&["GODARK_ACCOUNT", "GDX_ACCOUNT"]);
        let c = GodarkRestClient::builder()
            .api_key_id("id")
            .private_key(TEST_PEM)
            .build()
            .unwrap();
        assert!(c.account().is_none());
        restore_env(saved);
    }

    #[test]
    fn builder_reads_pem_from_path() {
        let path = std::env::temp_dir().join(format!("godark-test-{}.pem", std::process::id()));
        std::fs::write(&path, TEST_PEM).unwrap();
        let built = GodarkRestClient::builder()
            .api_key_id("id")
            .private_key(path.to_string_lossy())
            .build();
        std::fs::remove_file(&path).ok();
        assert!(built.is_ok(), "{:?}", built.err());

        let missing = GodarkRestClient::builder()
            .api_key_id("id")
            .private_key("/nonexistent/godark.pem")
            .build();
        assert!(matches!(missing, Err(GodarkError::Config(_))));
    }

    #[test]
    fn builder_key_id_requires_private_key() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GODARK_PRIVATE_KEY",
            "GDX_PRIVATE_KEY",
            "GODARK_PRIVATE_KEY_PATH",
            "GDX_PRIVATE_KEY_PATH",
        ]);
        let res = GodarkRestClient::builder().api_key_id("id").build();
        assert!(matches!(
            res,
            Err(GodarkError::Config(ref msg)) if msg.contains("private_key")
        ));
        restore_env(saved);
    }

    #[test]
    fn builder_legacy_rejects_private_key() {
        let res = GodarkRestClient::builder()
            .api_key("k")
            .private_key("pem")
            .build();
        assert!(matches!(
            res,
            Err(GodarkError::Config(ref msg)) if msg.contains("not both")
        ));
    }

    #[test]
    fn builder_resolves_account_explicit() {
        let id = "11111111111111111111111111111111";
        let c = GodarkRestClient::builder()
            .api_key("k")
            .account(id)
            .build()
            .unwrap();
        assert_eq!(c.account().unwrap().to_string(), id);
    }

    #[test]
    fn parse_ack_failure_surfaces_error_code() {
        let v = json!({
            "success": false,
            "error": "rate limit",
            "error_code": "RL"
        });
        let err = parse_order_ack(&v).unwrap_err();
        match err {
            GodarkError::Order {
                message,
                error_code,
                ..
            } => {
                assert_eq!(message, "rate limit");
                assert_eq!(error_code.as_deref(), Some("RL"));
            }
            other => panic!("expected Order error: {other:?}"),
        }
    }

    #[test]
    fn parse_ack_success_returns_ids_as_strings() {
        let v = json!({
            "success": true,
            "order_id": "9999",
            "sequence": "7"
        });
        let ack = parse_order_ack(&v).unwrap();
        assert_eq!(ack.order_id, "9999");
        assert_eq!(ack.sequence, "7");
    }

    #[test]
    fn get_leverage_requires_connect() {
        let client = GodarkRestClient::builder()
            .api_key("k")
            .rest_base_url("http://localhost:4000")
            .build()
            .unwrap();
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(client.get_leverage())
            .unwrap_err();
        assert!(matches!(err, GodarkError::Session(_)));
    }

    #[test]
    fn update_leverage_requires_connect() {
        let mut client = GodarkRestClient::builder()
            .api_key("k")
            .rest_base_url("http://localhost:4000")
            .build()
            .unwrap();
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(client.update_leverage("BTC-USDC-PERP", 5))
            .unwrap_err();
        assert!(matches!(err, GodarkError::Session(_)));
    }

    #[test]
    fn update_leverage_rejects_unknown_symbol() {
        let mut client = GodarkRestClient::builder()
            .api_key("k")
            .account("11111111111111111111111111111111")
            .rest_base_url("http://localhost:4000")
            .build()
            .unwrap();
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(client.update_leverage("NO-SUCH-SYMBOL", 5))
            .unwrap_err();
        assert!(matches!(err, GodarkError::Config(_)));
    }

    #[test]
    fn infer_environment_from_rest_url_rules() {
        assert_eq!(
            infer_environment_from_rest_url("https://api.devnet.godark-dex.com"),
            Environment::Devnet
        );
        assert_eq!(
            infer_environment_from_rest_url("https://api.devnet.godark-dex.com"),
            Environment::Devnet
        );
        assert_eq!(
            infer_environment_from_rest_url("https://api.godark-dex.com"),
            Environment::Testnet
        );
        assert_eq!(
            infer_environment_from_rest_url("http://127.0.0.1:4000"),
            Environment::Localnet
        );
        assert_eq!(
            infer_environment_from_rest_url("http://localhost:13300"),
            Environment::Localnet
        );
        assert_eq!(
            infer_environment_from_rest_url("http://unknown.example:9000"),
            Environment::Testnet
        );
    }

    #[test]
    fn resolve_rest_hpke_pin_bakes_testnet_and_devnet() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
        ]);
        assert_eq!(
            resolve_rest_hpke_pin(None, Environment::Testnet).as_deref(),
            Some(REST_TESTNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
        assert_eq!(
            resolve_rest_hpke_pin(None, Environment::Devnet).as_deref(),
            Some(REST_DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
        assert_eq!(resolve_rest_hpke_pin(None, Environment::Localnet), None);
        restore_env(saved);
    }

    #[test]
    fn resolve_rest_hpke_pin_env_overrides_baked() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
        ]);
        std::env::set_var("GDX_HPKE_STATIC_PUBLIC_KEY", "aa".repeat(32));
        assert_eq!(
            resolve_rest_hpke_pin(None, Environment::Testnet).as_deref(),
            Some(&*"aa".repeat(32))
        );
        assert_eq!(
            resolve_rest_hpke_pin(Some("bb".repeat(32)), Environment::Testnet).as_deref(),
            Some(&*"bb".repeat(32))
        );
        restore_env(saved);
    }

    #[test]
    fn builder_infers_devnet_pin_from_rest_url() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GODARK_REST_URL",
            "GDX_REST_URL",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
            "GODARK_BASE_URL",
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
        ]);
        let c = GodarkRestClient::builder()
            .api_key("k")
            .rest_base_url("https://api.devnet.godark-dex.com")
            .build()
            .unwrap();
        assert_eq!(
            c.hpke_static_public_key_hex.as_deref(),
            Some(REST_DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
        restore_env(saved);
    }

    #[test]
    fn builder_localnet_url_has_no_baked_pin() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
        ]);
        let c = GodarkRestClient::builder()
            .api_key("k")
            .rest_base_url("http://127.0.0.1:4000")
            .build()
            .unwrap();
        assert_eq!(c.hpke_static_public_key_hex, None);
        restore_env(saved);
    }

    #[test]
    fn builder_environment_devnet_bakes_pin() {
        let _guard = ENV_LOCK.lock().unwrap();
        let saved = clear_env(&[
            "GODARK_REST_URL",
            "GDX_REST_URL",
            "GODARK_EDGE_URL",
            "GDX_EDGE_URL",
            "GODARK_BASE_URL",
            "GDX_HPKE_STATIC_PUBLIC_KEY",
            "GDX_HPKE_STATIC_PUBKEY",
            "GODARK_HPKE_STATIC_PUBLIC_KEY",
            "VITE_GDX_HPKE_STATIC_PUBKEY",
        ]);
        let c = GodarkRestClient::builder()
            .environment(Environment::Devnet)
            .api_key("k")
            .build()
            .unwrap();
        assert_eq!(c.rest_base_url, "https://api.devnet.godark-dex.com");
        assert_eq!(
            c.hpke_static_public_key_hex.as_deref(),
            Some(REST_DEVNET_HPKE_STATIC_PUBLIC_KEY_HEX)
        );
        restore_env(saved);
    }
}
