// Domain types for the public SDK surface.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::enums::{CancelReason, OrderStatus, OrderType, OrderUpdateType, Side, TimeInForce};

/// GoDark L2 account identifier (32 bytes, displayed as a Solana-style base58 address).
///
/// WebSocket login returns this value in the `account` field. REST does not:
/// the edge resolves the account from the API key, so REST callers set it with
/// `.account()` or `GODARK_ACCOUNT`. It is bound into every HPKE info string and
/// encrypted command body. The local-stack account is
/// `4uQeVj5tqViQh7yWWGStvkEG1Zmhx6uasJtWCJziofM`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct AccountId([u8; 32]);

impl AccountId {
    pub const LEN: usize = 32;

    #[must_use]
    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    pub fn try_from_slice(bytes: &[u8]) -> Result<Self, String> {
        let bytes: [u8; Self::LEN] = bytes
            .try_into()
            .map_err(|_| format!("account must be {} bytes, got {}", Self::LEN, bytes.len()))?;
        Ok(Self(bytes))
    }
}

impl fmt::Debug for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&bs58::encode(self.0).into_string())
    }
}

impl FromStr for AccountId {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let bytes = bs58::decode(value.trim())
            .into_vec()
            .map_err(|error| format!("invalid base58 account: {error}"))?;
        Self::try_from_slice(&bytes)
    }
}

impl Serialize for AccountId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for AccountId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Lifecycle notifications for trading client reconnect (and market data reconnect).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconnectEvent {
    /// Transport reported disconnect; reconnect may follow if enabled.
    Disconnected,
    /// About to sleep and retry after a disconnect.
    Attempting {
        /// 1-based reconnect attempt counter for this disconnect episode.
        attempt: u32,
        delay: Duration,
    },
    /// Reconnect and HPKE session setup succeeded.
    Reconnected,
    /// A reconnect attempt failed (another attempt may follow).
    Failed { error: String },
}

/// One per-symbol leverage setting from a `leverage_settings` push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeverageSetting {
    pub symbol_id: u64,
    pub leverage: u32,
}

/// Cached leverage settings for the authenticated user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeverageSettings {
    #[serde(default)]
    pub settings: Vec<LeverageSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_timestamp: Option<u64>,
}

/// Optional place-order flags mirrored from gdx-web / sequencer `PlaceOrderInput`.
///
/// Price / size fields are human decimal strings (validated against instrument
/// decimals before sealing). Example: `quote_notional: Some("250".into())`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlaceOrderOptions {
    pub reduce_only: bool,
    pub post_only: bool,
    pub stp_mode: crate::enums::StpMode,
    /// Quote-currency notional sizing. Mutually exclusive with base `quantity`.
    pub quote_notional: Option<String>,
    pub peg_offset_bps: Option<i32>,
    pub trigger_price: Option<String>,
    pub take_profit_price: Option<String>,
    pub stop_loss_price: Option<String>,
    /// Max walk vs mark for market / stop-market (basis points). `None` → venue max.
    pub slippage_bps: Option<u32>,
    /// Bot client id. Sealed inside `PlaceOrderInput`. The sequencer maps
    /// `(account, client_order_id)` to the venue order while that order is live
    /// and returns the original order on a duplicate live place. There is no
    /// edge registration call.
    pub client_order_id: Option<String>,
}

/// RPC reply for amend / cancel TP-SL (`NodeResponse::tpsl_ack`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TpslAck {
    pub parent_order_id: String,
    #[serde(default)]
    pub take_profit: Option<String>,
    #[serde(default)]
    pub stop_loss: Option<String>,
    pub error_code: Option<u32>,
    pub reject_text: Option<String>,
}

/// TP/SL lifecycle push (`tpsl_update`) on the `orders` channel.
///
/// `status` is `PENDING`, `ACTIVE`, `TRIGGERED` or `CANCELLED`; `fired_leg`
/// names the leg (`TAKE_PROFIT` / `STOP_LOSS`) that caused a TRIGGERED close;
/// `kind` is `ORDER` (parent fill quantity) or `POSITION` (live size). An
/// unknown wire value is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TpslUpdate {
    pub parent_order_id: String,
    pub account: String,
    pub symbol_id: u64,
    pub position_side: Side,
    pub take_profit: Option<String>,
    pub stop_loss: Option<String>,
    pub status: Option<String>,
    pub fired_leg: Option<String>,
    pub kind: Option<String>,
    pub timestamp: u64,
}

