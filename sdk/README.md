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
unless you regenerate. The protos come only from the pinned `gdx-proto`
submodule (`git submodule update --init`) or from `GDX_PROTO_ROOT`; run
`bash scripts/proto_gen.sh`. CI fails when the committed bindings differ from
the pin.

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
  market_data.rs   public volume / open interest / funding rate feeds
  instruments.rs   symbol ids and decimal scales from the edge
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
`logout`. Encrypted orders and HPKE setup are **binary**
`TradingWsBinaryFrame` (`HpkeSetup` → `HpkeSetupReply` → `EncryptedOrder` /
`EncryptedPush`).

Login returns `conn_id`. HPKE info is `gdx-hpke/v1\0 ‖ account ‖ conn_id_be`.
Send nonces start at **0** (sequencer `last_recv_nonce` is unset until the first
request). Wire `version = 2`.

Every encrypted request carries a cleartext `RequestHeader`. Its encoding is
the AEAD associated data, so the SDK builds it once and sends those exact
bytes. `symbol_id` is the partition key and is set only where core routes on
it:

| Request | `symbol_id` |
|---|---|
| place, cancel, modify, batch cancel/modify, mass quote, leverage, margin, TP/SL, reverse | the market (required) |
| `get_order`, `get_open_orders`, `get_positions`, `get_account`, `subscribe`, `set_referrer` | none |
| `cancel_all`, `close_all` | the market, or none for every market |

A request that does not fit its row is `GodarkError::InvalidInput` before
anything is sent. Leverage and order ids travel only inside the ciphertext.

`connect` loads symbol ids and decimal scales from `GET /api/v1/instruments`
and fails if that call fails. A wrong id or scale would put the order on the
wrong book or at the wrong price, so there is no offline fallback. Set
`.symbol(..)` only together with matching decimals for a custom map.

After a sequencer failover the edge sends `session_invalidated`. The client
drops the HPKE session, fails the waiting commands, and logs in again.

Authenticated identity is a 32-byte [`AccountId`](src/types.rs), encoded as a
Solana-style base58 string in JSON and as raw bytes in protobuf. WebSocket
login returns `account`. REST does not: the edge resolves it from the API key,
so set `.account(...)` or `GODARK_ACCOUNT`. The local-stack account is
`4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.

## Credentials

An API key is an id (`gdk_` + 32 hex digits) and an Ed25519 private key in
PKCS#8 PEM. The edge stores only the public key. There is no secret,
passphrase, or access token.

- `.api_key_id("gdk_...")` sets the id.
- `.private_key(..)` takes the PEM text or a path to the PEM file. When it is
  not called, the builder reads `GODARK_PRIVATE_KEY` / `GDX_PRIVATE_KEY` (PEM
  text or path), then `GODARK_PRIVATE_KEY_PATH` / `GDX_PRIVATE_KEY_PATH`.
- The examples and live tests read the id from `GODARK_API_KEY_ID` /
  `GDX_API_KEY_ID`.
- `Debug` output never shows the private key.

WebSocket login signs `{timestamp}GET/ws/v1` (empty body) and sends `api_key`,
`timestamp` (unix milliseconds), and `signature`. The private key never goes
on the socket. There is no token login.

Pin the sequencer static public key (64 hex):

```rust
use godark::{Environment, GodarkClient};

let config = GodarkClient::builder()
    .environment(Environment::Localnet)
    .api_key_id("gdk_...")
    .private_key("./api-key.pem")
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

Balances come from the encrypted `balance_and_position` push (`bal_data`
feeds `take_balance_receiver()`, `pos_data` the positions stream).

## Account summary

`take_account_margin_receiver()` and REST `get_account()` yield
`AccountSummaryUpdate { account, server_timestamp, summary, as_of_tx }`.
`summary` is an `AccountSummary` with decimal strings: `cash_balance`,
`unrealized_pnl`, `equity`, `position_margin`, `order_margin`,
`initial_margin`, `maintenance_margin`, `available`, `withdrawable`,
`pending_withdrawals`, `realized_pnl`. The encrypted push and the plaintext
`account_update` frame both feed it. A plaintext `"summary": null` means the
totals are not known yet: `summary` is `None` and no balance update is sent.
`as_of_tx` (also on `PositionsSnapshot`) is the count of L2 transactions
applied when the values were computed. The old names `AccountMarginUpdate` and
`AccountMarginSummary` remain as type aliases.

