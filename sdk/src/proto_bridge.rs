// Protobuf builders and parsers — mirrors Python SDK _proto.py

use prost::Message;
use uuid::Uuid;

use crate::decimals::{
    normalize_decimal, normalize_opt_price, normalize_opt_quantity, InstrumentDecimals,
};
use crate::enums::{
    self, CancelReason, OrderStatus, OrderType, OrderUpdateType, Side, TimeInForce,
};
use crate::error::GodarkError;
use crate::generated::edge::v1 as edge;
use crate::generated::health::v1 as health;
use crate::generated::sequencer::v1 as sequencer;
use crate::types::{
    AccountId, AccountSummary, AccountSummaryUpdate, BalanceUpdate, CountAck, FundingRateUpdate,
    LeverageSetting, LeverageSettings, OpenOrderRow, OpenOrdersSnapshot, OrderRow, OrderUpdate,
    PlaceOrderOptions, PositionRow, PositionsSnapshot, PositionsSnapshotSource, SystemHealthUpdate,
    TpslAck,
};

/// Encode a correlation id (16 raw UUID bytes, big-endian layout) as the
/// little-endian u128 bytes used in `EdgeSequencerRequest` bodies. Matches
/// `gdx_wire::convert::correlation_id_to_bytes` (canonical LE encoding).
fn correlation_id_body_bytes(raw: &[u8]) -> Vec<u8> {
    correlation_id_to_u128_be(raw).to_le_bytes().to_vec()
}

/// Interpret 16 raw UUID bytes (big-endian layout) as a u128. Used for the
/// AAD/header path and as the source value for `correlation_id_body_bytes`.
fn correlation_id_to_u128_be(raw: &[u8]) -> u128 {
    if raw.is_empty() {
        return 0;
    }
    let mut buf = [0u8; 16];
    let len = raw.len().min(16);
    buf[16 - len..].copy_from_slice(&raw[..len]);
    u128::from_be_bytes(buf)
}

/// Decode a correlation id from an `EdgeSequencerRequest`/response body, which
/// carries it as little-endian u128 bytes (see `correlation_id_body_bytes`).
fn correlation_id_to_u128(raw: &[u8]) -> u128 {
    if raw.is_empty() {
        return 0;
    }
    let mut buf = [0u8; 16];
    let len = raw.len().min(16);
    buf[..len].copy_from_slice(&raw[..len]);
    u128::from_le_bytes(buf)
}

fn account_from_bytes(raw: &[u8]) -> Result<AccountId, GodarkError> {
    AccountId::try_from_slice(raw).map_err(GodarkError::Encryption)
}

// ---------------------------------------------------------------------------
// Builders
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn build_place_order_proto(
    symbol_id: u64,
    side: Side,
    order_type: crate::enums::OrderType,
    quantity: Option<&str>,
    account: &[u8],
    price: Option<&str>,
    time_in_force: crate::enums::TimeInForce,
    aon: bool,
    min_fill_size: Option<&str>,
    expiry_time: Option<u64>,
    correlation_id_bytes: &[u8],
    options: PlaceOrderOptions,
    _timestamp: u64,
    decimals: InstrumentDecimals,
) -> Result<Vec<u8>, GodarkError> {
    if quantity.is_some() == options.quote_notional.is_some() {
        return Err(GodarkError::Config(
            "exactly one of quantity or options.quote_notional is required".into(),
        ));
    }
    if aon && quantity.is_none() {
        return Err(GodarkError::Config(
            "aon requires base quantity, not quote_notional".into(),
        ));
    }
    let min_fill_size = if aon && min_fill_size.is_none() {
        quantity
    } else {
        min_fill_size
    };
    // quote_notional is quote-currency; use price_decimals for its fraction limit.
    let quote_notional = options
        .quote_notional
        .as_deref()
        .map(|v| normalize_decimal(v, decimals.price_decimals))
        .transpose()?;
    let place = sequencer::PlaceOrderInput {
        symbol_id,
        side: side.to_proto(),
        order_type: order_type.to_proto(),
        quantity: normalize_opt_quantity(quantity, decimals)?,
        quote_notional,
        time_in_force: time_in_force.to_proto(),
        price: normalize_opt_price(price, decimals)?,
        min_fill_size: normalize_opt_quantity(min_fill_size, decimals)?,
        expiry_time,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: account.to_vec(),
        stp_mode: options.stp_mode.to_proto(),
        post_only: options.post_only,
        reduce_only: options.reduce_only,
        stop_loss_price: normalize_opt_price(options.stop_loss_price.as_deref(), decimals)?,
        take_profit_price: normalize_opt_price(options.take_profit_price.as_deref(), decimals)?,
        peg_offset_bps: options.peg_offset_bps,
        trigger_price: normalize_opt_price(options.trigger_price.as_deref(), decimals)?,
        slippage_bps: options.slippage_bps,
        client_order_id: normalize_client_order_id(options.client_order_id.as_deref())?,
    };
    // HPKE body is the bare inner proto (PlaceOrderInput), not EdgeSequencerRequest.
    Ok(place.encode_to_vec())
}

/// 1–64 characters of `[A-Za-z0-9_-]`. Omitted is fine. Present blank is rejected.
pub(crate) fn normalize_client_order_id(raw: Option<&str>) -> Result<Option<String>, GodarkError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let id = raw.trim();
    if id.is_empty() {
        return Err(GodarkError::InvalidInput(
            "client_order_id must not be blank".into(),
        ));
    }
    if id.len() > 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(GodarkError::InvalidInput(
            "client_order_id must be 1..=64 characters of [A-Za-z0-9_-]".into(),
        ));
    }
    Ok(Some(id.to_string()))
}

pub fn build_cancel_order_proto(
    order_id: u64,
    _account: &[u8],
    symbol_id: u64,
    correlation_id_bytes: &[u8],
) -> Vec<u8> {
    let cancel = sequencer::CancelOrderInput {
        order_id,
        symbol_id,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: _account.to_vec(),
        cancel_reason: None,
    };
    cancel.encode_to_vec()
}

pub fn build_cancel_all_proto(
    symbol_id: Option<u64>,
    account: &[u8],
    correlation_id_bytes: &[u8],
) -> Vec<u8> {
    let cancel_all = sequencer::CancelAllInput {
        symbol_id,
        account: account.to_vec(),
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
    };
    cancel_all.encode_to_vec()
}

pub fn build_close_all_proto(
    symbol_id: Option<u64>,
    account: &[u8],
    correlation_id_bytes: &[u8],
) -> Vec<u8> {
    let close_all = sequencer::CloseAllInput {
        symbol_id,
        account: account.to_vec(),
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
    };
    close_all.encode_to_vec()
}

pub fn build_reverse_proto(symbol_id: u64, account: &[u8], correlation_id_bytes: &[u8]) -> Vec<u8> {
    let reverse = sequencer::ReverseInput {
        symbol_id,
        account: account.to_vec(),
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
    };
    reverse.encode_to_vec()
}

#[allow(clippy::too_many_arguments)]
pub fn build_amend_tpsl_proto(
    account: &[u8],
    order_id: u64,
    correlation_id_bytes: &[u8],
    take_profit_price: Option<&str>,
    stop_loss_price: Option<&str>,
    symbol_id: Option<u64>,
    position_side: Option<crate::enums::Side>,
    decimals: InstrumentDecimals,
) -> Result<Vec<u8>, GodarkError> {
    let amend = sequencer::AmendTpslRequest {
        account: account.to_vec(),
        order_id,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        take_profit_price: normalize_opt_price(take_profit_price, decimals)?,
        stop_loss_price: normalize_opt_price(stop_loss_price, decimals)?,
        symbol_id,
        position_side: position_side.map(crate::enums::Side::to_proto),
    };
    Ok(amend.encode_to_vec())
}

pub fn build_cancel_tpsl_proto(
    account: &[u8],
    order_id: u64,
    correlation_id_bytes: &[u8],
    symbol_id: Option<u64>,
    position_side: Option<crate::enums::Side>,
) -> Vec<u8> {
    let cancel = sequencer::CancelTpslRequest {
        account: account.to_vec(),
        order_id,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        symbol_id,
        position_side: position_side.map(crate::enums::Side::to_proto),
    };
    cancel.encode_to_vec()
}

#[allow(clippy::too_many_arguments)]
pub fn build_modify_order_proto(
    order_id: u64,
    account: &[u8],
    symbol_id: u64,
    new_price: Option<&str>,
    new_quantity: Option<&str>,
    new_trigger_price: Option<&str>,
    correlation_id_bytes: &[u8],
    decimals: InstrumentDecimals,
) -> Result<Vec<u8>, GodarkError> {
    let modify = sequencer::ModifyOrderInput {
        order_id,
        symbol_id,
        new_price: normalize_opt_price(new_price, decimals)?,
        new_quantity: normalize_opt_quantity(new_quantity, decimals)?,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: account.to_vec(),
        new_trigger_price: normalize_opt_price(new_trigger_price, decimals)?,
    };
    Ok(modify.encode_to_vec())
}

pub fn build_update_leverage_proto(
    account: &[u8],
    symbol_id: u64,
    leverage: u32,
    correlation_id_bytes: &[u8],
) -> Vec<u8> {
    let leverage = leverage.max(1);
    let update = sequencer::UpdateLeverageRequest {
        account: account.to_vec(),
        symbol_id,
        leverage,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
    };
    update.encode_to_vec()
}

fn user_corr_body(account: &[u8], correlation_id_bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    (
        account.to_vec(),
        correlation_id_body_bytes(correlation_id_bytes),
    )
}

pub fn build_get_open_orders_proto(account: &[u8], correlation_id_bytes: &[u8]) -> Vec<u8> {
    let (account, correlation_id) = user_corr_body(account, correlation_id_bytes);
    sequencer::GetOpenOrdersRequest {
        account,
        correlation_id,
    }
    .encode_to_vec()
}

pub fn build_get_positions_proto(account: &[u8], correlation_id_bytes: &[u8]) -> Vec<u8> {
    let (account, correlation_id) = user_corr_body(account, correlation_id_bytes);
    sequencer::GetPositionsRequest {
        account,
        correlation_id,
    }
    .encode_to_vec()
}

/// Exactly one selector: non-zero `order_id`, or `client_order_id` with `order_id` zero.
pub fn build_get_order_proto(
    account: &[u8],
    order_id: u64,
    client_order_id: Option<&str>,
    correlation_id_bytes: &[u8],
) -> Result<Vec<u8>, GodarkError> {
    let client_order_id = client_order_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    match (order_id, client_order_id.as_deref()) {
        (0, None) => {
            return Err(GodarkError::InvalidInput(
                "get order requires a non-zero order_id or a client_order_id".into(),
            ));
        }
        (id, Some(_)) if id != 0 => {
            return Err(GodarkError::InvalidInput(
                "get order accepts exactly one of order_id or client_order_id".into(),
            ));
        }
        _ => {}
    }
    let (account, correlation_id) = user_corr_body(account, correlation_id_bytes);
    Ok(sequencer::GetOrderRequest {
        account,
        order_id,
        correlation_id,
        client_order_id,
    }
    .encode_to_vec())
}

pub fn build_get_account_proto(account: &[u8], correlation_id_bytes: &[u8]) -> Vec<u8> {
    let (account, correlation_id) = user_corr_body(account, correlation_id_bytes);
    sequencer::GetAccountRequest {
        account,
        correlation_id,
    }
    .encode_to_vec()
}

/// Build bare `MassQuoteInput` bytes for HPKE sealing. Each leg becomes its own
/// order and carries a unique 16-byte correlation id (the wire requires exactly
/// 16 bytes per leg).
pub fn build_mass_quote_proto(
    symbol_id: u64,
    account: &[u8],
    legs: &[crate::types::MassQuoteLegInput],
    correlation_id_bytes: &[u8],
    post_only: Option<bool>,
    decimals: InstrumentDecimals,
) -> Result<Vec<u8>, GodarkError> {
    let mut pb_legs = Vec::with_capacity(legs.len());
    for leg in legs {
        let tif = leg.time_in_force.unwrap_or(crate::enums::TimeInForce::Gtc);
        pb_legs.push(sequencer::MassQuoteLeg {
            // 0 means "pure place" (no cancel target).
            cancel_order_id: leg.cancel_order_id.unwrap_or(0),
            side: leg.side.to_proto(),
            price: normalize_decimal(&leg.price, decimals.price_decimals)?,
            quantity: normalize_decimal(&leg.quantity, decimals.quantity_decimals)?,
            time_in_force: tif.to_proto(),
            expiry_time: leg.expiry_time,
            correlation_id: Uuid::new_v4().into_bytes().to_vec(),
        });
    }
    let mq = sequencer::MassQuoteInput {
        symbol_id,
        legs: pb_legs,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: account.to_vec(),
        stp_mode: 0,
        // Sequencer requires post_only on the wire; default to post-only when unset.
        // Some(false) enables the relaxed path where a crossing leg takes liquidity.
        post_only: Some(post_only.unwrap_or(true)),
    };
    Ok(mq.encode_to_vec())
}