/// Ack for account-wide `cancel_all`, `close_all`, or per-symbol `reverse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountAck {
    pub sequence: String,
    pub count: u32,
    #[serde(default)]
    pub order_ids: Vec<String>,
    pub error_code: Option<u32>,
    pub reject_text: Option<String>,
}

/// Confirmation boundary for high-level [`crate::GodarkClient::place_order`].
///
/// Mirrors the JS SDK `confirmation: "ack" | "book"` option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Confirmation {
    /// Return as soon as the sequencer acknowledges the order. Callers must
    /// consume the order-update stream themselves for rejects / fills.
    Ack,
    /// Wait for a definitive order update (`OPEN` / `REJECTED` / fill / cancel)
    /// and surface post-ack rejects as [`crate::GodarkError::Order`]. Default.
    #[default]
    Book,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderAck {
    pub order_id: String,
    pub success: bool,
    pub sequence: String,
    pub error_code: Option<String>,
    pub error: Option<String>,
}

/// One cancel-replace leg of a mass quote. Mirrors the Python SDK leg dict.
///
/// `price` / `quantity` are human decimal strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MassQuoteLegInput {
    pub side: Side,
    pub price: String,
    pub quantity: String,
    /// Resting order to cancel-replace. `None`/`0` = pure place (no cancel target).
    #[serde(default)]
    pub cancel_order_id: Option<u64>,
    /// Defaults to GTC when `None`.
    #[serde(default)]
    pub time_in_force: Option<crate::enums::TimeInForce>,
    /// Required when `time_in_force` = GTD (nanoseconds).
    #[serde(default)]
    pub expiry_time: Option<u64>,
}

/// One amend leg of a batch modify. At least one of `new_price`/`new_quantity`
/// must be set. Values are human decimal strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatchModifyLegInput {
    pub order_id: u64,
    #[serde(default)]
    pub new_price: Option<String>,
    #[serde(default)]
    pub new_quantity: Option<String>,
}

/// Outcome of one cancel-replace leg in a mass-quote batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MassQuoteLegResult {
    pub leg_index: u32,
    /// "open" | "filled" | "failed" | "unspecified" | "unknown".
    pub status: String,
    /// `None` when no cancel target / cancel failed.
    pub cancelled_order_id: Option<String>,
    /// `None` when the replacement failed.
    pub new_order_id: Option<String>,
    pub error_code: Option<u32>,
    /// Number of taker fills this leg produced in relaxed (`post_only = false`)
    /// mode; 0 for a pure rest or a post-only leg.
    pub fill_count: u32,
}

/// Batch-level result of a mass quote: one entry per submitted leg.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MassQuoteAck {
    pub success: bool,
    pub sequence: String,
    pub results: Vec<MassQuoteLegResult>,
}

/// Outcome of cancelling one order id in a batch-cancel request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchCancelLegResult {
    pub order_id: String,
    pub cancelled: bool,
    pub error_code: Option<u32>,
}

/// Batch-level result of a batch cancel: one entry per submitted order id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchCancelAck {
    pub success: bool,
    pub sequence: String,
    pub results: Vec<BatchCancelLegResult>,
}

/// Outcome of amending one resting order in a batch-modify request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchModifyLegResult {
    pub order_id: String,
    pub modified: bool,
    pub error_code: Option<u32>,
}

/// Batch-level result of a batch modify: one entry per submitted leg.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchModifyAck {
    pub success: bool,
    pub sequence: String,
    pub results: Vec<BatchModifyLegResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderUpdate {
    pub order_id: String,
    pub account: AccountId,
    pub symbol_id: u64,
    pub side: Side,
    pub status: OrderStatus,
    pub update_type: OrderUpdateType,
    pub price: String,
    pub quantity: String,
    pub filled_qty: String,
    pub remaining_qty: String,
    pub cum_fill: String,
    pub cancel_reason: Option<CancelReason>,
    pub reject_reason: Option<String>,
    pub msg: Option<String>,
    pub reduce_only: bool,
    pub post_only: bool,
    pub correlation_id: u128,
    pub timestamp: u64,
    /// Volume-weighted average fill price, exact decimal string. Absent before
    /// any fill. This is never the order's limit price.
    #[serde(default)]
    pub avg_fill_price: Option<String>,
    /// Trading fee, exact decimal string. Negative values are maker rebates.
    #[serde(default)]
    pub trading_fee: Option<String>,
    /// Realized PnL, exact decimal string. Absent when the fill did not realize PnL.
    #[serde(default)]
    pub realized_pnl: Option<String>,
    /// Child venue id when a stop parent becomes `TRIGGERED`.
    #[serde(default)]
    pub triggered_order_id: Option<String>,
    #[serde(default)]
    pub take_profit: Option<String>,
    #[serde(default)]
    pub stop_loss: Option<String>,
    #[serde(default)]
    pub trigger_price: Option<String>,
    #[serde(default)]
    pub peg_offset_bps: Option<i32>,
}

