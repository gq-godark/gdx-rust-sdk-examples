//! HTTP transport for docs-shaped REST (`/api/v1/*`).
//!
//! Public GETs (`/time`, `/instruments`, `/rate-limits`, and the public market
//! snapshots) are unsigned. Every other request is Ed25519-signed with the
//! API key. The edge stores only the public key.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use serde_json::Value;

use crate::error::{GodarkError, Result};

/// Non-zero `code` in a docs REST envelope.
#[derive(Debug)]
struct RestEnvelopeError {
    pub code: u16,
    pub message: Option<String>,
}

fn unwrap_envelope(val: &Value) -> std::result::Result<&Value, RestEnvelopeError> {
    let code = val.get("code").and_then(|c| c.as_u64()).unwrap_or(1) as u16;

    if code != 0 {
        return Err(RestEnvelopeError {
            code,
            message: val
                .get("message")
                .and_then(|m| m.as_str())
                .map(String::from),
        });
    }
    val.get("data").ok_or(RestEnvelopeError {
        code: 1500,
        message: Some("missing data".into()),
    })
}

/// API-key material used to Ed25519-sign a protected REST request.
#[derive(Clone)]
pub struct RestSigner {
    key_id: String,
    signing_key: SigningKey,
}

impl RestSigner {
    /// `key_id` is `gdk_` plus 32 hex digits. `private_key_pem` is PKCS#8 PEM.
    pub fn from_pem(key_id: impl Into<String>, private_key_pem: &str) -> Result<Self> {
        let signing_key =
            <SigningKey as ed25519_dalek::pkcs8::DecodePrivateKey>::from_pkcs8_pem(private_key_pem)
                .map_err(|e| {
                    GodarkError::Config(format!("invalid Ed25519 PKCS#8 private key: {e}"))
                })?;
        Ok(Self {
            key_id: key_id.into(),
            signing_key,
        })
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }
}

impl std::fmt::Debug for RestSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestSigner")
            .field("key_id", &self.key_id)
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

/// Base64 Ed25519 over `{timestamp_ms}{METHOD}{path}{body}`.
///
/// `path` includes the query string. `body` is the raw body. The edge accepts
/// timestamps within 5 seconds of its clock.
pub fn sign_request(
    key: &SigningKey,
    timestamp_ms: i64,
    method: &str,
    path: &str,
    body: &[u8],
) -> String {
    let mut msg = format!("{timestamp_ms}{method}{path}").into_bytes();
    msg.extend_from_slice(body);
    BASE64.encode(key.sign(&msg).to_bytes())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn header_str(name: &'static str, value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value)
        .map_err(|e| GodarkError::Authentication(format!("invalid {name} header value: {e}")))
}

fn signed_headers(signer: &RestSigner, method: &str, path: &str, body: &[u8]) -> Result<HeaderMap> {
    let timestamp_ms = now_ms();
    let signature = sign_request(&signer.signing_key, timestamp_ms, method, path, body);

    let mut headers = HeaderMap::new();
    headers.insert("API-Key", header_str("API-Key", &signer.key_id)?);
    headers.insert(
        "API-Timestamp",
        header_str("API-Timestamp", &timestamp_ms.to_string())?,
    );
    headers.insert("API-Signature", header_str("API-Signature", &signature)?);
    Ok(headers)
}

/// Thin [`reqwest::Client`] wrapper.
pub struct RestTransport {
    client: reqwest::Client,
    base: String,
}

impl RestTransport {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(45))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            base: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub async fn time_public(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/time"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET /time: {e}")))?;
        let v = parse_ok_json(r).await?;
        data_clone_from_env(&v)
    }

    pub async fn instruments_public(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/instruments"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET /api/v1/instruments: {e}")))?;
        let v = parse_ok_json(r).await?;
        data_clone_from_env(&v)
    }

    /// Unsigned `GET /api/v1/rate-limits`.
    pub async fn rate_limits_public(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/rate-limits"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET /api/v1/rate-limits: {e}")))?;
        let v = parse_ok_json(r).await?;
        data_clone_from_env(&v)
    }

    pub async fn post_orders_encrypted(&self, signer: &RestSigner, body: Value) -> Result<Value> {
        self.post_encrypted("/api/v1/orders", signer, body).await
    }

    /// `GET /api/v1/leverage` — returns cached per-symbol leverage settings.
    pub async fn get_leverage(&self, signer: &RestSigner) -> Result<Value> {
        let v = self
            .signed_empty(reqwest::Method::GET, "/api/v1/leverage", signer)
            .await?;
        data_clone_from_env(&v)
    }

    /// Encrypted `POST /api/v1/leverage` — update leverage setting.
    pub async fn post_leverage_encrypted(&self, signer: &RestSigner, body: Value) -> Result<Value> {
        self.post_encrypted("/api/v1/leverage", signer, body).await
    }

    pub async fn post_encrypted(
        &self,
        path: &str,
        signer: &RestSigner,
        body: Value,
    ) -> Result<Value> {
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| GodarkError::Connection(format!("encode json: {e}")))?;
        self.signed_json(reqwest::Method::POST, path, signer, bytes)
            .await
    }

    pub async fn delete_orders_encrypted(
        &self,
        signer: &RestSigner,
        order_id: &str,
        body: Value,
    ) -> Result<Value> {
        let path = format!("/api/v1/orders/{order_id}");
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| GodarkError::Connection(format!("encode json: {e}")))?;
        self.signed_json(reqwest::Method::DELETE, &path, signer, bytes)
            .await
    }

    pub async fn patch_orders_encrypted(
        &self,
        signer: &RestSigner,
        order_id: &str,
        body: Value,
    ) -> Result<Value> {
        let path = format!("/api/v1/orders/{order_id}");
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| GodarkError::Connection(format!("encode json: {e}")))?;
        self.signed_json(reqwest::Method::PATCH, &path, signer, bytes)
            .await
    }

    /// `GET /api/v1/orders/history` — terminal rows (plaintext after edge decrypt).
    ///
    /// The route returns either a raw `{rows, next_cursor}` object or a docs envelope.
    /// The signed path includes the `limit` query.
    pub async fn get_order_history(&self, signer: &RestSigner, limit: u32) -> Result<Value> {
        let path = format!("/api/v1/orders/history?limit={limit}");
        let v = self
            .signed_empty(reqwest::Method::GET, &path, signer)
            .await?;
        if v.get("rows").is_some() {
            return Ok(v);
        }
        data_clone_from_env(&v)
    }

    /// Public funding rates (`GET /api/v1/market-data/funding-rates`, raw JSON array).
    pub async fn get_funding_rates(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/market-data/funding-rates"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET funding-rates: {e}")))?;
        parse_ok_json(r).await
    }

    /// Public open interest (`GET /api/v1/market-data/open-interest`, raw JSON array).
    pub async fn get_open_interest(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/market-data/open-interest"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET open-interest: {e}")))?;
        parse_ok_json(r).await
    }

    /// Public 24h volume (`GET /api/v1/market-data/volume`, raw JSON object).
    pub async fn get_volume(&self) -> Result<Value> {
        let r = self
            .client
            .get(self.url("/api/v1/market-data/volume"))
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("GET volume: {e}")))?;
        parse_ok_json(r).await
    }

    async fn signed_empty(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        signer: &RestSigner,
    ) -> Result<Value> {
        self.dispatch_signed(method, path_and_query, signer, None)
            .await
    }

    async fn signed_json(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        signer: &RestSigner,
        body: Vec<u8>,
    ) -> Result<Value> {
        let v = self
            .dispatch_signed(method, path_and_query, signer, Some(body))
            .await?;
        data_clone_from_env(&v)
    }

    async fn dispatch_signed(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        signer: &RestSigner,
        body: Option<Vec<u8>>,
    ) -> Result<Value> {
        let raw = body.as_deref().unwrap_or(b"");
        let headers = signed_headers(signer, method.as_str(), path_and_query, raw)?;
        let mut req = self
            .client
            .request(method.clone(), self.url(path_and_query))
            .headers(headers);
        if let Some(bytes) = body {
            req = req.header(CONTENT_TYPE, "application/json").body(bytes);
        }
        let r = req
            .send()
            .await
            .map_err(|e| GodarkError::Connection(format!("{method} {path_and_query}: {e}")))?;
        parse_ok_json(r).await
    }
}

