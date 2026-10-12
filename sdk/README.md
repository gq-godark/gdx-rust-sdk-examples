# GoDark Rust SDK

Encrypted Rust client for the GoDark DEX. Protocol matches **gdx-edge** and
**gdx-sequencer**: HPKE Base (RFC 9180) over WebSocket binary frames, and
one-shot HPKE on REST.

## Quickstart

```bash
git clone <repo-url> gdx-rust-sdk
cd gdx-rust-sdk
cargo build --all-targets
cargo test
```

Published crate: `cargo add godark`. `build.rs` uses committed `src/generated`
unless you regenerate (`bash scripts/proto_gen.sh`).

## Layout

```
src/
  lib.rs           public re-exports (`GodarkClient`, `GodarkRestClient`, …)
  client.rs        WebSocket trading client
  rest_client.rs   REST trading client
  config.rs        Environment + builder
  types.rs         domain types
  enums.rs         order/side/status enums
  error.rs
  market_data.rs
  hpke.rs          crate-private crypto
  session.rs       crate-private WS HPKE session
  wire.rs          crate-private TradingWsBinaryFrame
  transport.rs     crate-private WS transport
  generated/       committed prost bindings
tests/             mocks + live `#[ignore]` suites
examples/
```

## WebSocket

JSON text frames are control only: `login`, `subscribe`/`unsubscribe`, `ping`,
`logout`, `get_order_history`. Encrypted orders and HPKE setup are **binary**
`TradingWsBinaryFrame` (`HpkeSetup` → `HpkeSetupReply` → `EncryptedOrder` /
`EncryptedPush`).

Login returns `conn_id`. HPKE info is `gdx-hpke/v1\0 ‖ account ‖ conn_id_be`.
Send nonces start at **0** (sequencer `last_recv_nonce` is unset until the first
request). Wire `version = 2`.

Authenticated identity is a 32-byte [`AccountId`](src/types.rs), encoded as a
Solana-style base58 string in JSON and as raw bytes in protobuf. WebSocket
login returns `account`. REST does not: the edge resolves it from the API key,
so set `.account(...)` or `GODARK_ACCOUNT`. The local-stack account is
`4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.

Key-triple WebSocket login signs `GET /ws/v1` (HMAC-SHA256, empty body) and
sends `api_key`, `passphrase`, `timestamp`, and `signature`. It does not mint
an access token. Legacy `api_key` is still sent as the login token.

Pin the sequencer static public key (64 hex):

```rust
use godark::{Environment, GodarkClient};

let config = GodarkClient::builder()
    .environment(Environment::Localnet)
    .api_key_id("gdk_...")
    .api_secret("...")
    .passphrase("...")
    .hpke_static_public_key_hex(std::env::var("GDX_HPKE_STATIC_PUBLIC_KEY")?)
    .build()?;
```

| Environment | Default URL |
|---|---|
| Testnet | `wss://api.godark-dex.com/ws/v1` |
| Devnet | `wss://api.devnet.godark-dex.com/ws/v1` |
| Localnet | `ws://127.0.0.1:13300/ws/v1` |

HPKE pins are **not** baked into the crate. Set `.hpke_static_public_key_hex(...)`
or `GDX_HPKE_STATIC_PUBLIC_KEY`.

Balances come from sequencer `BalanceUpdateMessage` / encrypted
`balance_and_position` (trading collateral `balance_raw`).

Prices and sizes on place / modify / mass-quote / batch-modify / TP-SL /
`quote_notional` / `min_fill_size` / triggers are **decimal strings only**
(for example `"0.01"`, `Some("67500.5")`). There is no public `f64` / `f32` /
integer price or size input; invalid strings are rejected by
`normalize_decimal`. `place_order_with_options` also accepts
`PlaceOrderOptions::slippage_bps` for market and stop-market orders (max walk
from mark in basis points; `None` → venue limit).

## REST

Protected requests are HMAC-SHA256 signed. There is no `POST /api/v1/auth/token`
and no `Authorization: Bearer` header.

| Header | Value |
|---|---|
| `API-Key` | `gdk_` + 32 hex digits |
| `API-Passphrase` | the key's passphrase |
| `API-Timestamp` | Unix milliseconds |
| `API-Signature` | base64 HMAC-SHA256 |

The HMAC key is the raw 32-byte SHA-256 of the API secret (UTF-8), not the hex
of that digest. The signed bytes are the decimal timestamp, the HTTP method,
the full path including the query string, then the raw body. An empty body
contributes no bytes. The edge allows 5 seconds of clock skew. Sign the path
the client requests (`/api/v1/orders`), not a stripped suffix.

`GET /api/v1/time`, `GET /api/v1/instruments`, and `GET /api/v1/rate-limits`
stay unsigned. `/api/v1/auth/me` is a browser-session route; this SDK does not
call it.

Encrypted orders are `POST/PATCH/DELETE /api/v1/orders` with JSON
`{ header, encrypted_body, encapped_key, request_id }`. Each call is a fresh
HPKE setup (`info = gdx-hpke/v1/rest\0 ‖ account ‖ request_id_be`,
`conn_id = 0`). Set the account before `connect` (local stack:
`4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`).

Live snapshot reads (same envelope, `request_type` snake_case in the header):

| Method | Path | `request_type` | Reply |
|---|---|---|---|
| `get_open_orders()` | `POST /api/v1/openOrders` | `get_open_orders` | `open_orders_snapshot` |
| `get_positions()` | `POST /api/v1/positions` | `get_positions` | `positions_snapshot` |
| `get_account()` | `POST /api/v1/account` | `get_account` | `account_margin_update` |
| `get_order()` / `get_order_by_client_id()` | `POST /api/v1/orders` | `get_order` | `get_order` (`OrderRow`) |

`PlaceOrderOptions::client_order_id` is sealed inside `PlaceOrderInput`. Get-by-client-id sends encrypted Get Order with that id and `order_id` unset. Cancel-by-client-id is that query followed by cancel of the returned venue id. A place that times out or disconnects before a definitive ack queries Get Order by the client id: a row is returned, a confirmed miss is `GodarkError::PlaceAbsent` (safe to retry), and a failed query is `GodarkError::UnknownOutcome` (do not retry the place). Unknown orders and orders owned by someone else are both `GodarkError::NotFound`. Disconnect does not cancel orders.

## Testing

```bash
cargo test
```

Live tests: `GDX_LIVE_EDGE=1` plus API credentials, `--ignored`.
