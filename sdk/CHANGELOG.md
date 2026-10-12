# Changelog

All notable changes to the `godark` Rust crate are documented here.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Private Get Order (`GodarkClient` / `GodarkRestClient` `get_order` and `get_order_by_client_id`) decrypts `GetOrderReply` into `OrderRow`.
- `GodarkError::NotFound`, `PlaceAbsent`, and `UnknownOutcome` for order lookup and unconfirmed place recovery.
- `PlaceOrderOptions.quote_notional` — size Place orders in quote currency instead of base quantity, with XOR validation and AON restricted to base-sized orders across WebSocket and REST clients.
- `PlaceOrderOptions.slippage_bps` — optional max walk vs mark for market / stop-market Place (omit → venue max).
- `GodarkError::Order { user_message }` — catalog default English when `find(code)` hits; log `message` shape unchanged.
- `Environment` (`Testnet`, `Devnet`, `Localnet`) and
  `GodarkClient::builder().environment(...)` /
  `GodarkRestClient::builder().environment(...)`. Each named deployment sets
  its edge/REST base URL; Testnet and Devnet each bake in a distinct sequencer
  HPKE pin so integrators no longer need `GDX_HPKE_STATIC_PUBLIC_KEY` for
  those deployments. Explicit builder / env values still override the preset.

### Changed

- **Breaking (REST auth):** removed `POST /api/v1/auth/token` and `POST /api/v1/auth/token/revoke`. Each protected REST request is HMAC-SHA256 signed with `API-Key`, `API-Passphrase`, `API-Timestamp`, and `API-Signature`. The HMAC key is the raw SHA-256 of the API secret. The preimage is `{timestamp_ms}{METHOD}{path including query}{raw body}`. Public `GET /time`, `/instruments`, and `/rate-limits` stay unsigned. The edge does not return the account; set `.account()` or `GODARK_ACCOUNT` (local stack `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`). Removed `token_scope()`. Legacy opaque `api_key` cannot sign REST.
- **Breaking:** `client_order_id` is sealed in `PlaceOrderInput`. Removed `POST /api/v1/orders/_register_coid`, cleartext client-id REST lookup/cancel, and the process-local registration map. Cancel-by-client-id loads the venue id with encrypted Get Order.
- **Breaking:** `get_order` / `await_terminal_status` return `OrderRow` from the decrypted reply. Status is not filled from an edge pointer, open-order snapshot, or order history.
- **Breaking:** login JSON no longer carries `cancel_on_disconnect`. Disconnect does not cancel orders.
- **Breaking (public API):** place / modify / mass-quote / batch-modify / TP-SL / `quote_notional` / `min_fill_size` / trigger prices take human decimal strings (`&str` / `String`), validated with `normalize_decimal` against instrument `price_decimals` / `quantity_decimals`. No `f64` / `f32` / integer public price or size inputs; invalid decimal strings are rejected. Removed public `format_decimal` / `parse_decimal` helpers.
- **Breaking (wire):** place / modify / mass-quote / batch-modify / TP-SL encode prices and quantities as decimal strings (place `price` field 23, `quantity` field 24).
- **WebSocket auth:** `api_key_id` + `api_secret` + passphrase sign `GET /ws/v1` (empty body) and send `api_key`, passphrase, timestamp, and signature. They do not mint a REST access token. Legacy `api_key` is unchanged.
- **Breaking:** authenticated identity migrated from 16-byte UUIDs to 32-byte
  `AccountId` values. Auth JSON/JWT, HPKE info, protobuf bodies, push models,
  builders, and environment fallback now use `account` / `GODARK_ACCOUNT`.
- **Breaking:** `modify_order` gains a `new_trigger_price` parameter (pass `None` to leave
  unchanged). Applies across all language SDKs.
- **Breaking:** `OrderType` variants renamed to match wire proto: `Peg`, `StopMarket`,
  `StopLimit` (replacing mislabelled `PegToMid` / `PegToBid` / `PegToAsk`).

### Fixed

- REST `cancel_all` / `close_all` / `reverse` count-ack decode: accept direct
  hotpath protobuf without misreading field 3 as legacy `open_orders_snapshot`,
  while still unwrapping legacy-wrapped count acks when present.
- REST `connect()` uses the explicit account (builder or `GODARK_ACCOUNT` /
  `GDX_ACCOUNT`). The edge no longer returns an account or a JWT.
- Expanded devnet field smokes and enum/proto unit tests for wire parity.

## [0.2.0] - 2026-05-20

### Changed

- **Breaking:** API key pair auth now requires a user-chosen passphrase. WebSocket
  login uses a 3-part token (`key_id:secret:passphrase`); REST sends `passphrase`
  on `POST /api/v1/auth/token`. Legacy opaque `api_key` (e.g. localnet
  `test-key-1`) is unchanged.

## [0.1.0] - 2026-04-13

### Added

- Encrypted trading client (`GodarkClient`) with API key auth, ECDH + AES-GCM session, place / cancel / modify, private order and position streaming.
- Public market data client (`MarketDataClient`) for `/ws/gomarket` with reconnect, resubscribe of desired channels, and reconnect lifecycle events (`ReconnectEvent`).
- `TransportConfig`: TLS verify override (`tls_skip_verify`), extra WebSocket headers, connect/command/stale/heartbeat timeouts; shared `shared/symbols.json` default symbol map.
- `ReconnectEvent` channel on the trading client for disconnect / backoff / reconnected / failed attempt notifications.
- Mock WebSocket integration tests (`tests/trading_mock.rs`) for connect + place/cancel against an in-process edge.
- `ws_connect` helper for shared dial logic.

[0.1.0]: https://github.com/gq-godark/gdx-sdk/releases/tag/godark-v0.1.0
