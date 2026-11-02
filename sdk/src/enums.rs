// Trading enums with protobuf integer conversions.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
    /// A side value this SDK does not know; never sent.
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrderType {
    Market,
    Limit,
    Peg,
    StopMarket,
    StopLimit,
    /// An order type this SDK does not know; never sent.
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TimeInForce {
    Gtc,
    Ioc,
    Fok,
    Gtd,
    /// A time in force this SDK does not know; never sent.
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrderStatus {
    New,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
    /// Stop parent after the child was spawned. Terminal, and a successful place.
    Triggered,
    /// A status this SDK does not know.
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OrderUpdateType {
    Open,
    Filled,
    PartiallyFilled,
    Cancelled,
    Rejected,
    Modified,
    CancelRejected,
    ModifyRejected,
    /// Received and recorded by the sequencer; validation pending, not on the book.
    Ack,
    /// An update type this SDK does not know. It confirms nothing.
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum StpMode {
    #[default]
    Unspecified,
    CancelResting,
    CancelAggressor,
    CancelBoth,
}

impl StpMode {
    pub(crate) fn to_proto(self) -> i32 {
        match self {
            Self::Unspecified => 0,
            Self::CancelResting => 1,
            Self::CancelAggressor => 2,
            Self::CancelBoth => 3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CancelReason {
    UserRequested,
    IocRemainder,
    FokNotFilled,
    Expired,
    System,
    Adl,
    LiquidatedCanceled,
    MarginCanceled,
    ReduceOnly,
    StpExpireTaker,
    StpCancelResting,
    /// The taker's minimum fill size could not be met by the rest of the book.
    MinFillRemainder,
}

// Proto i32 -> enum conversions

impl Side {
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::Buy,
            2 => Self::Sell,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::Buy => 1,
            Self::Sell => 2,
            Self::Unspecified => 0,
        }
    }
}

impl OrderType {
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::Market,
            2 => Self::Limit,
            3 => Self::Peg,
            4 => Self::StopMarket,
            5 => Self::StopLimit,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::Market => 1,
            Self::Limit => 2,
            Self::Peg => 3,
            Self::StopMarket => 4,
            Self::StopLimit => 5,
            Self::Unspecified => 0,
        }
    }
}

impl TimeInForce {
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::Gtc,
            2 => Self::Ioc,
            3 => Self::Fok,
            4 => Self::Gtd,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::Gtc => 1,
            Self::Ioc => 2,
            Self::Fok => 3,
            Self::Gtd => 4,
            Self::Unspecified => 0,
        }
    }
}

impl OrderStatus {
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::New,
            2 => Self::PartiallyFilled,
            3 => Self::Filled,
            4 => Self::Cancelled,
            5 => Self::Rejected,
            6 => Self::Triggered,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::New => 1,
            Self::PartiallyFilled => 2,
            Self::Filled => 3,
            Self::Cancelled => 4,
            Self::Rejected => 5,
            Self::Triggered => 6,
            Self::Unspecified => 0,
        }
    }
}

impl OrderUpdateType {
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::Open,
            2 => Self::Filled,
            3 => Self::PartiallyFilled,
            4 => Self::Cancelled,
            5 => Self::Rejected,
            6 => Self::Modified,
            7 => Self::CancelRejected,
            8 => Self::ModifyRejected,
            9 => Self::Ack,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::Open => 1,
            Self::Filled => 2,
            Self::PartiallyFilled => 3,
            Self::Cancelled => 4,
            Self::Rejected => 5,
            Self::Modified => 6,
            Self::CancelRejected => 7,
            Self::ModifyRejected => 8,
            Self::Ack => 9,
            Self::Unspecified => 0,
        }
    }
}

impl CancelReason {
    pub fn from_proto(v: i32) -> Option<Self> {
        match v {
            1 => Some(Self::UserRequested),
            2 => Some(Self::IocRemainder),
            3 => Some(Self::FokNotFilled),
            4 => Some(Self::Expired),
            5 => Some(Self::System),
            6 => Some(Self::Adl),
            7 => Some(Self::LiquidatedCanceled),
            8 => Some(Self::MarginCanceled),
            9 => Some(Self::ReduceOnly),
            10 => Some(Self::StpExpireTaker),
            11 => Some(Self::StpCancelResting),
            12 => Some(Self::MinFillRemainder),
            _ => None,
        }
    }

    pub fn to_proto(self) -> i32 {
        match self {
            Self::UserRequested => 1,
            Self::IocRemainder => 2,
            Self::FokNotFilled => 3,
            Self::Expired => 4,
            Self::System => 5,
            Self::Adl => 6,
            Self::LiquidatedCanceled => 7,
            Self::MarginCanceled => 8,
            Self::ReduceOnly => 9,
            Self::StpExpireTaker => 10,
            Self::StpCancelResting => 11,
            Self::MinFillRemainder => 12,
        }
    }
}