/// Build bare `BatchCancelInput` bytes (cancel up to 20 resting orders on one
/// symbol) for HPKE sealing.
pub fn build_batch_cancel_proto(
    symbol_id: u64,
    account: &[u8],
    order_ids: &[u64],
    correlation_id_bytes: &[u8],
) -> Vec<u8> {
    let bc = sequencer::BatchCancelInput {
        symbol_id,
        order_ids: order_ids.to_vec(),
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: account.to_vec(),
    };
    bc.encode_to_vec()
}

/// Build bare `BatchModifyInput` bytes (post-only amend up to 20 resting orders
/// on one symbol) for HPKE sealing. Each leg carries a unique 16-byte
/// correlation id.
pub fn build_batch_modify_proto(
    symbol_id: u64,
    account: &[u8],
    legs: &[crate::types::BatchModifyLegInput],
    correlation_id_bytes: &[u8],
    decimals: InstrumentDecimals,
) -> Result<Vec<u8>, GodarkError> {
    let mut pb_legs = Vec::with_capacity(legs.len());
    for leg in legs {
        pb_legs.push(sequencer::BatchModifyLeg {
            order_id: leg.order_id,
            new_price: normalize_opt_price(leg.new_price.as_deref(), decimals)?,
            new_quantity: normalize_opt_quantity(leg.new_quantity.as_deref(), decimals)?,
            correlation_id: Uuid::new_v4().into_bytes().to_vec(),
        });
    }
    let bm = sequencer::BatchModifyInput {
        symbol_id,
        legs: pb_legs,
        correlation_id: correlation_id_body_bytes(correlation_id_bytes),
        account: account.to_vec(),
    };
    Ok(bm.encode_to_vec())
}

fn mass_quote_leg_status_str(status: i32) -> &'static str {
    match sequencer::MassQuoteLegStatus::try_from(status) {
        Ok(sequencer::MassQuoteLegStatus::Open) => "open",
        Ok(sequencer::MassQuoteLegStatus::Filled) => "filled",
        Ok(sequencer::MassQuoteLegStatus::Failed) => "failed",
        Ok(sequencer::MassQuoteLegStatus::Unspecified) => "unspecified",
        Err(_) => "unknown",
    }
}

fn mass_quote_ack_from_proto(ack: sequencer::MassQuoteAck) -> crate::types::MassQuoteAck {
    let results: Vec<crate::types::MassQuoteLegResult> = ack
        .results
        .into_iter()
        .map(|r| crate::types::MassQuoteLegResult {
            leg_index: r.leg_index,
            status: mass_quote_leg_status_str(r.status).to_string(),
            cancelled_order_id: (r.cancelled_order_id != 0)
                .then(|| r.cancelled_order_id.to_string()),
            new_order_id: (r.new_order_id != 0).then(|| r.new_order_id.to_string()),
            error_code: r.error_code,
            fill_count: r.fill_count,
        })
        .collect();
    let success = !results.is_empty() && results.iter().all(|r| r.status != "failed");
    crate::types::MassQuoteAck {
        success,
        sequence: ack.sequence.to_string(),
        results,
    }
}

fn batch_cancel_ack_from_proto(ack: sequencer::BatchCancelAck) -> crate::types::BatchCancelAck {
    let results: Vec<crate::types::BatchCancelLegResult> = ack
        .results
        .into_iter()
        .map(|r| crate::types::BatchCancelLegResult {
            order_id: r.order_id.to_string(),
            cancelled: r.cancelled,
            error_code: r.error_code,
        })
        .collect();
    let success = !results.is_empty() && results.iter().all(|r| r.cancelled);
    crate::types::BatchCancelAck {
        success,
        sequence: ack.sequence.to_string(),
        results,
    }
}

fn batch_modify_ack_from_proto(ack: sequencer::BatchModifyAck) -> crate::types::BatchModifyAck {
    let results: Vec<crate::types::BatchModifyLegResult> = ack
        .results
        .into_iter()
        .map(|r| crate::types::BatchModifyLegResult {
            order_id: r.order_id.to_string(),
            modified: r.modified,
            error_code: r.error_code,
        })
        .collect();
    let success = !results.is_empty() && results.iter().all(|r| r.modified);
    crate::types::BatchModifyAck {
        success,
        sequence: ack.sequence.to_string(),
        results,
    }
}

/// Decode a MassQuoteAck (legacy NodeResponse wrapper or direct message).
pub fn parse_mass_quote_ack(data: &[u8]) -> Result<crate::types::MassQuoteAck, GodarkError> {
    let payload = expect_batch_variant(data, "mass_quote_ack")?;
    let ack = sequencer::MassQuoteAck::decode(payload.as_slice())
        .map_err(|e| GodarkError::Encryption(format!("decode MassQuoteAck: {e}")))?;
    reject_whole_batch(ack.error_code, ack.reject_text.as_deref())?;
    Ok(mass_quote_ack_from_proto(ack))
}

/// Decode a BatchCancelAck (legacy NodeResponse wrapper or direct message).
pub fn parse_batch_cancel_ack(data: &[u8]) -> Result<crate::types::BatchCancelAck, GodarkError> {
    let payload = expect_batch_variant(data, "batch_cancel_ack")?;
    let ack = sequencer::BatchCancelAck::decode(payload.as_slice())
        .map_err(|e| GodarkError::Encryption(format!("decode BatchCancelAck: {e}")))?;
    reject_whole_batch(ack.error_code, ack.reject_text.as_deref())?;
    Ok(batch_cancel_ack_from_proto(ack))
}

/// Decode a BatchModifyAck (legacy NodeResponse wrapper or direct message).
pub fn parse_batch_modify_ack(data: &[u8]) -> Result<crate::types::BatchModifyAck, GodarkError> {
    let payload = expect_batch_variant(data, "batch_modify_ack")?;
    let ack = sequencer::BatchModifyAck::decode(payload.as_slice())
        .map_err(|e| GodarkError::Encryption(format!("decode BatchModifyAck: {e}")))?;
    reject_whole_batch(ack.error_code, ack.reject_text.as_deref())?;
    Ok(batch_modify_ack_from_proto(ack))
}

fn expect_batch_variant(data: &[u8], expected: &str) -> Result<Vec<u8>, GodarkError> {
    let (variant, payload) = resolve_rest_payload(data, Some(expected));
    if variant != expected {
        return Err(GodarkError::Order {
            message: format!("Expected {expected}, got {variant}"),
            error_code: None,
            user_message: None,
        });
    }
    Ok(payload)
}

fn read_varint(data: &[u8], mut i: usize) -> Result<(u64, usize), GodarkError> {
    let mut shift = 0u32;
    let mut result = 0u64;
    while i < data.len() {
        let b = data[i];
        i += 1;
        result |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Ok((result, i));
        }
        shift += 7;
        if shift >= 64 {
            return Err(GodarkError::Encryption("varint overflow".into()));
        }
    }
    Err(GodarkError::Encryption("truncated varint".into()))
}

fn write_varint(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut b = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
    out
}

fn legacy_node_response_field_num(variant: &str) -> Option<u32> {
    match variant {
        "ack" => Some(1),
        "fill" => Some(2),
        "open_orders_snapshot" => Some(3),
        "node_ready" => Some(4),
        "mass_quote_ack" => Some(5),
        "batch_cancel_ack" => Some(6),
        "batch_modify_ack" => Some(7),
        "positions_snapshot" => Some(8),
        "account_margin_update" => Some(9),
        "cancel_all_ack" => Some(10),
        "close_all_ack" => Some(11),
        "reverse_ack" => Some(12),
        _ => None,
    }
}

fn legacy_node_response_field_name(field_num: u32) -> Option<&'static str> {
    match field_num {
        1 => Some("ack"),
        2 => Some("fill"),
        3 => Some("open_orders_snapshot"),
        4 => Some("node_ready"),
        5 => Some("mass_quote_ack"),
        6 => Some("batch_cancel_ack"),
        7 => Some("batch_modify_ack"),
        8 => Some("positions_snapshot"),
        9 => Some("account_margin_update"),
        10 => Some("cancel_all_ack"),
        11 => Some("close_all_ack"),
        12 => Some("reverse_ack"),
        _ => None,
    }
}

pub fn wrap_legacy_node_response(variant: &str, inner: &[u8]) -> Vec<u8> {
    let field_num = legacy_node_response_field_num(variant).expect("known legacy variant");
    let mut out = vec![((field_num << 3) | 2) as u8];
    out.extend(write_varint(inner.len() as u64));
    out.extend_from_slice(inner);
    out
}

fn unwrap_legacy_node_response(data: &[u8]) -> Option<(String, Vec<u8>)> {
    if data.is_empty() {
        return None;
    }
    let tag = data[0];
    let wire_type = tag & 0x07;
    let field_num = u32::from(tag >> 3);
    let variant = legacy_node_response_field_name(field_num)?.to_string();
    if wire_type != 2 {
        return None;
    }
    let (length, i) = read_varint(data, 1).ok()?;
    let end = i + length as usize;
    if end != data.len() {
        return None;
    }
    Some((variant, data[i..end].to_vec()))
}

fn resolve_rest_payload(data: &[u8], expected: Option<&str>) -> (String, Vec<u8>) {
    if let Some((variant, inner)) = unwrap_legacy_node_response(data) {
        return (variant, inner);
    }
    if let Some(variant) = expected {
        return (variant.to_string(), data.to_vec());
    }
    ("ack".to_string(), data.to_vec())
}

fn decode_node_response_variant(
    variant: &str,
    payload: &[u8],
) -> Result<NodeResponseKind, GodarkError> {
    match variant {
        "ack" => {
            let ack = sequencer::AckMessage::decode(payload)?;
            Ok(ack_from_proto(ack))
        }
        "fill" => {
            let fill = sequencer::TradeMessage::decode(payload)?;
            Ok(NodeResponseKind::Fill {
                trade_id: fill.trade_id,
                taker_order_id: fill.taker_order_id,
                maker_order_id: fill.maker_order_id,
                symbol_id: fill.symbol_id,
                timestamp: fill.timestamp,
                correlation_id: fill.correlation_id,
            })
        }
        "open_orders_snapshot" => {
            let s = sequencer::OpenOrdersSnapshot::decode(payload)?;
            Ok(NodeResponseKind::OpenOrdersSnapshot(
                parse_open_orders_snapshot(s),
            ))
        }
        "positions_snapshot" => {
            let s = sequencer::PositionsSnapshot::decode(payload)?;
            Ok(NodeResponseKind::PositionsSnapshot(
                parse_positions_snapshot(s)?,
            ))
        }
        "account_summary_update" | "account_margin_update" | "account_update" => {
            let s = sequencer::AccountSummaryUpdate::decode(payload)?;
            Ok(NodeResponseKind::AccountMarginUpdate(
                parse_account_margin_update(s)?,
            ))
        }
        "mass_quote_ack" => {
            let a = sequencer::MassQuoteAck::decode(payload)?;
            // Correlation is read by `peek_body_correlation` before this reject.
            let correlation_id = a.correlation_id.clone();
            reject_whole_batch(a.error_code, a.reject_text.as_deref())?;
            Ok(NodeResponseKind::MassQuoteAck {
                correlation_id,
                ack: mass_quote_ack_from_proto(a),
            })
        }
        "batch_cancel_ack" => {
            let a = sequencer::BatchCancelAck::decode(payload)?;
            reject_whole_batch(a.error_code, a.reject_text.as_deref())?;
            Ok(NodeResponseKind::BatchCancelAck(
                batch_cancel_ack_from_proto(a),
            ))
        }
        "batch_modify_ack" => {
            let a = sequencer::BatchModifyAck::decode(payload)?;
            reject_whole_batch(a.error_code, a.reject_text.as_deref())?;
            Ok(NodeResponseKind::BatchModifyAck(
                batch_modify_ack_from_proto(a),
            ))
        }
        "cancel_all_ack" => {
            let a = sequencer::CancelAllAck::decode(payload)?;
            Ok(NodeResponseKind::CountAck(count_ack_from_cancel_all(a)))
        }
        "close_all_ack" => {
            let a = sequencer::CloseAllAck::decode(payload)?;
            Ok(NodeResponseKind::CountAck(count_ack_from_close_all(a)))
        }
        "reverse_ack" => {
            let a = sequencer::ReverseAck::decode(payload)?;
            Ok(NodeResponseKind::CountAck(count_ack_from_reverse(a)))
        }
        "tpsl_ack" => {
            let a = sequencer::TpslAck::decode(payload)?;
            Ok(NodeResponseKind::TpslAck(tpsl_ack_from_proto(a)))
        }
        "get_order" => {
            let reply = sequencer::GetOrderReply::decode(payload)?;
            Ok(NodeResponseKind::GetOrder {
                correlation_id: reply.correlation_id,
                order: reply.order.map(|row| Box::new(parse_order_row(row))),
            })
        }
        "node_ready" => Ok(NodeResponseKind::Unknown),
        _ => Ok(NodeResponseKind::Unknown),
    }
}