/// Sequencer trading-collateral snapshot (`BalanceUpdateMessage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceUpdate {
    pub account: AccountId,
    /// Collateral in SPL raw token units (6 dp).
    pub balance_raw: u64,
    pub timestamp: u64,
    /// Human-readable internal USDT collateral.
    pub balance: String,
    pub signed_balance_8dp: i64,
    pub free_collateral_8dp: u64,
}

/// Why a [`PositionsSnapshot`] was emitted by the sequencer.
///
/// Mirrors `gdx.common.v1.PositionsSnapshotSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PositionsSnapshotSource {
    Unspecified,
    /// First snapshot delivered after `SubscribePositions`.
    Initial,
    /// Background periodic sweep (default 5s cadence).
    Periodic,
    /// Position-changing fill / flip / close (debounced on the sequencer).
    Event,
}

/// One row of a [`PositionsSnapshot`] — a single open position with the
/// sequencer's mark price and unrealized PnL at snapshot time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionRow {
    pub symbol_id: u64,
    pub side: Side,
    pub size: String,
    pub entry_price: String,
    pub leverage: u32,
    /// Server-computed mark price (Pyth Hermes). `None` when no Pyth tick
    /// has been observed yet for this symbol.
    pub mark_price: Option<String>,
    /// Sign-preserved unrealized PnL at `2 * decimal_places`. Absent iff
    /// `mark_price` is absent.
    pub unrealized_pnl: Option<String>,
    /// Notional (`|size| * mark_price`). Absent iff `mark_price` is absent.
    pub notional: Option<String>,
    /// Pyth `publish_time` for `mark_price` (seconds since epoch).
    pub mark_publish_time_sec: Option<u64>,
    /// Active take-profit on this position, decimal string.
    #[serde(default)]
    pub take_profit: Option<String>,
    /// Active stop-loss on this position, decimal string.
    #[serde(default)]
    pub stop_loss: Option<String>,
}

/// Full per-user positions batch sent by the sequencer (initial /
/// periodic / event-triggered).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionsSnapshot {
    pub account: AccountId,
    pub rows: Vec<PositionRow>,
    /// Sequencer wall-clock (ns) when the batch was assembled.
    pub server_timestamp: u64,
    pub source: PositionsSnapshotSource,
    /// Echoed from the original `SubscribePositions` request — present on
    /// `Initial` snapshots only.
    pub correlation_id: Option<u128>,
    /// L2 transactions applied when the snapshot was built. Same counter as
    /// [`AccountSummaryUpdate::as_of_tx`].
    #[serde(default)]
    pub as_of_tx: u64,
}

/// Unified component health report routed via the trading WS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemHealthUpdate {
    pub component_id: String,
    pub state: i32,
    pub serving: bool,
    pub cause: String,
    pub updated_at_nanos: u64,
    pub sequence: u64,
    pub schema_version: u32,
}

/// Funding rate tick for a symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundingRateUpdate {
    pub symbol_id: u64,
    /// In-progress hourly rate (TWAP / 8), decimal fraction.
    pub funding_rate: String,
    /// Wall-clock emission time (ns since epoch).
    pub timestamp: u64,
    /// Last applied hourly rate, decimal fraction.
    pub last_funding_rate: String,
}

/// Private order row from decrypted `GetOrderReply`.
///
/// Working, parked, and retained terminal orders share this shape. `quantity`
/// is the original size. Unknown ids and orders owned by another account are
/// both [`crate::GodarkError::NotFound`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRow {
    pub order_id: String,
    pub symbol_id: u64,
    pub side: Side,
    pub order_type: OrderType,
    pub price: String,
    pub quantity: String,
    pub filled_qty: String,
    pub remaining_qty: String,
    pub order_status: OrderStatus,
    pub time_in_force: TimeInForce,
    pub leverage: u32,
    pub timestamp: u64,
    pub correlation_id: u128,
    pub expiry_time: Option<u64>,
    pub reduce_only: bool,
    pub post_only: bool,
    pub take_profit: Option<String>,
    pub stop_loss: Option<String>,
    /// Proto `TpslStatus` value, when set.
    pub tpsl_status: Option<i32>,
    /// Proto `CloseReason` value, when set.
    pub close_reason: Option<i32>,
    pub peg_offset_bps: Option<i32>,
    pub trigger_price: Option<String>,
    pub avg_fill_price: Option<String>,
    pub cancel_reason: Option<CancelReason>,
    pub reject_reason_code: Option<u32>,
    pub realized_pnl: Option<String>,
    pub trading_fee: Option<String>,
    pub terminal_timestamp: Option<u64>,
    pub client_order_id: Option<String>,
    /// Child venue id when this row is a triggered stop parent.
    #[serde(default)]
    pub triggered_order_id: Option<String>,
}

