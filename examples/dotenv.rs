//! Tiny `.env` helper shared by the example binaries.
//!
//! Each binary in `examples/*.rs` includes this module via
//!
//! ```text
//! #[path = "dotenv.rs"]
//! mod dotenv;
//! ```
//!
//! Cargo treats every `[[example]]` as its own crate, so this is the standard
//! pattern for sharing tiny utilities across sample programs without making a
//! workspace.
//!
//! `load_dotenv()` snapshots the real process environment, then parses `.env`
//! itself so OS values are not overwritten. `env_first` then prefers OS
//! `GODARK_*` / `GDX_*` before the same names from `.env`.
//!
//! `print_order_error()` formats `godark::GodarkError::Order` so the symbolic
//! reject reason (e.g. `PRICE_DEVIATION_TOO_LARGE`) is always visible — the
//! SDK folds the canonical reason code into the error so MMs can match on it
//! programmatically.

#![allow(dead_code)]

use std::collections::HashSet;
use std::sync::OnceLock;

use godark::GodarkError;

static OS_KEYS: OnceLock<HashSet<String>> = OnceLock::new();

fn nonempty(key: &str) -> Option<String> {
    std::env::var(key).ok().and_then(|v| {
        let t = v.trim();
        if t.is_empty() {
            None
        } else {
            Some(t.to_string())
        }
    })
}

/// OS `GODARK_*` then OS `GDX_*`, then the same order from `.env`.
pub fn env_first(keys: &[&str]) -> Option<String> {
    if let Some(os_keys) = OS_KEYS.get() {
        for key in keys {
            if os_keys.contains(*key) {
                if let Some(v) = nonempty(key) {
                    return Some(v);
                }
            }
        }
        for key in keys {
            if !os_keys.contains(*key) {
                if let Some(v) = nonempty(key) {
                    return Some(v);
                }
            }
        }
        None
    } else {
        keys.iter().find_map(|k| nonempty(k))
    }
}

/// WebSocket clients need `ws`/`wss`. REST accepts the same host over `http`/`https`.
pub fn edge_ws_url(url: &str) -> String {
    let url = url.trim();
    if let Some(rest) = url.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = url.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        url.to_string()
    }
}

pub fn load_dotenv() {
    let _ = OS_KEYS.get_or_init(|| {
        std::env::vars()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(k, _)| k)
            .collect()
    });
    // Parse `.env` ourselves so `$` in values is not interpolated (dotenvy does).
    let text = std::fs::read_to_string(".env").unwrap_or_default();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || !line.contains('=') {
            continue;
        }
        let (key, val) = line.split_once('=').unwrap();
        let key = key.trim();
        let mut val = val.trim().to_string();
        if val.len() >= 2 {
            let b = val.as_bytes();
            if (b[0] == b'"' && b[val.len() - 1] == b'"')
                || (b[0] == b'\'' && b[val.len() - 1] == b'\'')
            {
                val = val[1..val.len() - 1].to_string();
            }
        }
        if key.is_empty() {
            continue;
        }
        if std::env::var_os(key).is_none() {
            std::env::set_var(key, &val);
        }
    }
}

/// The API key's PKCS#8 PEM: `GODARK_PRIVATE_KEY` (PEM text, or a path), then
/// `GODARK_PRIVATE_KEY_PATH`. A `.env` line cannot hold a multi-line PEM, so
/// `\n` escapes in the PEM text become newlines.
pub fn private_key() -> Option<String> {
    env_first(&["GODARK_PRIVATE_KEY", "GDX_PRIVATE_KEY"])
        .map(|v| v.replace("\\n", "\n"))
        .or_else(|| env_first(&["GODARK_PRIVATE_KEY_PATH", "GDX_PRIVATE_KEY_PATH"]))
}

/// API key id and private key (PEM text or path) from the environment.
pub fn api_key_credentials() -> Result<(String, String), GodarkError> {
    let id = env_first(&["GODARK_API_KEY_ID", "GDX_API_KEY_ID"])
        .ok_or_else(|| GodarkError::Config("Set GODARK_API_KEY_ID".into()))?;
    let key = private_key().ok_or_else(|| {
        GodarkError::Config(
            "Set GODARK_PRIVATE_KEY (PEM) or GODARK_PRIVATE_KEY_PATH (path to the PEM file)".into(),
        )
    })?;
    Ok((id, key))
}

pub fn print_order_error(operation: &str, err: &GodarkError) {
    match err {
        GodarkError::Order {
            message,
            error_code,
            ..
        } => eprintln!(
            "{operation}: OrderError code={} reason={}",
            error_code.as_deref().unwrap_or("<none>"),
            message,
        ),
        other => eprintln!("{operation}: {other}"),
    }
}