fn nonzero(code: Option<u32>) -> Option<u32> {
    code.filter(|c| *c != 0)
}

/// A batch ack with a non-zero top-level `error_code` rejected the whole request.
fn reject_whole_batch(
    error_code: Option<u32>,
    reject_text: Option<&str>,
) -> Result<(), GodarkError> {
    match nonzero(error_code) {
        Some(code) => Err(crate::order_error_code::make_order_error_from_code(
            Some(code),
            reject_text,
        )),
        None => Ok(()),
    }
}

fn ack_from_proto(ack: sequencer::AckMessage) -> NodeResponseKind {
    let (success, error_code, order_status) = match ack.ack_outcome {
        Some(o) => {
            // A non-zero error code wins over APPLIED: the command did not apply.
            let error_code = nonzero(o.business_error_code).or(nonzero(o.system_error_code));
            let success =
                o.kind == sequencer::AckOutcomeKind::Applied as i32 && error_code.is_none();
            (
                success,
                error_code,
                o.order_status.map(OrderStatus::from_proto),
            )
        }
        None => (false, None, None),
    };
    NodeResponseKind::Ack {
        sequence: ack.sequence,
        order_id: ack.order_id,
        success,
        error_code,
        reject_text: ack.reject_text,
        correlation_id: ack.correlation_id,
        order_status,
    }
}

pub fn build_order_header_aad(
    account: &[u8],
    symbol_id: u64,
    request_type: &str,
    nonce: u64,
    body_length: u32,
    correlation_id: &[u8],
    conn_id: u64,
) -> Vec<u8> {
    let header = edge::OrderHeader {
        account: account.to_vec(),
        symbol_id,
        request_type: enums::request_type_to_proto(request_type),
        nonce,
        body_length,
        correlation_id: correlation_id.to_vec(),
        conn_id,
    };
    header.encode_to_vec()
}

#[allow(clippy::too_many_arguments)]
pub fn build_response_header_aad(
    account: &[u8],
    message_type: &str,
    body_length: u32,
    nonce: u64,
    fencing_epoch: u64,
    correlation_id: &[u8],
    session_seq: u64,
    conn_id: u64,
) -> Vec<u8> {
    let header = edge::ResponseHeader {
        account: account.to_vec(),
        message_type: enums::response_message_type_to_proto(message_type),
        body_length,
        nonce,
        fencing_epoch,
        correlation_id: correlation_id.to_vec(),
        session_seq,
        conn_id,
    };
    header.encode_to_vec()
}

// ---------------------------------------------------------------------------
// Parsers
// ---------------------------------------------------------------------------

/// Parsed variant from a NodeResponse.
#[derive(Debug)]
pub enum NodeResponseKind {
    Ack {
        sequence: u64,
        order_id: u64,
        success: bool,
        error_code: Option<u32>,
        reject_text: Option<String>,
        correlation_id: Vec<u8>,
        order_status: Option<OrderStatus>,
    },
    Fill {
        trade_id: u64,
        taker_order_id: u64,
        maker_order_id: u64,
        symbol_id: u64,
        timestamp: u64,
        correlation_id: Vec<u8>,
    },
    Signing,
    OpenOrdersSnapshot(OpenOrdersSnapshot),
    PositionsSnapshot(PositionsSnapshot),
    AccountMarginUpdate(AccountSummaryUpdate),
    MassQuoteAck {
        correlation_id: Vec<u8>,
        ack: crate::types::MassQuoteAck,
    },
    BatchCancelAck(crate::types::BatchCancelAck),
    BatchModifyAck(crate::types::BatchModifyAck),
    CountAck(CountAck),
    TpslAck(TpslAck),
    GetOrder {
        correlation_id: Vec<u8>,
        order: Option<Box<OrderRow>>,
    },
    Unknown,
}

impl NodeResponseKind {
    pub(crate) fn body_correlation_id(&self) -> Option<&[u8]> {
        match self {
            Self::Ack { correlation_id, .. }
            | Self::MassQuoteAck { correlation_id, .. }
            | Self::GetOrder { correlation_id, .. } => Some(correlation_id),
            _ => None,
        }
    }
}

/// Body correlation from a raw protobuf decode. This does not call
/// `reject_whole_batch`, so a whole-request reject still names its waiter.
pub(crate) fn peek_body_correlation(data: &[u8], expected: Option<&str>) -> Option<Vec<u8>> {
    let expected = expected.map(|raw| {
        let normalized = raw.trim().replace('-', "_").to_ascii_lowercase();
        if normalized == "account_margin" || normalized == "account_update" {
            "account_margin_update".to_string()
        } else {
            normalized
        }
    });
    let (variant, payload) = resolve_rest_payload(data, expected.as_deref());
    decode_body_correlation(&variant, &payload).or_else(|| {
        expected
            .as_deref()
            .filter(|name| *name != variant)
            .and_then(|name| decode_body_correlation(name, data))
    })
}

fn decode_body_correlation(variant: &str, payload: &[u8]) -> Option<Vec<u8>> {
    match variant {
        "mass_quote_ack" => sequencer::MassQuoteAck::decode(payload)
            .ok()
            .map(|ack| ack.correlation_id),
        "batch_cancel_ack" => sequencer::BatchCancelAck::decode(payload)
            .ok()
            .map(|ack| ack.correlation_id),
        "batch_modify_ack" => sequencer::BatchModifyAck::decode(payload)
            .ok()
            .map(|ack| ack.correlation_id),
        "ack" => sequencer::AckMessage::decode(payload)
            .ok()
            .map(|ack| ack.correlation_id),
        "get_order" => sequencer::GetOrderReply::decode(payload)
            .ok()
            .map(|reply| reply.correlation_id),
        _ => None,
    }
}

pub fn parse_node_response(data: &[u8]) -> Result<NodeResponseKind, GodarkError> {
    parse_node_response_with_expected(data, Some("ack"))
}

/// Decode REST snapshot/ack plaintext using the JSON ``message_type`` hint.
pub fn parse_node_response_with_expected(
    data: &[u8],
    expected: Option<&str>,
) -> Result<NodeResponseKind, GodarkError> {
    let expected = expected.map(|s| {
        let s = s.trim().replace('-', "_").to_ascii_lowercase();
        if s == "account_margin" || s == "account_update" {
            "account_margin_update".to_string()
        } else {
            s
        }
    });
    let (variant, payload) = resolve_rest_payload(data, expected.as_deref());
    let first = decode_node_response_variant(&variant, &payload);
    if first.is_err() {
        if let Some(exp) = expected.as_deref() {
            if exp != variant {
                if let Ok(kind) = decode_node_response_variant(exp, data) {
                    return Ok(kind);
                }
            }
        }
    }
    first
}

const ORDER_NOT_FOUND: u32 = 2003;

/// Decode a private Get Order body. Only an explicit `ORDER_NOT_FOUND` ack is
/// authoritative absence; a missing row is a malformed/ambiguous response.
pub fn parse_get_order_reply(data: &[u8], message_type: &str) -> Result<OrderRow, GodarkError> {
    interpret_get_order(parse_node_response_with_expected(data, Some(message_type))?)
}

pub(crate) fn interpret_get_order(kind: NodeResponseKind) -> Result<OrderRow, GodarkError> {
    match kind {
        NodeResponseKind::GetOrder {
            order: Some(row), ..
        } if row.order_status == OrderStatus::Rejected || row.order_id != "0" => Ok(*row),
        NodeResponseKind::GetOrder { .. } => Err(GodarkError::InvalidInput(
            "malformed Get Order reply: missing venue order".into(),
        )),
        NodeResponseKind::Ack {
            success: false,
            error_code: Some(ORDER_NOT_FOUND),
            ..
        } => Err(GodarkError::NotFound),
        NodeResponseKind::Ack {
            success: false,
            error_code,
            reject_text,
            ..
        } => Err(crate::order_error_code::make_order_error_from_code(
            error_code,
            reject_text.as_deref(),
        )),
        other => Err(GodarkError::Order {
            message: format!("expected get_order, got {other:?}"),
            error_code: None,
            user_message: None,
        }),
    }
}

fn parse_order_row(row: sequencer::OrderRow) -> OrderRow {
    OrderRow {
        order_id: row.order_id.to_string(),
        symbol_id: row.symbol_id,
        side: Side::from_proto(row.side),
        order_type: OrderType::from_proto(row.order_type),
        price: row.price,
        quantity: row.quantity,
        filled_qty: row.filled_qty,
        remaining_qty: row.remaining_qty,
        order_status: OrderStatus::from_proto(row.order_status),
        time_in_force: TimeInForce::from_proto(row.time_in_force),
        leverage: row.leverage,
        timestamp: row.timestamp,
        correlation_id: correlation_id_to_u128(&row.correlation_id),
        expiry_time: row.expiry_time,
        reduce_only: row.reduce_only,
        post_only: row.post_only,
        take_profit: row.take_profit,
        stop_loss: row.stop_loss,
        tpsl_status: row.tpsl_status,
        close_reason: row.close_reason,
        peg_offset_bps: row.peg_offset_bps,
        trigger_price: row.trigger_price,
        avg_fill_price: row.avg_fill_price,
        cancel_reason: row.cancel_reason.and_then(CancelReason::from_proto),
        reject_reason_code: row.reject_reason_code,
        realized_pnl: row.realized_pnl,
        trading_fee: row.trading_fee,
        terminal_timestamp: row.terminal_timestamp,
        client_order_id: row.client_order_id,
        triggered_order_id: row.triggered_order_id.map(|id| id.to_string()),
    }
}

fn tpsl_ack_from_proto(ack: sequencer::TpslAck) -> TpslAck {
    TpslAck {
        parent_order_id: ack.parent_order_id.to_string(),
        take_profit: ack.take_profit,
        stop_loss: ack.stop_loss,
        error_code: ack.error_code,
        reject_text: ack.reject_text,
    }
}

/// Decode a `tpsl_ack` plaintext body.
pub fn parse_tpsl_ack(data: &[u8]) -> Result<TpslAck, GodarkError> {
    match parse_node_response_with_expected(data, Some("tpsl_ack"))? {
        NodeResponseKind::TpslAck(ack) => Ok(ack),
        NodeResponseKind::Ack {
            success: false,
            error_code,
            reject_text,
            ..
        } => Err(crate::order_error_code::make_order_error_from_code(
            error_code,
            reject_text.as_deref(),
        )),
        other => Err(GodarkError::Order {
            message: format!("Expected tpsl_ack, got {other:?}"),
            error_code: None,
            user_message: None,
        }),
    }
}

fn count_ack_from_cancel_all(ack: sequencer::CancelAllAck) -> CountAck {
    CountAck {
        sequence: ack.sequence.to_string(),
        count: ack.cancelled,
        order_ids: ack
            .cancelled_order_ids
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        error_code: ack.error_code,
        reject_text: ack.reject_text,
    }
}

fn count_ack_from_close_all(ack: sequencer::CloseAllAck) -> CountAck {
    CountAck {
        sequence: ack.sequence.to_string(),
        count: ack.closed,
        order_ids: ack
            .close_order_ids
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        error_code: ack.error_code,
        reject_text: ack.reject_text,
    }
}

fn count_ack_from_reverse(ack: sequencer::ReverseAck) -> CountAck {
    CountAck {
        sequence: ack.sequence.to_string(),
        count: ack.reversed,
        order_ids: ack
            .reverse_order_ids
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
        error_code: ack.error_code,
        reject_text: ack.reject_text,
    }
}

/// Decode a `cancel_all_ack` / `close_all_ack` / `reverse_ack` plaintext body.
pub fn parse_count_ack(data: &[u8], expected: &str) -> Result<CountAck, GodarkError> {
    match parse_node_response_with_expected(data, Some(expected))? {
        NodeResponseKind::CountAck(ack) => Ok(ack),
        NodeResponseKind::Ack {
            success: false,
            error_code,
            reject_text,
            ..
        } => Err(crate::order_error_code::make_order_error_from_code(
            error_code,
            reject_text.as_deref(),
        )),
        other => Err(GodarkError::Order {
            message: format!("Expected count ack, got {other:?}"),
            error_code: None,
            user_message: None,
        }),
    }
}