/// Maps a request type string to its proto integer.
pub(crate) fn request_type_to_proto(s: &str) -> i32 {
    match s {
        "place" => 1,
        "cancel" => 2,
        "modify" => 3,
        "subscribe" => 4,
        "get_open_orders" => 5,
        "update_leverage" => 6,
        "adjust_margin" => 7,
        "mass_quote" => 8,
        "batch_cancel" => 9,
        "batch_modify" => 10,
        "cancel_tpsl" => 11,
        "amend_tpsl" => 12,
        "update_margin_mode" => 13,
        "get_positions" => 14,
        "get_account" => 15,
        "cancel_all" => 16,
        "close_all" => 17,
        "reverse" => 18,
        "get_order" => 19,
        "set_referrer" => 20,
        _ => 0,
    }
}

/// Where core routes a request type (`RequestType::partition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Partition {
    /// One market's book; the header names the market.
    Book,
    /// The account lane; the header names no market.
    Account,
    /// One market's book, or the account lane for every market.
    BookOrAccount,
}

/// The partition core routes `request_type` to, or `None` for an unknown type.
pub fn request_partition(request_type: &str) -> Option<Partition> {
    match request_type {
        "place" | "cancel" | "modify" | "update_leverage" | "adjust_margin" | "mass_quote"
        | "batch_cancel" | "batch_modify" | "cancel_tpsl" | "amend_tpsl" | "update_margin_mode"
        | "reverse" => Some(Partition::Book),
        "cancel_all" | "close_all" => Some(Partition::BookOrAccount),
        "subscribe" | "get_open_orders" | "get_positions" | "get_account" | "get_order"
        | "set_referrer" => Some(Partition::Account),
        _ => None,
    }
}

/// Header `symbol_id` for `request_type`: the market for a book request,
/// `None` for the account lane. Core refuses a header whose key does not fit
/// the request type, so a mismatch is an error here.
pub fn header_symbol_for(
    request_type: &str,
    symbol_id: Option<u64>,
) -> Result<Option<u64>, crate::error::GodarkError> {
    use crate::error::GodarkError::InvalidInput;
    let partition = request_partition(request_type)
        .ok_or_else(|| InvalidInput(format!("unknown request type: {request_type:?}")))?;
    if symbol_id == Some(0) {
        return Err(InvalidInput(format!(
            "{request_type}: symbol id must be positive"
        )));
    }
    match (partition, symbol_id) {
        (Partition::Book, None) => Err(InvalidInput(format!(
            "{request_type} goes to one market's book and must name it"
        ))),
        (Partition::Account, Some(_)) => Err(InvalidInput(format!(
            "{request_type} goes to the account lane and names no market"
        ))),
        _ => Ok(symbol_id),
    }
}