Prices and sizes on place / modify / mass-quote / batch-modify / TP-SL /
`quote_notional` / `min_fill_size` / triggers are **decimal strings only**
(for example `"0.01"`, `Some("67500.5")`). There is no public `f64` / `f32` /
integer price or size input; invalid strings are rejected by
`normalize_decimal`. `place_order_with_options` also accepts
`PlaceOrderOptions::slippage_bps` for market and stop-market orders (max walk
from mark in basis points; `None` → venue limit).

## REST

Protected requests are Ed25519 signed with the PKCS#8 PEM private key. There is
no `POST /api/v1/auth/token` and no `Authorization: Bearer` header.

| Header | Value |
|---|---|
| `API-Key` | `gdk_` + 32 hex digits |
| `API-Timestamp` | Unix milliseconds |
| `API-Signature` | base64 Ed25519 signature |

The signed bytes are the decimal timestamp, the HTTP method, the full path
including the query string, then the raw body. An empty body contributes no
bytes. The edge allows 5 seconds of clock skew. Sign the path the client
requests (`/api/v1/orders`), not a stripped suffix. The REST builder rejects a
private key that is not valid PKCS#8 Ed25519 PEM.

`GET /api/v1/time`, `GET /api/v1/instruments`, and `GET /api/v1/rate-limits`
stay unsigned. `/api/v1/auth/me` is a browser-session route; this SDK does not
call it.

Every encrypted command is `POST /api/v1/orders` (cancel and modify too;
`request_type` in the header names the command), `POST /api/v1/orders/massQuote`,
or `POST /api/v1/leverage`, with JSON
`{ header, encrypted_body, encapped_key, request_id }`. Each call is a fresh
HPKE setup (`info = gdx-hpke/v1/rest\0 ‖ account ‖ request_id_be`,
`conn_id = 0`). Set the account before `connect` (local stack:
`4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`).

Live snapshot reads (same envelope, `request_type` snake_case in the header):

| Method | Path | `request_type` | Reply |
|---|---|---|---|
| `get_open_orders()` | `POST /api/v1/openOrders` | `get_open_orders` | `open_orders_snapshot` |
| `get_positions()` | `POST /api/v1/positions` | `get_positions` | `positions_snapshot` |
| `get_account()` | `POST /api/v1/account` | `get_account` | `account_update` (`AccountSummaryUpdate`) |
| `get_order()` / `get_order_by_client_id()` | `POST /api/v1/orders` | `get_order` | `get_order` (`OrderRow`) |

A whole-request reject of `mass_quote`, `batch_cancel`, `batch_modify`,
`cancel_all`, `close_all`, `reverse`, or a TP/SL command is `GodarkError::Order`
on REST and WebSocket alike (non-zero top-level `error_code`, a plain rejected
ack, or a non-zero envelope `code`). Replies are decoded by the `message_type`
the edge reports; a plain `ack` is never read as a batch or count result.

Edge error frames carry `correlation_id` and a numeric `error_code`, so an
edge refusal fails only the command it answers.

## Market data

GoDark has no public order book or trade tape. `MarketDataClient` streams the
public `/ws/v1` channels `volume`, `open_interest`, and `funding_rate`
(`subscribe_public_channel`, `PUBLIC_CHANNELS`). It needs no credentials and
subscribes again after a reconnect.

## Private orders

`PlaceOrderOptions::client_order_id` (REST: the `client_order_id` argument) is
sealed inside `PlaceOrderInput`.

- A present id is trimmed and must be 1–64 characters of `[A-Za-z0-9_-]`. A
  blank or invalid id is `GodarkError::InvalidInput` before anything is sent.
  Omit the field for no client id.
- A finished order's client id stays reserved for the venue retention
  (`client_id_retention_ms`, default 10 minutes). Inside it, a second place of
  that id returns the original order and places nothing. Do not retry an id
  after the retention: `ORDER_NOT_FOUND` then does not prove that the order
  never existed. Order history is the record for an old order.
  `CLIENT_ID_LIMIT_EXCEEDED` is final.
- After an admission reject the id is free again. Until it is reused, Get
  Order by that id returns a row with order id `0`, status `REJECTED`, and
  `reject_reason_code`. Order id `0` on any other status is a malformed reply.
- A fired stop parent is `OrderStatus::Triggered`, terminal, and counts as a
  placed order. `triggered_order_id` is the child venue id (the child has no
  client id). The stream for a fired stop is `NEW`, then `TRIGGERED`.