pub fn parse_order_update(data: &[u8]) -> Result<OrderUpdate, GodarkError> {
    let msg = sequencer::OrderUpdateMessage::decode(data)?;
    Ok(OrderUpdate {
        order_id: msg.order_id.to_string(),
        account: account_from_bytes(&msg.account)?,
        symbol_id: msg.symbol_id,
        side: Side::from_proto(msg.side),
        status: OrderStatus::from_proto(msg.order_status),
        update_type: OrderUpdateType::from_proto(msg.message_type),
        price: msg.price,
        quantity: msg.quantity,
        filled_qty: msg.filled_qty,
        remaining_qty: msg.remaining_qty,
        cum_fill: msg.cum_fill,
        cancel_reason: msg.cancel_reason.and_then(CancelReason::from_proto),
        reject_reason: msg.reject_reason_code.map(|c: u32| c.to_string()),
        msg: msg.msg,
        reduce_only: msg.reduce_only,
        post_only: msg.post_only,
        correlation_id: correlation_id_to_u128(&msg.correlation_id),
        timestamp: msg.timestamp,
        avg_fill_price: msg.avg_fill_price,
        trading_fee: msg.trading_fee,
        realized_pnl: msg.realized_pnl,
        triggered_order_id: msg.triggered_order_id.map(|id| id.to_string()),
    })
}

/// Parsed message from sequencer→edge.
///
/// Each variant maps 1:1 to a `oneof inner` arm in
/// `gdx.sequencer.v1.SequencerToEdgeMessage`. The enum is non-exhaustive so
/// future variants added on the sequencer side won't break user `match`
/// statements; current callers should always include a `_` arm.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum EdgeMessage {
    OrderUpdate(OrderUpdate),
    PositionsSnapshot(PositionsSnapshot),
    SystemHealth(SystemHealthUpdate),
    BalanceUpdate(BalanceUpdate),
    FundingRateUpdate(FundingRateUpdate),
    AccountMarginUpdate(AccountSummaryUpdate),
    BalanceAndPosition {
        balance: Option<BalanceUpdate>,
        positions: Option<PositionsSnapshot>,
    },
    LeverageSettings(LeverageSettings),
    /// Recognized proto variant that this SDK build doesn't decode.
    Unknown,
}

fn parse_positions_snapshot_source(value: i32) -> PositionsSnapshotSource {
    match value {
        1 => PositionsSnapshotSource::Initial,
        2 => PositionsSnapshotSource::Periodic,
        3 => PositionsSnapshotSource::Event,
        _ => PositionsSnapshotSource::Unspecified,
    }
}

pub fn parse_open_orders_snapshot(msg: sequencer::OpenOrdersSnapshot) -> OpenOrdersSnapshot {
    OpenOrdersSnapshot {
        rows: msg.rows.into_iter().map(parse_open_order_row).collect(),
        server_timestamp: msg.server_timestamp,
        correlation_id: correlation_id_to_u128(&msg.correlation_id),
    }
}

fn parse_open_order_row(row: sequencer::OpenOrderRow) -> OpenOrderRow {
    OpenOrderRow {
        order_id: row.order_id.to_string(),
        symbol_id: row.symbol_id,
        side: Side::from_proto(row.side),
        order_type: OrderType::from_proto(row.order_type),
        price: row.price,
        quantity: row.quantity,
        filled_qty: row.filled_qty,
        remaining_qty: row.remaining_qty,
        order_status: OrderStatus::from_proto(row.order_status),
        time_in_force: TimeInForce::from_proto(row.time_in_force),
        leverage: row.leverage,
        timestamp: row.timestamp,
        correlation_id: correlation_id_to_u128(&row.correlation_id),
        expiry_time: row.expiry_time,
        reduce_only: row.reduce_only,
        post_only: row.post_only,
        take_profit: row.take_profit,
        stop_loss: row.stop_loss,
    }
}

fn parse_position_row(row: sequencer::PositionRow) -> PositionRow {
    PositionRow {
        symbol_id: row.symbol_id,
        side: Side::from_proto(row.side),
        size: row.size,
        entry_price: row.entry_price,
        leverage: row.leverage,
        mark_price: row.mark_price,
        unrealized_pnl: row.unrealized_pnl,
        notional: row.notional,
        mark_publish_time_sec: row.mark_publish_time_sec,
    }
}

pub fn parse_positions_snapshot(
    msg: sequencer::PositionsSnapshot,
) -> Result<PositionsSnapshot, GodarkError> {
    Ok(PositionsSnapshot {
        account: account_from_bytes(&msg.account)?,
        rows: msg.rows.into_iter().map(parse_position_row).collect(),
        server_timestamp: msg.server_timestamp,
        source: parse_positions_snapshot_source(msg.source),
        correlation_id: msg.correlation_id.as_deref().map(correlation_id_to_u128),
        as_of_tx: msg.as_of_tx,
    })
}

pub fn parse_system_health(msg: health::HealthReport) -> SystemHealthUpdate {
    SystemHealthUpdate {
        component_id: msg.component_id,
        state: msg.state,
        serving: msg.serving,
        cause: msg.cause,
        updated_at_nanos: msg.updated_at_nanos,
        sequence: msg.sequence,
        schema_version: msg.schema_version,
    }
}

pub fn parse_balance_update(
    msg: sequencer::BalanceUpdateMessage,
) -> Result<BalanceUpdate, GodarkError> {
    Ok(BalanceUpdate {
        account: account_from_bytes(&msg.account)?,
        balance_raw: msg.balance_raw,
        timestamp: msg.timestamp,
        balance: msg.balance,
        signed_balance_8dp: msg.signed_balance_8dp,
        free_collateral_8dp: msg.free_collateral_8dp,
    })
}

pub fn parse_funding_rate_update(msg: sequencer::FundingRateUpdateMessage) -> FundingRateUpdate {
    FundingRateUpdate {
        symbol_id: msg.symbol_id,
        funding_rate: msg.funding_rate.clone(),
        timestamp: msg.timestamp,
        last_funding_rate: msg.last_funding_rate.clone(),
    }
}

pub fn parse_funding_rate_snapshot_json(val: &serde_json::Value) -> Vec<FundingRateUpdate> {
    if val.get("type").and_then(|v| v.as_str()) != Some("funding_rate_snapshot") {
        return vec![];
    }
    let Some(rows) = val.get("rows").and_then(|v| v.as_array()) else {
        return vec![];
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let funding_rate = obj
            .get("funding_rate")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if funding_rate.is_empty() {
            continue;
        }
        let symbol_id = obj.get("symbol_id").and_then(|v| v.as_u64()).unwrap_or(0);
        let last_funding_rate = obj
            .get("last_funding_rate")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let timestamp = obj.get("timestamp").and_then(|v| v.as_u64()).unwrap_or(0);
        out.push(FundingRateUpdate {
            symbol_id,
            funding_rate: funding_rate.to_string(),
            timestamp,
            last_funding_rate,
        });
    }
    out
}

pub fn parse_account_margin_update(
    msg: sequencer::AccountSummaryUpdate,
) -> Result<AccountSummaryUpdate, GodarkError> {
    Ok(AccountSummaryUpdate {
        account: account_from_bytes(&msg.account)?,
        server_timestamp: msg.server_timestamp,
        as_of_tx: msg.as_of_tx,
        summary: msg.summary.map(|a| AccountSummary {
            cash_balance: a.cash_balance,
            unrealized_pnl: a.unrealized_pnl,
            equity: a.equity,
            position_margin: a.position_margin,
            order_margin: a.order_margin,
            initial_margin: a.initial_margin,
            maintenance_margin: a.maintenance_margin,
            available: a.available,
            withdrawable: a.withdrawable,
            pending_withdrawals: a.pending_withdrawals,
            realized_pnl: a.realized_pnl,
        }),
    })
}

pub fn parse_leverage_settings(
    msg: sequencer::LeverageSettings,
) -> Result<LeverageSettings, GodarkError> {
    Ok(LeverageSettings {
        settings: msg
            .settings
            .into_iter()
            .map(|row| LeverageSetting {
                symbol_id: row.symbol_id,
                leverage: row.leverage,
            })
            .collect(),
        account: (!msg.account.is_empty())
            .then(|| account_from_bytes(&msg.account))
            .transpose()?,
        server_timestamp: Some(msg.server_timestamp).filter(|ts| *ts != 0),
    })
}

/// Decode an HPKE-decrypted push body.
///
/// Ciphertext plaintext is the **bare** inner sequencer proto selected by the
/// cleartext JSON ``message_type`` — not a `SequencerToEdgeMessage` oneof wrapper.
pub fn parse_sequencer_to_edge_message(
    data: &[u8],
    message_type: &str,
) -> Result<EdgeMessage, GodarkError> {
    let mt = message_type.replace('-', "_");
    match mt.as_str() {
        "order_update" => Ok(EdgeMessage::OrderUpdate(parse_order_update(data)?)),
        "positions_snapshot" => {
            let ps = sequencer::PositionsSnapshot::decode(data)?;
            Ok(EdgeMessage::PositionsSnapshot(parse_positions_snapshot(
                ps,
            )?))
        }
        "system_health" | "health_report" => {
            let h = health::HealthReport::decode(data)?;
            Ok(EdgeMessage::SystemHealth(parse_system_health(h)))
        }
        "balance_update" => {
            let b = sequencer::BalanceUpdateMessage::decode(data)?;
            Ok(EdgeMessage::BalanceUpdate(parse_balance_update(b)?))
        }
        "funding_rate_update" => {
            let f = sequencer::FundingRateUpdateMessage::decode(data)?;
            Ok(EdgeMessage::FundingRateUpdate(parse_funding_rate_update(f)))
        }
        "account_summary_update" | "account_margin_update" | "account_update" => {
            let a = sequencer::AccountSummaryUpdate::decode(data)?;
            Ok(EdgeMessage::AccountMarginUpdate(
                parse_account_margin_update(a)?,
            ))
        }
        "balance_and_position" => {
            let bp = sequencer::BalanceAndPosition::decode(data)?;
            Ok(EdgeMessage::BalanceAndPosition {
                balance: bp.bal_data.map(parse_balance_update).transpose()?,
                positions: bp.pos_data.map(parse_positions_snapshot).transpose()?,
            })
        }
        "tpsl_update"
        | "instrument_update"
        | "order_history_insert"
        | "open_interest_update"
        | "funding_payment" => Ok(EdgeMessage::Unknown),
        "leverage_settings" => {
            let ls = sequencer::LeverageSettings::decode(data)?;
            Ok(EdgeMessage::LeverageSettings(parse_leverage_settings(ls)?))
        }
        _ => Ok(EdgeMessage::Unknown),
    }
}

#[cfg(test)]
mod tests {
    use crate::enums::{CancelReason, OrderStatus, OrderType, OrderUpdateType, Side, TimeInForce};
    use crate::generated::health::v1 as health;
    use crate::generated::sequencer::v1 as sequencer;
    use prost::Message;

    use super::*;

    const TEST_CORR: [u8; 16] = [
        0x55, 0x0e, 0x84, 0x00, 0xe2, 0x9b, 0x41, 0xd4, 0xa7, 0x16, 0x44, 0x66, 0x55, 0x44, 0x00,
        0x00,
    ];
    const TEST_ACCOUNT: [u8; AccountId::LEN] = [0x42; AccountId::LEN];
    const TEST_DECIMALS: InstrumentDecimals = InstrumentDecimals {
        price_decimals: 8,
        quantity_decimals: 8,
    };