/// One working order from a [`OpenOrdersSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOrderRow {
    pub order_id: String,
    pub symbol_id: u64,
    pub side: Side,
    pub order_type: OrderType,
    pub price: String,
    pub quantity: String,
    pub filled_qty: String,
    pub remaining_qty: String,
    pub order_status: OrderStatus,
    pub time_in_force: TimeInForce,
    pub leverage: u32,
    pub timestamp: u64,
    pub correlation_id: u128,
    pub expiry_time: Option<u64>,
    pub reduce_only: bool,
    pub post_only: bool,
    pub take_profit: Option<String>,
    pub stop_loss: Option<String>,
    /// Proto `TpslStatus` value, when set.
    #[serde(default)]
    pub tpsl_status: Option<i32>,
    /// Proto `CloseReason` value, when set.
    #[serde(default)]
    pub close_reason: Option<i32>,
    #[serde(default)]
    pub peg_offset_bps: Option<i32>,
    #[serde(default)]
    pub trigger_price: Option<String>,
}

/// Reply to encrypted `POST /api/v1/openOrders` (`GetOpenOrders`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenOrdersSnapshot {
    pub rows: Vec<OpenOrderRow>,
    pub server_timestamp: u64,
    pub correlation_id: u128,
}

/// Authoritative account totals from the sequencer. All amounts are decimal
/// strings. Render them directly; do not recompute them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    /// Ledger cash, no unrealized PnL.
    pub cash_balance: String,
    /// Mark unrealized PnL across open positions (signed).
    pub unrealized_pnl: String,
    /// `cash_balance` plus unrealized PnL (signed).
    pub equity: String,
    /// Cash locked by open positions.
    pub position_margin: String,
    /// Margin locked by resting orders.
    pub order_margin: String,
    /// `position_margin + order_margin`.
    pub initial_margin: String,
    pub maintenance_margin: String,
    /// Buying power for a new open.
    pub available: String,
    /// Cash a withdrawal can take.
    pub withdrawable: String,
    /// Payouts debited on L2 and not yet paid on L1.
    pub pending_withdrawals: String,
    /// Lifetime realized PnL against average entry (signed).
    pub realized_pnl: String,
}