/// Maps a response message type string to its proto integer.
///
/// Source of truth: `gdx.common.v1.ResponseMessageType` in gdx-proto.
pub(crate) fn response_message_type_to_proto(s: &str) -> i32 {
    match s {
        "order_update" => 1,
        "system_health" => 2,
        "ack" => 3,
        "open_orders_snapshot" => 4,
        "positions_snapshot" => 5,
        "balance_and_position" => 6,
        "account_update" => 7,
        "mass_quote_ack" => 8,
        "batch_cancel_ack" => 9,
        "batch_modify_ack" => 10,
        "tpsl_update" => 11,
        "leverage_settings" => 12,
        "cancel_all_ack" => 13,
        "close_all_ack" => 14,
        "reverse_ack" => 15,
        "tpsl_ack" => 16,
        "get_order" => 17,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_side_from_proto_roundtrip() {
        assert_eq!(Side::Buy.to_proto(), 1);
        assert_eq!(Side::from_proto(1), Side::Buy);
        assert_eq!(Side::Sell.to_proto(), 2);
        assert_eq!(Side::from_proto(2), Side::Sell);
    }

    #[test]
    fn test_order_type_from_proto_roundtrip() {
        let variants = [
            OrderType::Market,
            OrderType::Limit,
            OrderType::Peg,
            OrderType::StopMarket,
            OrderType::StopLimit,
        ];
        for v in variants {
            assert_eq!(OrderType::from_proto(v.to_proto()), v);
        }
    }

    #[test]
    fn test_time_in_force_from_proto_roundtrip() {
        let variants = [
            TimeInForce::Gtc,
            TimeInForce::Ioc,
            TimeInForce::Fok,
            TimeInForce::Gtd,
        ];
        for v in variants {
            assert_eq!(TimeInForce::from_proto(v.to_proto()), v);
        }
    }

    #[test]
    fn test_order_status_from_proto_roundtrip() {
        let variants = [
            OrderStatus::New,
            OrderStatus::PartiallyFilled,
            OrderStatus::Filled,
            OrderStatus::Cancelled,
            OrderStatus::Rejected,
            OrderStatus::Triggered,
        ];
        for v in variants {
            assert_eq!(OrderStatus::from_proto(v.to_proto()), v);
        }
    }

    #[test]
    fn test_order_update_type_from_proto_all_variants() {
        let variants = [
            OrderUpdateType::Open,
            OrderUpdateType::Filled,
            OrderUpdateType::PartiallyFilled,
            OrderUpdateType::Cancelled,
            OrderUpdateType::Rejected,
            OrderUpdateType::Modified,
            OrderUpdateType::CancelRejected,
            OrderUpdateType::ModifyRejected,
        ];
        for v in variants {
            assert_eq!(OrderUpdateType::from_proto(v.to_proto()), v);
        }
    }

    #[test]
    fn test_cancel_reason_from_proto_all_variants() {
        let variants = [
            CancelReason::UserRequested,
            CancelReason::IocRemainder,
            CancelReason::FokNotFilled,
            CancelReason::Expired,
            CancelReason::System,
            CancelReason::Adl,
            CancelReason::LiquidatedCanceled,
            CancelReason::MarginCanceled,
            CancelReason::ReduceOnly,
        ];
        for v in variants {
            assert_eq!(CancelReason::from_proto(v.to_proto()), Some(v));
        }
        assert_eq!(CancelReason::from_proto(0), None);
        assert_eq!(CancelReason::from_proto(99), None);
    }

    #[test]
    fn test_unknown_side_is_unspecified_not_buy() {
        assert_eq!(Side::from_proto(99), Side::Unspecified);
        assert_eq!(Side::from_proto(0), Side::Unspecified);
    }

    #[test]
    fn test_unknown_wire_values_are_unspecified_never_guessed() {
        for v in [0, 99] {
            assert_eq!(OrderType::from_proto(v), OrderType::Unspecified);
            assert_eq!(TimeInForce::from_proto(v), TimeInForce::Unspecified);
            assert_eq!(OrderStatus::from_proto(v), OrderStatus::Unspecified);
            assert_eq!(OrderUpdateType::from_proto(v), OrderUpdateType::Unspecified);
        }
    }

    #[test]
    fn test_request_type_to_proto() {
        assert_eq!(request_type_to_proto("place"), 1);
        assert_eq!(request_type_to_proto("cancel"), 2);
        assert_eq!(request_type_to_proto("modify"), 3);
        assert_eq!(request_type_to_proto("get_open_orders"), 5);
        assert_eq!(request_type_to_proto("update_leverage"), 6);
        assert_eq!(request_type_to_proto("get_positions"), 14);
        assert_eq!(request_type_to_proto("get_account"), 15);
        assert_eq!(request_type_to_proto("get_order"), 19);
        assert_eq!(request_type_to_proto("unknown"), 0);
    }

    #[test]
    fn test_response_message_type_to_proto() {
        // Names must match the wire-side enum
        // (`gdx-core/crates/gdx-wire/src/convert/common.rs`). A regression
        // here causes `aead::Error` decrypts on the affected push type
        // because the SDK's reconstructed AAD diverges from the sequencer's.
        assert_eq!(response_message_type_to_proto("order_update"), 1);
        assert_eq!(response_message_type_to_proto("system_health"), 2);
        assert_eq!(response_message_type_to_proto("ack"), 3);
        assert_eq!(response_message_type_to_proto("open_orders_snapshot"), 4);
        assert_eq!(response_message_type_to_proto("positions_snapshot"), 5);
        assert_eq!(response_message_type_to_proto("cancel_all_ack"), 13);
        assert_eq!(response_message_type_to_proto("close_all_ack"), 14);
        assert_eq!(response_message_type_to_proto("reverse_ack"), 15);
        assert_eq!(response_message_type_to_proto("tpsl_ack"), 16);
        assert_eq!(response_message_type_to_proto("get_order"), 17);
        assert_eq!(response_message_type_to_proto("unknown"), 0);
    }

    #[test]
    fn test_enum_serde_roundtrip() {
        let json = serde_json::to_string(&Side::Buy).expect("serialize");
        let back: Side = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, Side::Buy);
    }

    #[test]
    fn test_enum_clone_debug() {
        let s = Side::Buy;
        let c = s;
        assert_eq!(c, s);
        let _ = format!("{:?}", Side::Sell);
    }

    #[test]
    fn test_order_update_type_and_cancel_reason_match_proto() {
        use crate::generated::common::v1 as pb;
        for v in 1..=9 {
            assert_eq!(OrderUpdateType::from_proto(v).to_proto(), v);
        }
        assert_eq!(
            OrderUpdateType::from_proto(pb::OrderUpdateType::Ack as i32),
            OrderUpdateType::Ack
        );
        for v in 1..=12 {
            assert_eq!(
                CancelReason::from_proto(v).map(CancelReason::to_proto),
                Some(v)
            );
        }
        assert_eq!(
            CancelReason::from_proto(pb::CancelReason::MinFillRemainder as i32),
            Some(CancelReason::MinFillRemainder)
        );
    }
}