    #[test]
    fn batch_modify_ack_whole_request_reject_is_an_error() {
        let ack = sequencer::BatchModifyAck {
            error_code: Some(2011),
            reject_text: Some("Order price too far from oracle".into()),
            ..Default::default()
        };
        let err = parse_batch_modify_ack(&ack.encode_to_vec()).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("oracle") || msg.contains("2011"),
            "unexpected error: {msg}"
        );
    }

    fn ack_with_outcome(
        kind: sequencer::AckOutcomeKind,
        business: Option<u32>,
        system: Option<u32>,
    ) -> Vec<u8> {
        sequencer::AckMessage {
            sequence: 1,
            order_id: 7,
            correlation_id: Vec::new(),
            reject_text: None,
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: kind as i32,
                order_status: None,
                business_error_code: business,
                system_error_code: system,
            }),
            rest_error_code: None,
        }
        .encode_to_vec()
    }

    #[test]
    fn applied_ack_with_error_code_is_not_applied() {
        use sequencer::AckOutcomeKind::Applied;
        let applied_2003 = ack_with_outcome(Applied, Some(ORDER_NOT_FOUND), None);
        assert!(matches!(
            parse_get_order_reply(&applied_2003, "ack"),
            Err(GodarkError::NotFound)
        ));
        assert!(matches!(
            parse_node_response(&applied_2003).unwrap(),
            NodeResponseKind::Ack {
                success: false,
                error_code: Some(ORDER_NOT_FOUND),
                ..
            }
        ));
        assert!(matches!(
            parse_node_response(&ack_with_outcome(Applied, None, Some(5001))).unwrap(),
            NodeResponseKind::Ack {
                success: false,
                error_code: Some(5001),
                ..
            }
        ));
        assert!(matches!(
            parse_node_response(&ack_with_outcome(Applied, Some(0), Some(0))).unwrap(),
            NodeResponseKind::Ack {
                success: true,
                error_code: None,
                ..
            }
        ));
    }

    #[test]
    fn client_order_id_validation() {
        assert!(matches!(
            normalize_client_order_id(Some("   ")),
            Err(GodarkError::InvalidInput(_))
        ));
        assert!(matches!(
            normalize_client_order_id(Some(&"a".repeat(65))),
            Err(GodarkError::InvalidInput(_))
        ));
        for bad in ["bad id", "bad.id", "bad/id", "ünï"] {
            assert!(
                matches!(
                    normalize_client_order_id(Some(bad)),
                    Err(GodarkError::InvalidInput(_))
                ),
                "{bad:?} must be rejected"
            );
        }
        assert_eq!(normalize_client_order_id(None).unwrap(), None);
        assert_eq!(
            normalize_client_order_id(Some("  bot_7-A  "))
                .unwrap()
                .as_deref(),
            Some("bot_7-A")
        );
        let max = "Z9_-".repeat(16);
        assert_eq!(
            normalize_client_order_id(Some(&max)).unwrap().as_deref(),
            Some(max.as_str())
        );
    }

    #[test]
    fn triggered_status_and_child_id_decode() {
        let reply = sequencer::GetOrderReply {
            correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
            order: Some(sequencer::OrderRow {
                order_id: 50,
                symbol_id: 1,
                order_status: OrderStatus::Triggered.to_proto(),
                client_order_id: Some("stop-1".into()),
                triggered_order_id: Some(51),
                ..Default::default()
            }),
        };
        let row = parse_get_order_reply(&reply.encode_to_vec(), "get_order").expect("row");
        assert_eq!(row.order_status, OrderStatus::Triggered);
        assert_eq!(row.triggered_order_id.as_deref(), Some("51"));
        assert_eq!(row.client_order_id.as_deref(), Some("stop-1"));

        let update = sequencer::OrderUpdateMessage {
            order_id: 50,
            account: TEST_ACCOUNT.to_vec(),
            order_status: OrderStatus::Triggered.to_proto(),
            triggered_order_id: Some(51),
            ..Default::default()
        };
        let parsed = parse_order_update(&update.encode_to_vec()).expect("update");
        assert_eq!(parsed.status, OrderStatus::Triggered);
        assert_eq!(parsed.triggered_order_id.as_deref(), Some("51"));

        let untriggered = sequencer::OrderRow {
            order_id: 52,
            ..Default::default()
        };
        let reply = sequencer::GetOrderReply {
            correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
            order: Some(untriggered),
        };
        let row = parse_get_order_reply(&reply.encode_to_vec(), "get_order").expect("row");
        assert!(row.triggered_order_id.is_none());
    }

    #[test]
    fn order_id_zero_is_valid_only_on_a_rejected_row() {
        let reply = |status: OrderStatus| sequencer::GetOrderReply {
            correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
            order: Some(sequencer::OrderRow {
                order_id: 0,
                symbol_id: 1,
                order_status: status.to_proto(),
                reject_reason_code: Some(2011),
                client_order_id: Some("bot-9".into()),
                ..Default::default()
            }),
        };
        let row = parse_get_order_reply(&reply(OrderStatus::Rejected).encode_to_vec(), "get_order")
            .expect("rejected row");
        assert_eq!(row.order_id, "0");
        assert_eq!(row.order_status, OrderStatus::Rejected);
        assert_eq!(row.reject_reason_code, Some(2011));
        assert_eq!(row.client_order_id.as_deref(), Some("bot-9"));

        let err = parse_get_order_reply(&reply(OrderStatus::New).encode_to_vec(), "get_order")
            .expect_err("id 0 on a live row");
        assert!(matches!(err, GodarkError::InvalidInput(_)), "{err:?}");
    }

    #[test]
    fn whole_request_batch_reject_is_an_error_on_both_decode_paths() {
        let mass = sequencer::MassQuoteAck {
            sequence: 7,
            correlation_id: TEST_CORR.to_vec(),
            error_code: Some(2011),
            reject_text: Some("oracle".into()),
            ..Default::default()
        }
        .encode_to_vec();
        let cancel = sequencer::BatchCancelAck {
            sequence: 7,
            correlation_id: TEST_CORR.to_vec(),
            error_code: Some(2011),
            reject_text: Some("oracle".into()),
            ..Default::default()
        }
        .encode_to_vec();
        let modify = sequencer::BatchModifyAck {
            sequence: 7,
            correlation_id: TEST_CORR.to_vec(),
            error_code: Some(2011),
            reject_text: Some("oracle".into()),
            ..Default::default()
        }
        .encode_to_vec();

        for err in [
            parse_mass_quote_ack(&mass).unwrap_err(),
            parse_batch_cancel_ack(&cancel).unwrap_err(),
            parse_batch_modify_ack(&modify).unwrap_err(),
        ] {
            assert!(err.to_string().contains("oracle"), "{err:?}");
        }

        for (bytes, message_type) in [
            (&mass, "mass_quote_ack"),
            (&cancel, "batch_cancel_ack"),
            (&modify, "batch_modify_ack"),
        ] {
            let err = parse_node_response_with_expected(bytes, Some(message_type))
                .expect_err(message_type);
            assert!(
                err.to_string().contains("oracle"),
                "{message_type}: {err:?}"
            );
        }

        let zero = sequencer::BatchCancelAck {
            sequence: 7,
            correlation_id: TEST_CORR.to_vec(),
            error_code: Some(0),
            results: vec![sequencer::BatchCancelLegResult {
                order_id: 1,
                cancelled: true,
                error_code: None,
            }],
            ..Default::default()
        };
        let ack = parse_batch_cancel_ack(&zero.encode_to_vec()).expect("zero code is not a reject");
        assert!(ack.success);
    }

    #[test]
    fn test_build_place_order_roundtrip() {
        let bytes = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Limit,
            Some("10.5"),
            &TEST_ACCOUNT,
            Some("1.25"),
            TimeInForce::Gtc,
            true,
            Some("0.5"),
            Some(999),
            &TEST_CORR,
            PlaceOrderOptions::default(),
            1_234_567_890,
            TEST_DECIMALS,
        )
        .expect("build");
        let place =
            sequencer::PlaceOrderInput::decode(bytes.as_slice()).expect("decode PlaceOrderInput");
        assert_eq!(place.symbol_id, 42);
        let wrapped = sequencer::EdgeSequencerRequest {
            inner: Some(sequencer::edge_sequencer_request::Inner::Place(
                place.clone(),
            )),
        }
        .encode_to_vec();
        if let Ok(misread) = sequencer::PlaceOrderInput::decode(wrapped.as_slice()) {
            assert_ne!(
                misread.symbol_id, 42,
                "wrapped EdgeSequencerRequest must not look like Place with symbol_id=42"
            );
        }
        assert_eq!(place.side, Side::Buy.to_proto());
        assert_eq!(place.order_type, OrderType::Limit.to_proto());
        assert_eq!(place.quantity.as_deref(), Some("10.5"));
        assert_eq!(place.account, TEST_ACCOUNT.as_slice());
        assert_eq!(place.price.as_deref(), Some("1.25"));
        assert_eq!(place.time_in_force, TimeInForce::Gtc.to_proto());
        assert_eq!(place.min_fill_size.as_deref(), Some("0.5"));
        assert_eq!(place.expiry_time, Some(999));
        assert_eq!(
            place.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
    }

    #[test]
    fn test_build_place_order_respects_options() {
        let options = PlaceOrderOptions {
            reduce_only: true,
            post_only: true,
            stp_mode: crate::enums::StpMode::CancelAggressor,
            quote_notional: None,
            peg_offset_bps: None,
            trigger_price: None,
            take_profit_price: None,
            stop_loss_price: None,
            slippage_bps: None,
            client_order_id: None,
        };
        let bytes = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Limit,
            Some("1"),
            &TEST_ACCOUNT,
            Some("100"),
            TimeInForce::Gtc,
            false,
            None,
            None,
            &TEST_CORR,
            options,
            0,
            TEST_DECIMALS,
        )
        .expect("build");
        let place = sequencer::PlaceOrderInput::decode(bytes.as_slice()).expect("decode");
        assert!(place.reduce_only);
        assert!(place.post_only);
        assert_eq!(
            place.stp_mode,
            crate::enums::StpMode::CancelAggressor.to_proto()
        );
        assert!(place.client_order_id.is_none());
    }

    #[test]
    fn client_order_id_is_sealed_in_place_and_get_order_round_trips() {
        let options = PlaceOrderOptions {
            client_order_id: Some("  bot-7  ".into()),
            ..PlaceOrderOptions::default()
        };
        let bytes = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Limit,
            Some("1"),
            &TEST_ACCOUNT,
            Some("100"),
            TimeInForce::Gtc,
            false,
            None,
            None,
            &TEST_CORR,
            options,
            0,
            TEST_DECIMALS,
        )
        .expect("build");
        let place = sequencer::PlaceOrderInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(place.client_order_id.as_deref(), Some("bot-7"));

        let by_client = build_get_order_proto(&TEST_ACCOUNT, 0, Some("bot-7"), &TEST_CORR)
            .expect("get by client");
        let req = sequencer::GetOrderRequest::decode(by_client.as_slice()).expect("decode");
        assert_eq!(req.order_id, 0);
        assert_eq!(req.client_order_id.as_deref(), Some("bot-7"));

        let by_id = build_get_order_proto(&TEST_ACCOUNT, 99, None, &TEST_CORR).expect("get by id");
        let req = sequencer::GetOrderRequest::decode(by_id.as_slice()).expect("decode");
        assert_eq!(req.order_id, 99);
        assert!(req.client_order_id.is_none());
        assert!(build_get_order_proto(&TEST_ACCOUNT, 99, Some("bot-7"), &TEST_CORR).is_err());
        assert!(build_get_order_proto(&TEST_ACCOUNT, 0, None, &TEST_CORR).is_err());

        let reply = sequencer::GetOrderReply {
            correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
            order: Some(sequencer::OrderRow {
                order_id: 99,
                symbol_id: 42,
                side: Side::Sell.to_proto(),
                order_type: OrderType::Limit.to_proto(),
                price: "100".into(),
                quantity: "2".into(),
                filled_qty: "0.5".into(),
                remaining_qty: "1.5".into(),
                order_status: OrderStatus::PartiallyFilled.to_proto(),
                time_in_force: TimeInForce::Gtc.to_proto(),
                leverage: 3,
                timestamp: 7,
                correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
                expiry_time: None,
                reduce_only: true,
                post_only: false,
                take_profit: None,
                stop_loss: None,
                tpsl_status: None,
                close_reason: None,
                peg_offset_bps: None,
                trigger_price: None,
                avg_fill_price: Some("101".into()),
                cancel_reason: None,
                reject_reason_code: None,
                realized_pnl: None,
                trading_fee: Some("0.01".into()),
                terminal_timestamp: None,
                client_order_id: Some("bot-7".into()),
                triggered_order_id: None,
            }),
        };
        let row = parse_get_order_reply(&reply.encode_to_vec(), "get_order").expect("row");
        assert_eq!(row.order_id, "99");
        assert_eq!(row.order_status, OrderStatus::PartiallyFilled);
        assert_eq!(row.quantity, "2");
        assert_eq!(row.filled_qty, "0.5");
        assert_eq!(row.remaining_qty, "1.5");
        assert_eq!(row.client_order_id.as_deref(), Some("bot-7"));
        assert_eq!(row.trading_fee.as_deref(), Some("0.01"));
        assert!(row.reduce_only);

        let missing = sequencer::GetOrderReply {
            correlation_id: Vec::new(),
            order: None,
        };
        assert!(matches!(
            parse_get_order_reply(&missing.encode_to_vec(), "get_order"),
            Err(GodarkError::InvalidInput(_))
        ));

        let ack = sequencer::AckMessage {
            sequence: 1,
            order_id: 0,
            correlation_id: Vec::new(),
            reject_text: Some("nope".into()),
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::SystemFailed as i32,
                order_status: None,
                business_error_code: Some(ORDER_NOT_FOUND),
                system_error_code: None,
            }),
            rest_error_code: None,
        };
        assert!(matches!(
            parse_get_order_reply(&ack.encode_to_vec(), "ack"),
            Err(GodarkError::NotFound)
        ));
    }

    #[test]
    fn test_build_place_order_peg_stop_and_tpsl_fields() {
        let options = PlaceOrderOptions {
            reduce_only: false,
            post_only: false,
            stp_mode: crate::enums::StpMode::Unspecified,
            quote_notional: None,
            peg_offset_bps: Some(12),
            trigger_price: Some("95.5".into()),
            take_profit_price: Some("110".into()),
            stop_loss_price: Some("90".into()),
            slippage_bps: None,
            client_order_id: None,
        };
        let bytes = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Peg,
            Some("1"),
            &TEST_ACCOUNT,
            None,
            TimeInForce::Gtc,
            false,
            None,
            None,
            &TEST_CORR,
            options,
            0,
            TEST_DECIMALS,
        )
        .expect("build");
        let place = sequencer::PlaceOrderInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(place.peg_offset_bps, Some(12));
        assert_eq!(place.trigger_price.as_deref(), Some("95.5"));
        assert_eq!(place.take_profit_price.as_deref(), Some("110"));
        assert_eq!(place.stop_loss_price.as_deref(), Some("90"));
    }

    #[test]
    fn test_build_place_order_slippage_bps() {
        let omit = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            Some("1"),
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            PlaceOrderOptions::default(),
            0,
            TEST_DECIMALS,
        )
        .expect("build");
        let place =
            sequencer::PlaceOrderInput::decode(omit.as_slice()).expect("decode PlaceOrderInput");
        assert_eq!(place.slippage_bps, None);

        let options = PlaceOrderOptions {
            slippage_bps: Some(200),
            client_order_id: None,
            ..Default::default()
        };
        let bytes = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            Some("1"),
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            options,
            0,
            TEST_DECIMALS,
        )
        .expect("build");
        let place =
            sequencer::PlaceOrderInput::decode(bytes.as_slice()).expect("decode PlaceOrderInput");
        assert_eq!(place.slippage_bps, Some(200));
    }

    #[test]
    fn test_build_place_order_quote_notional_is_exclusive_with_quantity() {
        let base = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            Some("1"),
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            PlaceOrderOptions::default(),
            0,
            TEST_DECIMALS,
        )
        .expect("base-sized place");
        let base = sequencer::PlaceOrderInput::decode(base.as_slice()).expect("decode");
        assert_eq!(base.quantity.as_deref(), Some("1"));
        assert_eq!(base.quote_notional, None);

        let options = PlaceOrderOptions {
            quote_notional: Some("250".into()),
            slippage_bps: Some(100),
            client_order_id: None,
            ..Default::default()
        };
        let quote = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            None,
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            options.clone(),
            0,
            TEST_DECIMALS,
        )
        .expect("quote-sized place");
        let quote = sequencer::PlaceOrderInput::decode(quote.as_slice()).expect("decode");
        assert_eq!(quote.quantity, None);
        assert_eq!(quote.quote_notional.as_deref(), Some("250"));
        assert_eq!(quote.slippage_bps, Some(100));

        let both = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            Some("1"),
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            options.clone(),
            0,
            TEST_DECIMALS,
        );
        assert!(both.unwrap_err().to_string().contains("exactly one"));

        let neither = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            None,
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            false,
            None,
            None,
            &TEST_CORR,
            PlaceOrderOptions::default(),
            0,
            TEST_DECIMALS,
        );
        assert!(neither.unwrap_err().to_string().contains("exactly one"));

        let aon_quote = build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Market,
            None,
            &TEST_ACCOUNT,
            None,
            TimeInForce::Ioc,
            true,
            None,
            None,
            &TEST_CORR,
            options,
            0,
            TEST_DECIMALS,
        );
        assert!(aon_quote.unwrap_err().to_string().contains("aon requires"));
    }

    #[test]
    fn test_build_modify_order_new_trigger_price() {
        let bytes = build_modify_order_proto(
            7,
            &TEST_ACCOUNT,
            9,
            None,
            None,
            Some("88.25"),
            &TEST_CORR,
            TEST_DECIMALS,
        )
        .unwrap();
        let modify = sequencer::ModifyOrderInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(modify.new_trigger_price.as_deref(), Some("88.25"));
    }

    #[test]
    fn test_build_place_order_rejects_invalid_decimal_strings() {
        let tight = InstrumentDecimals {
            price_decimals: 1,
            quantity_decimals: 3,
        };
        for (qty, px, label) in [
            (Some("1e2"), Some("100"), "qty exponent"),
            (Some("-1"), Some("100"), "qty negative"),
            (Some("abc"), Some("100"), "qty non-numeric"),
            (Some("0.01"), Some("100.55"), "price over precision"),
            (Some("0.0001"), Some("100"), "qty over precision"),
            (Some(""), Some("100"), "empty qty"),
        ] {
            let err = build_place_order_proto(
                42,
                Side::Buy,
                OrderType::Limit,
                qty,
                &TEST_ACCOUNT,
                px,
                TimeInForce::Gtc,
                false,
                None,
                None,
                &TEST_CORR,
                PlaceOrderOptions::default(),
                0,
                tight,
            )
            .expect_err(label);
            assert!(
                matches!(err, crate::error::GodarkError::Config(_)),
                "{label}: {err}"
            );
        }

        let bad_opts = PlaceOrderOptions {
            quote_notional: Some("1e3".into()),
            trigger_price: Some("-1".into()),
            take_profit_price: Some("NaN".into()),
            stop_loss_price: Some("90.123".into()),
            ..Default::default()
        };
        assert!(build_place_order_proto(
            42,
            Side::Buy,
            OrderType::Limit,
            None,
            &TEST_ACCOUNT,
            Some("100"),
            TimeInForce::Gtc,
            false,
            None,
            None,
            &TEST_CORR,
            bad_opts,
            0,
            tight,
        )
        .is_err());
    }

    #[test]
    fn test_build_modify_mass_quote_tpsl_reject_bad_strings() {
        let d = InstrumentDecimals {
            price_decimals: 1,
            quantity_decimals: 2,
        };
        assert!(build_modify_order_proto(
            1,
            &TEST_ACCOUNT,
            1,
            Some("100.12"),
            None,
            None,
            &TEST_CORR,
            d,
        )
        .is_err());
        assert!(build_modify_order_proto(
            1,
            &TEST_ACCOUNT,
            1,
            None,
            Some("0.001"),
            None,
            &TEST_CORR,
            d,
        )
        .is_err());
        assert!(build_modify_order_proto(
            1,
            &TEST_ACCOUNT,
            1,
            None,
            None,
            Some("1e2"),
            &TEST_CORR,
            d,
        )
        .is_err());
        assert!(build_amend_tpsl_proto(
            &TEST_ACCOUNT,
            1,
            &TEST_CORR,
            Some("bad"),
            None,
            None,
            None,
            d,
        )
        .is_err());
        assert!(build_mass_quote_proto(
            1,
            &TEST_ACCOUNT,
            &[crate::types::MassQuoteLegInput {
                side: Side::Buy,
                price: "1.23".into(),
                quantity: "1".into(),
                cancel_order_id: None,
                time_in_force: None,
                expiry_time: None,
            }],
            &TEST_CORR,
            None,
            d,
        )
        .is_err());
        assert!(build_batch_modify_proto(
            1,
            &TEST_ACCOUNT,
            &[crate::types::BatchModifyLegInput {
                order_id: 1,
                new_price: Some("-5".into()),
                new_quantity: None,
            }],
            &TEST_CORR,
            d,
        )
        .is_err());
    }

    #[test]
    fn test_parse_cancel_all_ack_roundtrip() {
        let ack = sequencer::CancelAllAck {
            node_id: 1,
            sequence: 99,
            correlation_id: vec![],
            error_code: None,
            reject_text: None,
            cancelled: 2,
            cancelled_order_ids: vec![10, 20],
        };
        let wire = wrap_legacy_node_response("cancel_all_ack", &ack.encode_to_vec());
        let parsed = parse_count_ack(&wire, "cancel_all_ack").expect("parse");
        assert_eq!(parsed.sequence, "99");
        assert_eq!(parsed.count, 2);
        assert_eq!(parsed.order_ids, vec!["10".to_string(), "20".to_string()]);
    }

    #[test]
    fn test_parse_cancel_all_ack_direct_hotpath() {
        let ack = sequencer::CancelAllAck {
            node_id: 1,
            sequence: 42,
            correlation_id: vec![9u8; 16],
            error_code: None,
            reject_text: None,
            cancelled: 1,
            cancelled_order_ids: vec![7],
        };
        let wire = ack.encode_to_vec();
        let parsed = parse_count_ack(&wire, "cancel_all_ack").expect("parse direct hotpath");
        assert_eq!(parsed.sequence, "42");
        assert_eq!(parsed.count, 1);
    }

    #[test]
    fn test_parse_count_ack_legacy_rejection_ack() {
        let ack = sequencer::AckMessage {
            sequence: 42,
            order_id: 0,
            correlation_id: vec![9u8; 16],
            reject_text: Some("no open orders".into()),
            rest_error_code: None,
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::SystemFailed as i32,
                business_error_code: Some(1234),
                ..Default::default()
            }),
        };
        let wire = wrap_legacy_node_response("ack", &ack.encode_to_vec());
        let err = parse_count_ack(&wire, "cancel_all_ack").expect_err("rejection");
        assert!(err.to_string().contains("1234") || err.to_string().contains("no open orders"));
    }

    #[test]
    fn test_parse_open_orders_snapshot_direct_not_misidentified_as_ack() {
        let row = sequencer::OpenOrderRow {
            order_id: 1,
            symbol_id: 7,
            side: Side::Buy.to_proto(),
            order_type: OrderType::Limit.to_proto(),
            price: "100".into(),
            quantity: "1".into(),
            filled_qty: "0".into(),
            remaining_qty: "1".into(),
            order_status: OrderStatus::New.to_proto(),
            time_in_force: TimeInForce::Gtc.to_proto(),
            leverage: 1,
            timestamp: 0,
            correlation_id: vec![],
            expiry_time: None,
            reduce_only: false,
            post_only: false,
            take_profit: None,
            stop_loss: None,
            tpsl_status: None,
            close_reason: None,
            peg_offset_bps: None,
            trigger_price: None,
        };
        let snap = sequencer::OpenOrdersSnapshot {
            rows: vec![row],
            server_timestamp: 0,
            correlation_id: vec![],
            decimal_places: 0,
            error_code: None,
            reject_text: None,
        };
        let wire = snap.encode_to_vec();
        match parse_node_response_with_expected(&wire, Some("open_orders_snapshot")).expect("parse")
        {
            NodeResponseKind::OpenOrdersSnapshot(parsed) => assert_eq!(parsed.rows.len(), 1),
            other => panic!("expected OpenOrdersSnapshot, got {other:?}"),
        }
    }

    #[test]
    fn test_build_cancel_all_roundtrip() {
        let bytes = build_cancel_all_proto(Some(7), &TEST_ACCOUNT, &TEST_CORR);
        let cancel_all = sequencer::CancelAllInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(cancel_all.symbol_id, Some(7));
    }

    #[test]
    fn test_build_cancel_order_roundtrip() {
        let bytes = build_cancel_order_proto(10, &TEST_ACCOUNT, 30, &TEST_CORR);
        let cancel = sequencer::CancelOrderInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(cancel.order_id, 10);
        assert_eq!(cancel.symbol_id, 30);
        assert_eq!(
            cancel.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
    }

    #[test]
    fn test_build_modify_order_roundtrip() {
        let bytes = build_modify_order_proto(
            7,
            &TEST_ACCOUNT,
            9,
            Some("2.25"),
            Some("3.5"),
            None,
            &TEST_CORR,
            TEST_DECIMALS,
        )
        .unwrap();
        let modify = sequencer::ModifyOrderInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(modify.order_id, 7);
        assert_eq!(modify.account, TEST_ACCOUNT.as_slice());
        assert_eq!(modify.symbol_id, 9);
        assert_eq!(modify.new_price.as_deref(), Some("2.25"));
        assert_eq!(modify.new_quantity.as_deref(), Some("3.5"));
        assert_eq!(
            modify.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
    }

    fn assert_user_corr(account: &[u8], correlation_id: &[u8]) {
        assert_eq!(account, TEST_ACCOUNT.as_slice());
        assert_eq!(correlation_id, u128::from_be_bytes(TEST_CORR).to_le_bytes());
    }

    #[test]
    fn test_build_get_snapshot_rpcs_roundtrip() {
        let oo = sequencer::GetOpenOrdersRequest::decode(
            build_get_open_orders_proto(&TEST_ACCOUNT, &TEST_CORR).as_slice(),
        )
        .expect("decode");
        assert_user_corr(&oo.account, &oo.correlation_id);
        let pos = sequencer::GetPositionsRequest::decode(
            build_get_positions_proto(&TEST_ACCOUNT, &TEST_CORR).as_slice(),
        )
        .expect("decode");
        assert_user_corr(&pos.account, &pos.correlation_id);
        let acct = sequencer::GetAccountRequest::decode(
            build_get_account_proto(&TEST_ACCOUNT, &TEST_CORR).as_slice(),
        )
        .expect("decode");
        assert_user_corr(&acct.account, &acct.correlation_id);
    }

    #[test]
    fn test_build_update_leverage_roundtrip() {
        let bytes = build_update_leverage_proto(&TEST_ACCOUNT, 42, 5, &TEST_CORR);
        let update = sequencer::UpdateLeverageRequest::decode(bytes.as_slice()).expect("decode");
        assert_eq!(update.account, TEST_ACCOUNT.as_slice());
        assert_eq!(update.symbol_id, 42);
        assert_eq!(update.leverage, 5);
        assert_eq!(
            update.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
    }

    #[test]
    fn test_build_update_leverage_clamped_to_one() {
        let bytes = build_update_leverage_proto(&TEST_ACCOUNT, 1, 0, b"");
        let update = sequencer::UpdateLeverageRequest::decode(bytes.as_slice()).expect("decode");
        assert_eq!(update.leverage, 1);
    }

    #[test]
    fn test_build_mass_quote_proto_roundtrip() {
        let legs = vec![
            crate::types::MassQuoteLegInput {
                side: Side::Buy,
                price: "100.5".into(),
                quantity: "1".into(),
                cancel_order_id: Some(42),
                time_in_force: None,
                expiry_time: None,
            },
            crate::types::MassQuoteLegInput {
                side: Side::Sell,
                price: "200".into(),
                quantity: "2".into(),
                cancel_order_id: None,
                time_in_force: Some(TimeInForce::Gtc),
                expiry_time: None,
            },
        ];
        let bytes =
            build_mass_quote_proto(7, &TEST_ACCOUNT, &legs, &TEST_CORR, None, TEST_DECIMALS)
                .unwrap();
        let mq = sequencer::MassQuoteInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(mq.symbol_id, 7);
        assert_eq!(mq.account, TEST_ACCOUNT.as_slice());
        assert_eq!(
            mq.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
        assert_eq!(mq.legs.len(), 2);
        assert_eq!(mq.legs[0].cancel_order_id, 42);
        assert_eq!(mq.legs[0].price, "100.5");
        // Pure-place leg defaults the cancel target to 0.
        assert_eq!(mq.legs[1].cancel_order_id, 0);
        // Each leg carries a unique 16-byte correlation id.
        assert_eq!(mq.legs[0].correlation_id.len(), 16);
        assert_ne!(mq.legs[0].correlation_id, mq.legs[1].correlation_id);
        // Default encodes post_only=true (sequencer requires the field).
        assert_eq!(mq.post_only, Some(true));
    }

    #[test]
    fn test_build_mass_quote_proto_relaxed_post_only() {
        let legs = vec![crate::types::MassQuoteLegInput {
            side: Side::Buy,
            price: "100".into(),
            quantity: "1".into(),
            cancel_order_id: None,
            time_in_force: None,
            expiry_time: None,
        }];
        let bytes = build_mass_quote_proto(
            1,
            &TEST_ACCOUNT,
            &legs,
            &[0u8; 16],
            Some(false),
            TEST_DECIMALS,
        )
        .unwrap();
        let mq = sequencer::MassQuoteInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(mq.post_only, Some(false));
    }

    #[test]
    fn test_build_batch_cancel_proto_roundtrip() {
        let bytes = build_batch_cancel_proto(9, &TEST_ACCOUNT, &[11, 22, 33], &TEST_CORR);
        let bc = sequencer::BatchCancelInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(bc.symbol_id, 9);
        assert_eq!(bc.account, TEST_ACCOUNT.as_slice());
        assert_eq!(bc.order_ids, vec![11, 22, 33]);
        assert_eq!(
            bc.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
    }

    #[test]
    fn test_build_batch_modify_proto_roundtrip() {
        let legs = vec![
            crate::types::BatchModifyLegInput {
                order_id: 5,
                new_price: Some("101".into()),
                new_quantity: None,
            },
            crate::types::BatchModifyLegInput {
                order_id: 6,
                new_price: None,
                new_quantity: Some("4".into()),
            },
        ];
        let bytes =
            build_batch_modify_proto(9, &TEST_ACCOUNT, &legs, &TEST_CORR, TEST_DECIMALS).unwrap();
        let bm = sequencer::BatchModifyInput::decode(bytes.as_slice()).expect("decode");
        assert_eq!(bm.symbol_id, 9);
        assert_eq!(
            bm.correlation_id,
            u128::from_be_bytes(TEST_CORR).to_le_bytes()
        );
        assert_eq!(bm.legs.len(), 2);
        assert_eq!(bm.legs[0].order_id, 5);
        assert_eq!(bm.legs[0].new_price.as_deref(), Some("101"));
        assert_eq!(bm.legs[0].new_quantity, None);
        assert_eq!(bm.legs[1].new_quantity.as_deref(), Some("4"));
        assert_eq!(bm.legs[0].correlation_id.len(), 16);
    }

    #[test]
    fn test_parse_mass_quote_ack_roundtrip() {
        let ack = sequencer::MassQuoteAck {
            node_id: 1,
            sequence: 99,
            correlation_id: u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec(),
            error_code: None,
            reject_text: None,
            results: vec![
                sequencer::MassQuoteLegResult {
                    leg_index: 0,
                    cancelled_order_id: 42,
                    new_order_id: 77,
                    status: sequencer::MassQuoteLegStatus::Open as i32,
                    error_code: None,
                    fill_count: 0,
                },
                sequencer::MassQuoteLegResult {
                    leg_index: 1,
                    cancelled_order_id: 0,
                    new_order_id: 0,
                    status: sequencer::MassQuoteLegStatus::Failed as i32,
                    error_code: Some(2018),
                    fill_count: 0,
                },
                sequencer::MassQuoteLegResult {
                    leg_index: 2,
                    cancelled_order_id: 0,
                    new_order_id: 88,
                    status: sequencer::MassQuoteLegStatus::Filled as i32,
                    error_code: None,
                    fill_count: 3,
                },
            ],
        };
        let wire = wrap_legacy_node_response("mass_quote_ack", &ack.encode_to_vec());
        let parsed = parse_mass_quote_ack(&wire).expect("parse");
        assert!(!parsed.success);
        assert_eq!(parsed.sequence, "99");
        assert_eq!(parsed.results.len(), 3);
        assert_eq!(parsed.results[0].status, "open");
        assert_eq!(parsed.results[0].cancelled_order_id.as_deref(), Some("42"));
        assert_eq!(parsed.results[0].new_order_id.as_deref(), Some("77"));
        assert_eq!(parsed.results[0].fill_count, 0);
        assert_eq!(parsed.results[1].status, "failed");
        assert_eq!(parsed.results[1].cancelled_order_id, None);
        assert_eq!(parsed.results[1].error_code, Some(2018));
        // Relaxed taker leg surfaces its fill count.
        assert_eq!(parsed.results[2].status, "filled");
        assert_eq!(parsed.results[2].fill_count, 3);
    }

    #[test]
    fn raw_mass_quote_ack_preserves_canonical_le_body_correlation() {
        let correlation_id = u128::from_be_bytes(TEST_CORR).to_le_bytes().to_vec();
        let ack = sequencer::MassQuoteAck {
            node_id: 1,
            sequence: 7,
            correlation_id: correlation_id.clone(),
            error_code: None,
            reject_text: None,
            results: vec![sequencer::MassQuoteLegResult {
                leg_index: 0,
                cancelled_order_id: 0,
                new_order_id: 42,
                status: sequencer::MassQuoteLegStatus::Open as i32,
                error_code: None,
                fill_count: 0,
            }],
        };
        let parsed =
            parse_node_response_with_expected(&ack.encode_to_vec(), Some("MASS_QUOTE_ACK"))
                .expect("raw mass quote ack");
        assert_eq!(
            parsed.body_correlation_id(),
            Some(correlation_id.as_slice())
        );
        assert!(matches!(parsed, NodeResponseKind::MassQuoteAck { .. }));
    }

    #[test]
    fn test_parse_batch_cancel_ack_roundtrip() {
        let ack = sequencer::BatchCancelAck {
            node_id: 1,
            sequence: 5,
            correlation_id: vec![],
            error_code: None,
            reject_text: None,
            results: vec![
                sequencer::BatchCancelLegResult {
                    order_id: 11,
                    cancelled: true,
                    error_code: None,
                },
                sequencer::BatchCancelLegResult {
                    order_id: 22,
                    cancelled: false,
                    error_code: Some(2003),
                },
            ],
        };
        let wire = wrap_legacy_node_response("batch_cancel_ack", &ack.encode_to_vec());
        let parsed = parse_batch_cancel_ack(&wire).expect("parse");
        assert!(!parsed.success);
        assert_eq!(parsed.results[0].order_id, "11");
        assert!(parsed.results[0].cancelled);
        assert!(!parsed.results[1].cancelled);
        assert_eq!(parsed.results[1].error_code, Some(2003));
    }

    #[test]
    fn test_parse_batch_modify_ack_roundtrip() {
        let ack = sequencer::BatchModifyAck {
            node_id: 1,
            sequence: 7,
            correlation_id: vec![],
            error_code: None,
            reject_text: None,
            results: vec![sequencer::BatchModifyLegResult {
                order_id: 5,
                modified: true,
                error_code: None,
            }],
        };
        let wire = wrap_legacy_node_response("batch_modify_ack", &ack.encode_to_vec());
        let parsed = parse_batch_modify_ack(&wire).expect("parse");
        assert!(parsed.success);
        assert_eq!(parsed.sequence, "7");
        assert_eq!(parsed.results[0].order_id, "5");
        assert!(parsed.results[0].modified);
    }

    #[test]
    fn test_build_order_header_aad_deterministic() {
        let a = build_order_header_aad(&TEST_ACCOUNT, 2, "place", 3, 400, b"", 7);
        let b = build_order_header_aad(&TEST_ACCOUNT, 2, "place", 3, 400, b"", 7);
        assert_eq!(a, b);
    }

    #[test]
    fn test_build_response_header_aad_deterministic() {
        let a = build_response_header_aad(&TEST_ACCOUNT, "ack", 100, 11, 12, &TEST_CORR, 42, 7);
        let b = build_response_header_aad(&TEST_ACCOUNT, "ack", 100, 11, 12, &TEST_CORR, 42, 7);
        assert_eq!(a, b);
        let header = edge::ResponseHeader::decode(a.as_slice()).expect("decode");
        assert_eq!(header.correlation_id, TEST_CORR);
        assert_eq!(header.session_seq, 42);
    }

    #[test]
    fn test_parse_node_response_ack() {
        let ack = sequencer::AckMessage {
            sequence: 8,
            order_id: 9,
            correlation_id: vec![1, 2, 3],
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::Applied as i32,
                order_status: Some(OrderStatus::New.to_proto()),
                business_error_code: Some(404),
                system_error_code: None,
            }),
            ..Default::default()
        };
        let bytes = wrap_legacy_node_response("ack", &ack.encode_to_vec());
        match parse_node_response(&bytes).expect("parse") {
            NodeResponseKind::Ack {
                sequence,
                order_id,
                success,
                error_code,
                reject_text,
                correlation_id,
                order_status,
            } => {
                assert_eq!(sequence, 8);
                assert_eq!(order_id, 9);
                assert!(!success);
                assert_eq!(error_code, Some(404));
                assert!(reject_text.is_none());
                assert_eq!(correlation_id, vec![1, 2, 3]);
                assert_eq!(order_status, Some(OrderStatus::New));
            }
            other => panic!("expected Ack, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_node_response_ack_bare_hotpath() {
        let ack = sequencer::AckMessage {
            sequence: 8,
            order_id: 9,
            correlation_id: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::Applied as i32,
                order_status: Some(OrderStatus::New.to_proto()),
                business_error_code: None,
                system_error_code: None,
            }),
            ..Default::default()
        };
        let bytes = ack.encode_to_vec();
        match parse_node_response(&bytes).expect("parse bare AckMessage") {
            NodeResponseKind::Ack {
                sequence,
                order_id,
                success,
                correlation_id,
                ..
            } => {
                assert_eq!(sequence, 8);
                assert_eq!(order_id, 9);
                assert!(success);
                assert_eq!(correlation_id.len(), 16);
            }
            other => panic!("expected Ack, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_node_response_ack_reject_text() {
        let ack = sequencer::AckMessage {
            sequence: 2,
            order_id: 3,
            reject_text: Some("price too far from mark".into()),
            correlation_id: vec![],
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::SystemFailed as i32,
                order_status: None,
                business_error_code: Some(2007),
                system_error_code: None,
            }),
            ..Default::default()
        };
        match parse_node_response(&wrap_legacy_node_response("ack", &ack.encode_to_vec()))
            .expect("parse")
        {
            NodeResponseKind::Ack {
                success,
                error_code,
                reject_text,
                ..
            } => {
                assert!(!success);
                assert_eq!(error_code, Some(2007));
                assert_eq!(reject_text.as_deref(), Some("price too far from mark"));
            }
            other => panic!("expected Ack, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_node_response_fill() {
        let trade = sequencer::TradeMessage {
            trade_id: 100,
            taker_order_id: 200,
            maker_order_id: 300,
            symbol_id: 500,
            price: 0,
            quantity: 0,
            timestamp: 9_999,
            taker_side: Side::Sell.to_proto(),
            correlation_id: vec![1, 2],
            maker_remaining_qty: None,
        };
        let bytes = wrap_legacy_node_response("fill", &trade.encode_to_vec());
        match parse_node_response(&bytes).expect("parse") {
            NodeResponseKind::Fill {
                trade_id,
                taker_order_id,
                maker_order_id,
                symbol_id,
                timestamp,
                correlation_id,
            } => {
                assert_eq!(trade_id, 100);
                assert_eq!(taker_order_id, 200);
                assert_eq!(maker_order_id, 300);
                assert_eq!(symbol_id, 500);
                assert_eq!(timestamp, 9_999);
                assert_eq!(correlation_id, vec![1, 2]);
            }
            other => panic!("expected Fill, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_order_update() {
        let msg = sequencer::OrderUpdateMessage {
            message_type: OrderUpdateType::Cancelled.to_proto(),
            order_id: 4242,
            account: TEST_ACCOUNT.to_vec(),
            symbol_id: 200,
            order_status: OrderStatus::Cancelled.to_proto(),
            price: "1.5".to_string(),
            quantity: "10".to_string(),
            side: Side::Sell.to_proto(),
            filled_qty: "2".to_string(),
            remaining_qty: "8".to_string(),
            cum_fill: "3".to_string(),
            cancel_reason: Some(CancelReason::Expired.to_proto()),
            close_reason: None,
            reject_reason_code: Some(42),
            correlation_id: vec![1, 2, 3, 4],
            timestamp: 1_700_000_000,
            leverage: 1,
            realized_pnl: None,
            order_type: OrderType::Limit.to_proto(),
            msg: None,
            avg_fill_price: None,
            trading_fee: None,
            take_profit: None,
            stop_loss: None,
            tpsl_status: None,
            peg_offset_bps: None,
            trigger_price: None,
            reduce_only: true,
            post_only: false,
            triggered_order_id: None,
        };
        let bytes = msg.encode_to_vec();
        let u = parse_order_update(&bytes).expect("parse");
        assert_eq!(u.order_id, "4242");
        assert_eq!(u.account, AccountId::from_bytes(TEST_ACCOUNT));
        assert_eq!(u.symbol_id, 200);
        assert_eq!(u.side, Side::Sell);
        assert_eq!(u.status, OrderStatus::Cancelled);
        assert_eq!(u.update_type, OrderUpdateType::Cancelled);
        assert_eq!(u.price, "1.5");
        assert_eq!(u.quantity, "10");
        assert_eq!(u.filled_qty, "2");
        assert_eq!(u.remaining_qty, "8");
        assert_eq!(u.cum_fill, "3");
        assert_eq!(u.cancel_reason, Some(CancelReason::Expired));
        assert_eq!(u.reject_reason.as_deref(), Some("42"));
        assert!(u.reduce_only);
        assert!(!u.post_only);
        assert_eq!(u.correlation_id, 0x0403_0201);
        assert_eq!(u.timestamp, 1_700_000_000);
        assert!(u.avg_fill_price.is_none());
        assert!(u.trading_fee.is_none());
        assert!(u.realized_pnl.is_none());
        assert_ne!(u.avg_fill_price.as_deref(), Some(u.price.as_str()));
    }

    #[test]
    fn test_parse_sequencer_to_edge_order_update() {
        let inner = sequencer::OrderUpdateMessage {
            message_type: OrderUpdateType::Open.to_proto(),
            order_id: 1,
            account: TEST_ACCOUNT.to_vec(),
            symbol_id: 3,
            order_status: OrderStatus::New.to_proto(),
            price: "1".to_string(),
            quantity: "2".to_string(),
            side: Side::Buy.to_proto(),
            filled_qty: "0".to_string(),
            remaining_qty: "2".to_string(),
            cum_fill: "0".to_string(),
            cancel_reason: None,
            close_reason: None,
            reject_reason_code: None,
            correlation_id: vec![],
            timestamp: 100,
            leverage: 1,
            realized_pnl: Some("12.50".to_string()),
            order_type: OrderType::Limit.to_proto(),
            msg: None,
            avg_fill_price: Some("68043.125".to_string()),
            trading_fee: Some("-0.125".to_string()),
            take_profit: None,
            stop_loss: None,
            tpsl_status: None,
            peg_offset_bps: None,
            trigger_price: None,
            reduce_only: false,
            post_only: true,
            triggered_order_id: None,
        };
        let bytes = inner.encode_to_vec();
        match parse_sequencer_to_edge_message(&bytes, "order_update").expect("parse") {
            EdgeMessage::OrderUpdate(u) => {
                assert_eq!(u.order_id, "1");
                assert_eq!(u.account, AccountId::from_bytes(TEST_ACCOUNT));
                assert_eq!(u.symbol_id, 3);
                assert_eq!(u.update_type, OrderUpdateType::Open);
                assert_eq!(u.price, "1");
                assert_eq!(u.avg_fill_price.as_deref(), Some("68043.125"));
                assert_eq!(u.trading_fee.as_deref(), Some("-0.125"));
                assert_eq!(u.realized_pnl.as_deref(), Some("12.50"));
            }
            other => panic!("expected OrderUpdate, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_sequencer_to_edge_system_health() {
        let health = health::HealthReport {
            role: 2,
            component_id: "sequencer-1".to_string(),
            state: 4,
            serving: true,
            signals: None,
            cause: String::new(),
            updated_at_nanos: 1,
            sequence: 2,
            schema_version: 1,
        };
        let bytes = health.encode_to_vec();
        match parse_sequencer_to_edge_message(&bytes, "system_health").expect("parse") {
            EdgeMessage::SystemHealth(h) => {
                assert_eq!(h.component_id, "sequencer-1");
                assert_eq!(h.state, 4);
                assert!(h.serving);
                assert_eq!(h.updated_at_nanos, 1);
            }
            other => panic!("expected SystemHealth, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_positions_snapshot_round_trip() {
        let row = sequencer::PositionRow {
            symbol_id: 7,
            side: Side::Buy.to_proto(),
            size: "1.5".to_string(),
            entry_price: "85000".to_string(),
            leverage: 5,
            mark_price: Some("85100".to_string()),
            unrealized_pnl: Some("15000".to_string()),
            notional: Some("12765000".to_string()),
            mark_publish_time_sec: Some(1_700_000_010),
            liquidation_price: None,
            adl_indicator: None,
            position_status: None,
            margin: None,
            mgn_mode: 0,
            mmr: None,
            mgn_ratio: None,
            margin_ratio_bps: None,
            take_profit: None,
            stop_loss: None,
            tpsl_status: None,
            tpsl_parent_order_id: None,
        };
        let snap = sequencer::PositionsSnapshot {
            account: TEST_ACCOUNT.to_vec(),
            rows: vec![row],
            server_timestamp: 1_700_000_001,
            source: 2, // Periodic
            correlation_id: Some(vec![0xde, 0xad, 0xbe, 0xef]),
            as_of_tx: 77,
        };
        match parse_sequencer_to_edge_message(&snap.encode_to_vec(), "positions_snapshot")
            .expect("parse")
        {
            EdgeMessage::PositionsSnapshot(p) => {
                assert_eq!(p.account, AccountId::from_bytes(TEST_ACCOUNT));
                assert_eq!(p.source, PositionsSnapshotSource::Periodic);
                assert_eq!(p.server_timestamp, 1_700_000_001);
                assert_eq!(p.correlation_id, Some(0xefbe_adde));
                assert_eq!(p.as_of_tx, 77);
                assert_eq!(p.rows.len(), 1);
                assert_eq!(p.rows[0].symbol_id, 7);
                assert_eq!(p.rows[0].side, Side::Buy);
                assert_eq!(p.rows[0].leverage, 5);
                assert_eq!(p.rows[0].mark_price.as_deref(), Some("85100"));
            }
            other => panic!("expected PositionsSnapshot, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_balance_update_round_trip() {
        let bal = sequencer::BalanceUpdateMessage {
            account: TEST_ACCOUNT.to_vec(),
            balance_raw: 123_456_789,
            timestamp: 1_700_000_002,
            balance: "123.456789".to_string(),
            signed_balance_8dp: 0,
            free_collateral_8dp: 0,
        };
        match parse_sequencer_to_edge_message(&bal.encode_to_vec(), "balance_update")
            .expect("parse")
        {
            EdgeMessage::BalanceUpdate(b) => {
                assert_eq!(b.account, AccountId::from_bytes(TEST_ACCOUNT));
                assert_eq!(b.balance_raw, 123_456_789);
                assert_eq!(b.timestamp, 1_700_000_002);
            }
            other => panic!("expected BalanceUpdate, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_funding_rate_update_round_trip() {
        let f = sequencer::FundingRateUpdateMessage {
            symbol_id: 1,
            funding_rate: "0.0001".to_string(),
            last_funding_rate: "0.0002".to_string(),
            timestamp: 1_700_000_004,
        };
        match parse_sequencer_to_edge_message(&f.encode_to_vec(), "funding_rate_update")
            .expect("parse")
        {
            EdgeMessage::FundingRateUpdate(u) => {
                assert_eq!(u.symbol_id, 1);
                assert_eq!(u.funding_rate, "0.0001");
                assert_eq!(u.last_funding_rate, "0.0002");
                assert_eq!(u.timestamp, 1_700_000_004);
            }
            other => panic!("expected FundingRateUpdate, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_leverage_settings_roundtrip() {
        let ls = sequencer::LeverageSettings {
            account: TEST_ACCOUNT.to_vec(),
            server_timestamp: 1_700_000_005,
            settings: vec![
                sequencer::LeverageSettingRow {
                    symbol_id: 42,
                    leverage: 5,
                },
                sequencer::LeverageSettingRow {
                    symbol_id: 7,
                    leverage: 10,
                },
            ],
            margin_mode_settings: vec![],
        };
        match parse_sequencer_to_edge_message(&ls.encode_to_vec(), "leverage_settings")
            .expect("parse")
        {
            EdgeMessage::LeverageSettings(settings) => {
                assert_eq!(settings.settings.len(), 2);
                assert_eq!(settings.settings[0].symbol_id, 42);
                assert_eq!(settings.settings[0].leverage, 5);
                assert_eq!(settings.settings[1].symbol_id, 7);
                assert_eq!(settings.server_timestamp, Some(1_700_000_005));
                assert_eq!(settings.account, Some(AccountId::from_bytes(TEST_ACCOUNT)));
            }
            other => panic!("expected LeverageSettings, got {other:?}"),
        }
    }

    #[test]
    fn test_correlation_id_to_u128() {
        // Response/body bodies carry the id as little-endian u128 bytes.
        let raw: [u8; 16] = [
            0x55, 0x0e, 0x84, 0x00, 0xe2, 0x9b, 0x41, 0xd4, 0xa7, 0x16, 0x44, 0x66, 0x55, 0x44,
            0x00, 0x00,
        ];
        assert_eq!(
            super::correlation_id_to_u128(&raw),
            u128::from_le_bytes(raw)
        );
    }

    #[test]
    fn test_correlation_id_body_roundtrip_le() {
        // Builders take raw UUID bytes (big-endian layout) and must emit the
        // canonical little-endian body encoding; decoding it must round-trip.
        let uuid_bytes = TEST_CORR;
        let body = super::correlation_id_body_bytes(&uuid_bytes);
        assert_eq!(body.len(), 16);
        assert_eq!(body, u128::from_be_bytes(uuid_bytes).to_le_bytes());
        assert_eq!(
            super::correlation_id_to_u128(&body),
            u128::from_be_bytes(uuid_bytes)
        );
    }
}