/// Account summary push (`account_update`, proto `AccountSummaryUpdate`).
/// Emitted whenever collateral, positions, or resting-order holds change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummaryUpdate {
    pub account: AccountId,
    /// Sequencer wall-clock timestamp when the summary was computed, ns.
    pub server_timestamp: u64,
    /// `None` means unknown (plaintext `"summary": null`), not zero.
    pub summary: Option<AccountSummary>,
    /// L2 transactions applied when the summary was computed.
    pub as_of_tx: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_id_base58_and_serde_roundtrip() {
        let account: AccountId = "11111111111111111111111111111111".parse().unwrap();
        assert_eq!(account, AccountId::default());
        assert_eq!(account.to_string(), "11111111111111111111111111111111");
        let json = serde_json::to_string(&account).unwrap();
        assert_eq!(serde_json::from_str::<AccountId>(&json).unwrap(), account);
        assert!("not-an-account".parse::<AccountId>().is_err());
        assert!(AccountId::try_from_slice(&[0; 16]).is_err());
    }

    #[test]
    fn test_order_ack_construction() {
        let ack = OrderAck {
            order_id: "oid-1".to_string(),
            success: true,
            sequence: "seq-42".to_string(),
            error_code: Some("E1".to_string()),
            error: Some("oops".to_string()),
        };
        assert_eq!(ack.order_id, "oid-1");
        assert!(ack.success);
        assert_eq!(ack.sequence, "seq-42");
        assert_eq!(ack.error_code.as_deref(), Some("E1"));
        assert_eq!(ack.error.as_deref(), Some("oops"));
    }

    #[test]
    fn test_order_update_all_fields() {
        let u = OrderUpdate {
            order_id: "o1".to_string(),
            account: AccountId::default(),
            symbol_id: 200,
            side: Side::Sell,
            status: OrderStatus::PartiallyFilled,
            update_type: OrderUpdateType::PartiallyFilled,
            price: "1.5".to_string(),
            quantity: "10".to_string(),
            filled_qty: "3".to_string(),
            remaining_qty: "7".to_string(),
            cum_fill: "4.5".to_string(),
            cancel_reason: Some(CancelReason::UserRequested),
            reject_reason: Some("bad".to_string()),
            msg: Some("detail".to_string()),
            reduce_only: true,
            post_only: false,
            correlation_id: 999,
            timestamp: 1_700_000_000,
            avg_fill_price: Some("68043.125".to_string()),
            trading_fee: Some("-0.125".to_string()),
            realized_pnl: Some("12.50".to_string()),
            triggered_order_id: None,
            take_profit: None,
            stop_loss: None,
            trigger_price: None,
            peg_offset_bps: None,
        };
        assert_eq!(u.order_id, "o1");
        assert_eq!(u.account, AccountId::default());
        assert_eq!(u.symbol_id, 200);
        assert_eq!(u.side, Side::Sell);
        assert_eq!(u.status, OrderStatus::PartiallyFilled);
        assert_eq!(u.update_type, OrderUpdateType::PartiallyFilled);
        assert_eq!(u.price, "1.5");
        assert_eq!(u.quantity, "10");
        assert_eq!(u.filled_qty, "3");
        assert_eq!(u.remaining_qty, "7");
        assert_eq!(u.cum_fill, "4.5");
        assert_eq!(u.cancel_reason, Some(CancelReason::UserRequested));
        assert_eq!(u.reject_reason.as_deref(), Some("bad"));
        assert_eq!(u.correlation_id, 999);
        assert_eq!(u.timestamp, 1_700_000_000);
        assert_eq!(u.avg_fill_price.as_deref(), Some("68043.125"));
        assert_eq!(u.trading_fee.as_deref(), Some("-0.125"));
        assert_eq!(u.realized_pnl.as_deref(), Some("12.50"));

        let without_economics = r#"{"order_id":"o1","account":"11111111111111111111111111111111","symbol_id":200,"side":"Sell","status":"PartiallyFilled","update_type":"PartiallyFilled","price":"1.5","quantity":"10","filled_qty":"3","remaining_qty":"7","cum_fill":"4.5","cancel_reason":"UserRequested","reject_reason":"bad","msg":"detail","reduce_only":true,"post_only":false,"correlation_id":999,"timestamp":1700000000}"#;
        let absent: OrderUpdate = serde_json::from_str(without_economics).expect("deserialize");
        assert!(absent.avg_fill_price.is_none());
        assert!(absent.trading_fee.is_none());
        assert!(absent.realized_pnl.is_none());
    }

    #[test]
    fn test_types_clone_and_debug() {
        let ack = OrderAck {
            order_id: "a".into(),
            success: false,
            sequence: "s".into(),
            error_code: None,
            error: None,
        };
        let _ = ack.clone();
        let _ = format!("{:?}", ack);

        let ou = OrderUpdate {
            order_id: "o".into(),
            account: AccountId::default(),
            symbol_id: 0,
            side: Side::Buy,
            status: OrderStatus::New,
            update_type: OrderUpdateType::Open,
            price: "0".into(),
            quantity: "0".into(),
            filled_qty: "0".into(),
            remaining_qty: "0".into(),
            cum_fill: "0".into(),
            cancel_reason: None,
            reject_reason: None,
            msg: None,
            reduce_only: false,
            post_only: false,
            correlation_id: 0,
            timestamp: 0,
            avg_fill_price: None,
            trading_fee: None,
            realized_pnl: None,
            triggered_order_id: None,
            take_profit: None,
            stop_loss: None,
            trigger_price: None,
            peg_offset_bps: None,
        };
        let _ = ou.clone();
        let _ = format!("{:?}", ou);
    }

    #[test]
    fn test_types_serde_roundtrip() {
        let ack = OrderAck {
            order_id: "ord".into(),
            success: true,
            sequence: "1".into(),
            error_code: Some("ec".into()),
            error: Some("e".into()),
        };
        let json = serde_json::to_string(&ack).expect("serialize");
        let back: OrderAck = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, ack);
    }
}
