//! Shared env helpers for in-repo examples (edge URL, HPKE pin, API key).

use std::env;
use std::time::Duration;

use godark::{GodarkConfig, GodarkConfigBuilder, GodarkError, TransportConfig};

/// Load `gdx-sdk/gdx-rust-sdk/.env` into the process env (does not override
/// variables already set). No-op if the file is missing.
pub fn load_dotenv() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env");
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        if key.is_empty() {
            continue;
        }
        env::set_var(key, value);
    }
}

pub fn env_first(primary: &str, fallback: &str) -> Option<String> {
    env::var(primary)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env::var(fallback).ok().filter(|s| !s.trim().is_empty()))
}

pub fn env_first_many(names: &[&str]) -> Option<String> {
    names
        .iter()
        .filter_map(|n| env::var(n).ok())
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty())
}

pub fn default_edge_url() -> String {
    env_first("GODARK_EDGE_URL", "GDX_EDGE_URL").unwrap_or_else(|| "ws://127.0.0.1:13300".into())
}

pub fn hpke_pin() -> Option<String> {
    env_first_many(&[
        "GDX_HPKE_STATIC_PUBLIC_KEY",
        "GODARK_HPKE_STATIC_PUBLIC_KEY",
        "GDX_HPKE_STATIC_PUBKEY",
        "VITE_GDX_HPKE_STATIC_PUBKEY",
    ])
}

fn is_local_edge(edge: &str) -> bool {
    let host = edge.to_ascii_lowercase();
    host.contains("127.0.0.1") || host.contains("localhost")
}

#[allow(dead_code)]
pub fn rest_base_from_edge(edge_ws: &str) -> String {
    let u = edge_ws.trim_end_matches('/');
    if let Some(rest) = u.strip_prefix("wss://") {
        format!("https://{}", rest.split('/').next().unwrap_or(rest))
    } else if let Some(rest) = u.strip_prefix("ws://") {
        format!("http://{}", rest.split('/').next().unwrap_or(rest))
    } else {
        u.to_string()
    }
}

/// Local-stack account. The edge binds it to the API key and does not return it.
pub const LOCAL_STACK_ACCOUNT: &str = "4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM";

/// Human decimal price string for examples (override with `GODARK_E2E_PRICE`).
#[allow(dead_code)]
pub fn sample_mark_price() -> String {
    if let Some(raw) = env_first_many(&["GODARK_E2E_PRICE", "GDX_E2E_PRICE", "GDX_LIVE_PRICE"]) {
        return raw;
    }
    match env_first("GODARK_SYMBOL", "GDX_SYMBOL")
        .unwrap_or_else(|| "BTC-USDC-PERP".into())
        .to_uppercase()
        .as_str()
    {
        s if s.starts_with("ETH") => "1930".into(),
        s if s.starts_with("SOL") => "180".into(),
        _ => "68000".into(),
    }
}

/// Human decimal quantity string for examples (override with `GODARK_E2E_QTY`).
#[allow(dead_code)]
pub fn sample_qty() -> String {
    env_first_many(&["GODARK_E2E_QTY", "GDX_E2E_QTY"]).unwrap_or_else(|| "0.01".into())
}

pub fn apply_hpke_pin(mut builder: GodarkConfigBuilder) -> GodarkConfigBuilder {
    if let Some(pin) = hpke_pin() {
        builder = builder.hpke_static_public_key_hex(pin);
    }
    builder
}

pub async fn local_trading_config(transport: TransportConfig) -> Result<GodarkConfig, GodarkError> {
    load_dotenv();
    let edge = default_edge_url();
    let mut builder = GodarkConfigBuilder::new()
        .base_url(&edge)
        .auto_reconnect(false)
        .transport(transport);
    builder = apply_hpke_pin(builder);

    // Legacy static key (localnet test-key-1) wins when set — matches examples repos
    // and avoids devnet id+secret in the shell overriding a local .env api_key.
    if let Some(legacy) = env_first_many(&["GODARK_API_KEY", "GDX_API_KEY"]) {
        if let Some(account) = env_first_many(&["GODARK_ACCOUNT", "GDX_ACCOUNT"]) {
            builder = builder.account(account);
        }
        return builder.api_key(legacy).build();
    }

    let api_key_id = env_first("GODARK_API_KEY_ID", "GDX_API_KEY_ID");
    let api_secret = env_first("GODARK_API_SECRET", "GDX_API_SECRET");
    let passphrase = env_first("GODARK_PASSPHRASE", "GDX_PASSPHRASE");
    if let (Some(id), Some(sec), Some(pass)) = (api_key_id, api_secret, passphrase) {
        // WebSocket login signs GET /ws/v1. The secret is not placed on the socket.
        if env_first_many(&["GODARK_ACCOUNT", "GDX_ACCOUNT"]).is_none() && is_local_edge(&edge) {
            builder = builder.account(LOCAL_STACK_ACCOUNT);
        }
        return builder
            .api_key_id(id)
            .api_secret(sec)
            .passphrase(pass)
            .build();
    }

    Err(GodarkError::Config(
        "set GODARK_API_KEY_ID, GODARK_API_SECRET, GODARK_PASSPHRASE (or GODARK_API_KEY)".into(),
    ))
}

#[allow(dead_code)]
pub fn is_transient_order_err(e: &GodarkError) -> bool {
    match e {
        GodarkError::Order { message, .. } => {
            let m = message.to_lowercase();
            m.contains("busy")
                || m.contains("unavailable")
                || m.contains("out of sync")
                || m.contains("refresh")
        }
        _ => false,
    }
}

#[allow(dead_code)]
pub async fn cancel_with_retry(
    client: &mut godark::GodarkClient,
    order_id: &str,
    symbol: &str,
) -> Result<godark::OrderAck, GodarkError> {
    for attempt in 0..8 {
        match client.cancel_order(order_id, symbol).await {
            Ok(ack) => return Ok(ack),
            Err(e) => {
                if !is_transient_order_err(&e) || attempt == 7 {
                    return Err(e);
                }
                tokio::time::sleep(Duration::from_millis(750 * (attempt as u64 + 1))).await;
            }
        }
    }
    unreachable!()
}
