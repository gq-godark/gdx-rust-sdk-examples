//! Shared env helpers for in-repo examples (edge URL, HPKE pin, API key).

#![allow(dead_code)]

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

/// PKCS#8 PEM text or a path to a PEM file, from `*_PRIVATE_KEY` then `*_PRIVATE_KEY_PATH`.
pub fn private_key_env() -> Option<String> {
    env_first("GODARK_PRIVATE_KEY", "GDX_PRIVATE_KEY")
        .or_else(|| env_first("GODARK_PRIVATE_KEY_PATH", "GDX_PRIVATE_KEY_PATH"))
}

/// Localnet tick sizes, used when `/api/v1/instruments` is unreachable.
fn localnet_tick(symbol: &str) -> &'static str {
    match symbol {
        s if s.starts_with("ETH") => "0.05",
        s if s.starts_with("SOL") => "0.01",
        _ => "0.5",
    }
}

/// Price step for `symbol` from `GET /api/v1/instruments`, else the localnet tick.
#[allow(dead_code)]
pub async fn tick_size(symbol: &str) -> String {
    let url = format!(
        "{}/api/v1/instruments",
        rest_base_from_edge(&default_edge_url())
    );
    let fetched = async {
        let body: serde_json::Value = reqwest::get(&url).await.ok()?.json().await.ok()?;
        body["data"]["instruments"]
            .as_array()?
            .iter()
            .find(|row| row["symbol"] == symbol)
            .and_then(|row| row["tick_size"].as_f64())
            .map(|tick| format!("{tick}"))
    }
    .await;
    fetched.unwrap_or_else(|| localnet_tick(symbol).to_string())
}

fn parse_scaled(raw: &str) -> Option<(i128, u32)> {
    let s = raw.trim();
    let (neg, body) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    if (whole.is_empty() && frac.is_empty())
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > 18
    {
        return None;
    }
    let mantissa: i128 = format!("{whole}{frac}").parse().ok()?;
    Some((if neg { -mantissa } else { mantissa }, frac.len() as u32))
}

/// Round a positive decimal `price` to the nearest multiple of `tick` (half up).
/// The result has as many decimals as `tick`.
#[allow(dead_code)]
pub fn round_to_tick(price: &str, tick: &str) -> String {
    let (p, ps) = parse_scaled(price).expect("price decimal");
    let (t, ts) = parse_scaled(tick).expect("tick decimal");
    assert!(t > 0, "tick must be positive");
    let scale = ps.max(ts);
    let p = p * 10_i128.pow(scale - ps);
    let t = t * 10_i128.pow(scale - ts);
    let steps = (p + t / 2) / t;
    let value = steps * t / 10_i128.pow(scale - ts);
    if ts == 0 {
        return value.to_string();
    }
    let unit = 10_i128.pow(ts);
    format!(
        "{}.{:0width$}",
        value / unit,
        value % unit,
        width = ts as usize
    )
}

/// `mark + delta`, rounded to `tick`. For sample prices only.
#[allow(dead_code)]
pub fn price_near(mark: &str, delta: f64, tick: &str) -> String {
    let value = mark.trim().parse::<f64>().expect("mark decimal") + delta;
    round_to_tick(&format!("{value:.8}"), tick)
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
    if let Some(account) = env_first_many(&["GODARK_ACCOUNT", "GDX_ACCOUNT"]) {
        builder = builder.account(account);
    } else if is_local_edge(&edge) {
        builder = builder.account(LOCAL_STACK_ACCOUNT);
    }

    let api_key_id = env_first("GODARK_API_KEY_ID", "GDX_API_KEY_ID");
    if let (Some(id), Some(pem)) = (api_key_id, private_key_env()) {
        // WebSocket login signs GET /ws/v1. The private key never goes on the socket.
        return builder.api_key_id(id).private_key(pem).build();
    }
    if let Some(legacy) = env_first_many(&["GODARK_API_KEY", "GDX_API_KEY"]) {
        return builder.api_key(legacy).build();
    }

    Err(GodarkError::Config(
        "set GODARK_API_KEY_ID and GODARK_PRIVATE_KEY (PEM) or GODARK_PRIVATE_KEY_PATH".into(),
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
