//! Minimal GodarkRestClient demo — auth + account reads.
//!
//! For encrypted place/modify/cancel over REST (one-shot HPKE), see `full_trader_rest`.
//!
//! ```text
//! cargo run --release --example rest_client_example
//! ```
//!
//! Environment:
//!   GODARK_API_KEY_ID, GODARK_PRIVATE_KEY_PATH (or GODARK_PRIVATE_KEY), GODARK_ACCOUNT
//!   GODARK_REST_URL (optional; default https://api.godark-dex.com)
//!   Local stack account: 4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM

use godark::{Environment, GodarkClient, GodarkError, GodarkRestClient};

#[path = "dotenv.rs"]
mod dotenv;

#[tokio::main]
async fn main() -> Result<(), GodarkError> {
    dotenv::load_dotenv();

    let (api_key_id, private_key) = dotenv::api_key_credentials()?;
    let rest_url = dotenv::env_first(&[
        "GODARK_REST_URL",
        "GDX_REST_URL",
        "GODARK_EDGE_URL",
        "GDX_EDGE_URL",
    ])
    .unwrap_or_else(|| "https://api.devnet.godark-dex.com".to_string());

    let account = match dotenv::env_first(&["GODARK_ACCOUNT", "GDX_ACCOUNT"]) {
        Some(a) => a,
        None => {
            let mut ws_builder = GodarkClient::builder()
                .environment(Environment::Devnet)
                .base_url(dotenv::edge_ws_url(&rest_url))
                .api_key_id(&api_key_id)
                .private_key(&private_key);
            if let Some(pin) = dotenv::env_first(&[
                "GODARK_HPKE_STATIC_PUBLIC_KEY",
                "GDX_HPKE_STATIC_PUBLIC_KEY",
                "GDX_HPKE_STATIC_PUBKEY",
            ]) {
                ws_builder = ws_builder.hpke_static_public_key_hex(pin);
            }
            let mut ws = GodarkClient::new(ws_builder.build()?);
            ws.connect().await?;
            let acct = ws.account().map(|id| id.to_string()).unwrap_or_default();
            let _ = ws.disconnect().await;
            acct
        }
    };
    let builder = GodarkRestClient::builder()
        .api_key_id(api_key_id)
        .private_key(private_key)
        .account(account)
        .rest_base_url(rest_url);
    let mut client = builder.build()?;

    println!("connecting (Ed25519-signed REST)...");
    client.connect().await?;

    let positions = client.get_positions().await?;
    let orders = client.get_open_orders().await?;
    let account = client.get_account().await?;
    let funding = client.get_funding_rates().await?;
    let interest = client.get_open_interest().await?;
    let volume = client.get_volume().await?;
    println!("positions: {} rows", positions.rows.len());
    println!("open_orders: {} rows", orders.rows.len());
    match account.summary.as_ref() {
        Some(s) => println!(
            "account equity={} available={} withdrawable={} as_of_tx={}",
            s.equity, s.available, s.withdrawable, account.as_of_tx
        ),
        None => println!("account summary unknown"),
    }
    println!("funding_rates: {funding}");
    println!("open_interest: {interest}");
    println!("volume: {volume}");

    println!("REST reads succeeded.");
    println!("For REST trading (place/modify/cancel), see full_trader_rest.");
    client.disconnect().await?;
    Ok(())
}