- `cancel_order_by_client_id` loads the row with Get Order, cancels on the
  row's symbol, and refuses a
  `Filled`, `Cancelled`, `Rejected`, or `Triggered` row with
  `GodarkError::InvalidInput`.
- `get_order` / `get_order_by_client_id` return `OrderRow`, including
  `avg_fill_price`, `trading_fee`, and `realized_pnl`. A reply with a non-zero
  business or system code is not a row, even when the outcome says applied.
  `ORDER_NOT_FOUND` (2003) is `GodarkError::NotFound`; unknown orders and
  orders owned by another account are not distinguished.

Place recovery. These place failures are an unknown outcome: HTTP 408, 500,
502, 503, and 504, transport errors, WebSocket disconnects, timeouts, and a
place reply whose code is `SYSTEM_UNAVAILABLE`. HTTP 400, 401, 403, 404, 429,
501, and 505 are final. A sequencer reject is final. That includes
`CLIENT_ID_LIMIT_EXCEEDED` and a business code this SDK does not know.
The SDK does not place again. It sends exactly one Get Order. A recovered row
under `Confirmation::Book` returns without the book wait. A failure
after that Get was sent is `GodarkError::UnknownOutcome`. A rate-limited Get
is unknown. It is not `GodarkError::PlaceAbsent`.

| Place had a client id? | Get Order by client id | Result |
|---|---|---|
| yes | row found (any live or terminal status, incl. `Triggered`) | `Ok(OrderAck)` for that order |
| yes | `REJECTED` row (order id `0`) | `GodarkError::Order` with the catalog name, for example `PRICE_DEVIATION_TOO_LARGE` |
| yes | `ORDER_NOT_FOUND` | `GodarkError::PlaceAbsent` — safe to place again with the same id |
| yes | `SYSTEM_UNAVAILABLE` on the place reply | one Get Order, then the row or `GodarkError::PlaceAbsent` |
| yes | query fails | `GodarkError::UnknownOutcome` — do not place again |
| no | — | `GodarkError::UnknownOutcome` — do not place again |

On WebSocket, recovery waits up to one command timeout for auto-reconnect
before it queries. The REST client timeout is 45 s, so the edge's 30 s HTTP 408
reaches recovery.

WebSocket details:

- An encrypted command ack completes only the waiter with the same
  correlation id. An unmatched ack completes nothing.
- The client answers edge `{"op":"ping","id":X}` with `{"op":"pong","id":X}`
  through the same write queue as every other frame.
- A dropped or timed-out call removes its waiter.
- Disconnect does not cancel orders. There is no cancel-on-disconnect.

## Disconnect

There is no cancel-on-disconnect. Resting orders stay live after the socket drops. Use GTD for a bot order. On reconnect, reconcile with Get Open Orders, then cancel all if those orders should not remain. An operator freezes the account with `SetAccountControls` (`trading_frozen`).

## Reconnect

Reconnect and login use full jitter. The delay is in
`[0, min(15s, 1s * 2^attempt)]`. A login `retry_after_ms`, or a REST 429
`Retry-After` delta-seconds value, is the minimum delay for the next
reconnect or login. The SDK never retries a place. HTTP 429 on a place is
final. The error carries `retry_after_ms`.

## Testing

```bash
cargo test
```

Live tests are `#[ignore]` and gated on `GDX_LIVE_EDGE=1`:

```bash
GDX_LIVE_EDGE=1 GDX_EDGE_URL=ws://127.0.0.1:13300 GDX_REST_URL=http://127.0.0.1:13300 \
  GDX_API_KEY_ID=gdk_... GDX_PRIVATE_KEY_PATH=./api-key.pem GDX_ACCOUNT=<account> \
  GDX_HPKE_STATIC_PUBLIC_KEY=<64 hex> \
  cargo test --test ws_live_integration --test rest_live_integration -- --ignored --test-threads=1
```

Use the key the edge issued. On a local stack, `POST /internal/dev/api-keys`
returns `{keys:[{account,key_id,private_key}]}`; users created through
`/internal/dev/users` need a `dynamic_user_id` that starts with `scale-key-`.
Live prices come from `GDX_LIVE_PRICE` or
the local mock oracle in Prometheus, and are rounded to the tick from
`/api/v1/instruments`. Quantities are lot multiples above the minimum notional.