/// `Retry-After` delta-seconds, as milliseconds. An HTTP-date is ignored.
pub(crate) fn parse_retry_after_value(raw: &str) -> Option<u64> {
    let secs: u64 = raw.trim().parse().ok()?;
    Some(secs.saturating_mul(1_000))
}

fn data_clone_from_env(v: &Value) -> Result<Value> {
    let data = unwrap_envelope(v).map_err(|e| {
        GodarkError::Authentication(format!(
            "REST code={} {}",
            e.code,
            e.message.unwrap_or_default()
        ))
    })?;
    Ok(data.clone())
}

async fn parse_ok_json(r: reqwest::Response) -> Result<Value> {
    let status = r.status();
    let retry_after = r
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let txt = r
        .text()
        .await
        .map_err(|e| GodarkError::Connection(format!("read body: {e}")))?;
    if !status.is_success() {
        let body = txt.trim();
        return Err(GodarkError::Http {
            status: status.as_u16(),
            body: body.to_string(),
            retry_after_ms: if status.as_u16() == 429 {
                retry_after
                    .as_deref()
                    .and_then(parse_retry_after_value)
            } else {
                None
            },
        });
    }
    if txt.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(&txt).map_err(|e| GodarkError::Connection(format!("json: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEM: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f\n-----END PRIVATE KEY-----\n";

    #[test]
    fn signature_matches_edge_preimage() {
        let key =
            <SigningKey as ed25519_dalek::pkcs8::DecodePrivateKey>::from_pkcs8_pem(PEM).unwrap();
        let sig = sign_request(&key, 1_700_000_000_000, "POST", "/api/v1/orders", b"{}");
        assert_eq!(
            sig,
            "vV+MU9NNCP2gTle3kU0v9M20a7yLk5V2nrSsyn1lKWTR8fXS7MYvt440OCB4aqAdZ6HYakmUNBWqx0g4Ud7UDQ=="
        );
        let login = sign_request(&key, 1_700_000_000_000, "GET", "/ws/v1", b"");
        assert_eq!(
            login,
            "fHeuLmj1BHbvEfufcQARIxgLFNjYApm0BUjnRu6eZmG6dXlaxaNfpqUkua8Tdk5SaQR9lhNJsI0+imIZe4YBCQ=="
        );
        assert_ne!(
            sign_request(&key, 1_700_000_000_000, "POST", "/api/v1/orders?x=1", b"{}"),
            sig
        );
    }
}
