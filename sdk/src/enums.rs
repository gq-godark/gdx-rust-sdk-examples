// Trading enums with protobuf integer conversions. The integers come from
// the generated proto enums, so a renumbered proto changes them on regeneration.

use serde::{Deserialize, Serialize};

use crate::generated::common::v1 as pb;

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
        (match self {
            Self::Unspecified => pb::StpMode::Unspecified,
            Self::CancelResting => pb::StpMode::CancelResting,
            Self::CancelAggressor => pb::StpMode::CancelAggressor,
            Self::CancelBoth => pb::StpMode::CancelBoth,
        }) as i32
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
        match pb::Side::try_from(v) {
            Ok(pb::Side::Buy) => Self::Buy,
            Ok(pb::Side::Sell) => Self::Sell,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        (match self {
            Self::Buy => pb::Side::Buy,
            Self::Sell => pb::Side::Sell,
            Self::Unspecified => pb::Side::Unspecified,
        }) as i32
    }
}

impl OrderType {
    pub fn from_proto(v: i32) -> Self {
        match pb::OrderType::try_from(v) {
            Ok(pb::OrderType::Market) => Self::Market,
            Ok(pb::OrderType::Limit) => Self::Limit,
            Ok(pb::OrderType::Peg) => Self::Peg,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        (match self {
            Self::Market => pb::OrderType::Market,
            Self::Limit => pb::OrderType::Limit,
            Self::Peg => pb::OrderType::Peg,
            Self::Unspecified => pb::OrderType::Unspecified,
        }) as i32
    }
}

impl TimeInForce {
    pub fn from_proto(v: i32) -> Self {
        match pb::TimeInForce::try_from(v) {
            Ok(pb::TimeInForce::Gtc) => Self::Gtc,
            Ok(pb::TimeInForce::Ioc) => Self::Ioc,
            Ok(pb::TimeInForce::Fok) => Self::Fok,
            Ok(pb::TimeInForce::Gtd) => Self::Gtd,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        (match self {
            Self::Gtc => pb::TimeInForce::Gtc,
            Self::Ioc => pb::TimeInForce::Ioc,
            Self::Fok => pb::TimeInForce::Fok,
            Self::Gtd => pb::TimeInForce::Gtd,
            Self::Unspecified => pb::TimeInForce::Unspecified,
        }) as i32
    }
}

impl OrderStatus {
    pub fn from_proto(v: i32) -> Self {
        match pb::OrderStatus::try_from(v) {
            Ok(pb::OrderStatus::New) => Self::New,
            Ok(pb::OrderStatus::PartiallyFilled) => Self::PartiallyFilled,
            Ok(pb::OrderStatus::Filled) => Self::Filled,
            Ok(pb::OrderStatus::Cancelled) => Self::Cancelled,
            Ok(pb::OrderStatus::Rejected) => Self::Rejected,
            _ => Self::Unspecified,
        }
    }

    pub fn to_proto(self) -> i32 {
        (match self {
            Self::New => pb::OrderStatus::New,
            Self::PartiallyFilled => pb::OrderStatus::PartiallyFilled,
            Self::Filled => pb::OrderStatus::Filled,
            Self::Cancelled => pb::OrderStatus::Cancelled,
            Self::Rejected => pb::OrderStatus::Rejected,
            Self::Unspecified => pb::OrderStatus::Unspecified,
        }) as i32
    }
}

const ORDER_UPDATE_TYPES: &[(OrderUpdateType, pb::OrderUpdateType)] = &[
    (OrderUpdateType::Open, pb::OrderUpdateType::Open),
    (OrderUpdateType::Filled, pb::OrderUpdateType::Filled),
    (
        OrderUpdateType::PartiallyFilled,
        pb::OrderUpdateType::PartiallyFilled,
    ),
    (OrderUpdateType::Cancelled, pb::OrderUpdateType::Cancelled),
    (OrderUpdateType::Rejected, pb::OrderUpdateType::Rejected),
    (OrderUpdateType::Modified, pb::OrderUpdateType::Modified),
    (
        OrderUpdateType::CancelRejected,
        pb::OrderUpdateType::CancelRejected,
    ),
    (
        OrderUpdateType::ModifyRejected,
        pb::OrderUpdateType::ModifyRejected,
    ),
    (OrderUpdateType::Ack, pb::OrderUpdateType::Ack),
];

impl OrderUpdateType {
    pub fn from_proto(v: i32) -> Self {
        ORDER_UPDATE_TYPES
            .iter()
            .find(|(_, p)| *p as i32 == v)
            .map_or(Self::Unspecified, |(t, _)| *t)
    }

    pub fn to_proto(self) -> i32 {
        ORDER_UPDATE_TYPES
            .iter()
            .find(|(t, _)| *t == self)
            .map_or(pb::OrderUpdateType::Unspecified as i32, |(_, p)| *p as i32)
    }
}

const CANCEL_REASONS: &[(CancelReason, pb::CancelReason)] = &[
    (CancelReason::UserRequested, pb::CancelReason::UserRequested),
    (CancelReason::IocRemainder, pb::CancelReason::IocRemainder),
    (CancelReason::FokNotFilled, pb::CancelReason::FokNotFilled),
    (CancelReason::Expired, pb::CancelReason::Expired),
    (CancelReason::System, pb::CancelReason::System),
    (CancelReason::Adl, pb::CancelReason::Adl),
    (
        CancelReason::LiquidatedCanceled,
        pb::CancelReason::LiquidatedCanceled,
    ),
    (
        CancelReason::MarginCanceled,
        pb::CancelReason::MarginCanceled,
    ),
    (CancelReason::ReduceOnly, pb::CancelReason::ReduceOnly),
    (
        CancelReason::StpExpireTaker,
        pb::CancelReason::StpExpireTaker,
    ),
    (
        CancelReason::StpCancelResting,
        pb::CancelReason::StpCancelResting,
    ),
    (
        CancelReason::MinFillRemainder,
        pb::CancelReason::MinFillRemainder,
    ),
];

impl CancelReason {
    pub fn from_proto(v: i32) -> Option<Self> {
        CANCEL_REASONS
            .iter()
            .find(|(_, p)| *p as i32 == v)
            .map(|(r, _)| *r)
    }

    pub fn to_proto(self) -> i32 {
        CANCEL_REASONS
            .iter()
            .find(|(r, _)| *r == self)
            .map_or(pb::CancelReason::Unspecified as i32, |(_, p)| *p as i32)
    }
}

const REQUEST_TYPES: &[(&str, pb::RequestType)] = &[
    ("place", pb::RequestType::Place),
    ("cancel", pb::RequestType::Cancel),
    ("modify", pb::RequestType::Modify),
    ("subscribe", pb::RequestType::Subscribe),
    ("get_open_orders", pb::RequestType::GetOpenOrders),
    ("update_leverage", pb::RequestType::UpdateLeverage),
    ("adjust_margin", pb::RequestType::AdjustMargin),
    ("mass_quote", pb::RequestType::MassQuote),
    ("batch_cancel", pb::RequestType::BatchCancel),
    ("batch_modify", pb::RequestType::BatchModify),
    ("cancel_tpsl", pb::RequestType::CancelTpsl),
    ("amend_tpsl", pb::RequestType::AmendTpsl),
    ("get_positions", pb::RequestType::GetPositions),
    ("get_account", pb::RequestType::GetAccount),
    ("cancel_all", pb::RequestType::CancelAll),
    ("close_all", pb::RequestType::CloseAll),
    ("reverse", pb::RequestType::Reverse),
    ("get_order", pb::RequestType::GetOrder),
    ("set_referrer", pb::RequestType::SetReferrer),
];

/// Maps a request type string to its proto integer.
pub(crate) fn request_type_to_proto(s: &str) -> i32 {
    REQUEST_TYPES
        .iter()
        .find(|(name, _)| *name == s)
        .map_or(pb::RequestType::Unspecified as i32, |(_, t)| *t as i32)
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
        | "batch_cancel" | "batch_modify" | "cancel_tpsl" | "amend_tpsl" | "reverse" => {
            Some(Partition::Book)
        }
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

const RESPONSE_MESSAGE_TYPES: &[(&str, pb::ResponseMessageType)] = &[
    ("order_update", pb::ResponseMessageType::OrderUpdate),
    ("ack", pb::ResponseMessageType::Ack),
    (
        "open_orders_snapshot",
        pb::ResponseMessageType::OpenOrdersSnapshot,
    ),
    (
        "positions_snapshot",
        pb::ResponseMessageType::PositionsSnapshot,
    ),
    (
        "account_update",
        pb::ResponseMessageType::AccountSummaryUpdate,
    ),
    ("mass_quote_ack", pb::ResponseMessageType::MassQuoteAck),
    ("batch_cancel_ack", pb::ResponseMessageType::BatchCancelAck),
    ("batch_modify_ack", pb::ResponseMessageType::BatchModifyAck),
    ("tpsl_update", pb::ResponseMessageType::TpslUpdate),
    (
        "leverage_settings",
        pb::ResponseMessageType::LeverageSettings,
    ),
    ("cancel_all_ack", pb::ResponseMessageType::CancelAllAck),
    ("close_all_ack", pb::ResponseMessageType::CloseAllAck),
    ("reverse_ack", pb::ResponseMessageType::ReverseAck),
    ("tpsl_ack", pb::ResponseMessageType::TpslAck),
    ("get_order", pb::ResponseMessageType::GetOrder),
];

/// Maps a response message type string to its proto integer.
pub(crate) fn response_message_type_to_proto(s: &str) -> i32 {
    RESPONSE_MESSAGE_TYPES
        .iter()
        .find(|(name, _)| *name == s)
        .map_or(pb::ResponseMessageType::Unspecified as i32, |(_, t)| {
            *t as i32
        })
}

/// Maps a response message type integer to its name, or `"unknown"`.
pub(crate) fn response_message_type_name(v: i32) -> &'static str {
    RESPONSE_MESSAGE_TYPES
        .iter()
        .find(|(_, t)| *t as i32 == v)
        .map_or("unknown", |(name, _)| name)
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
        let variants = [OrderType::Market, OrderType::Limit, OrderType::Peg];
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
        assert_eq!(request_type_to_proto("get_positions"), 13);
        assert_eq!(request_type_to_proto("get_account"), 14);
        assert_eq!(request_type_to_proto("get_order"), 18);
        assert_eq!(request_type_to_proto("set_referrer"), 19);
        assert_eq!(request_type_to_proto("update_margin_mode"), 0);
        assert_eq!(request_type_to_proto("unknown"), 0);
    }

    #[test]
    fn test_response_message_type_to_proto() {
        // Names must match the wire-side enum
        // (`gdx-core/crates/gdx-wire/src/convert/common.rs`). A regression
        // here causes `aead::Error` decrypts on the affected push type
        // because the SDK's reconstructed AAD diverges from the sequencer's.
        assert_eq!(response_message_type_to_proto("order_update"), 1);
        assert_eq!(response_message_type_to_proto("ack"), 2);
        assert_eq!(response_message_type_to_proto("open_orders_snapshot"), 3);
        assert_eq!(response_message_type_to_proto("positions_snapshot"), 4);
        assert_eq!(response_message_type_to_proto("account_update"), 5);
        assert_eq!(response_message_type_to_proto("cancel_all_ack"), 11);
        assert_eq!(response_message_type_to_proto("close_all_ack"), 12);
        assert_eq!(response_message_type_to_proto("reverse_ack"), 13);
        assert_eq!(response_message_type_to_proto("tpsl_ack"), 14);
        assert_eq!(response_message_type_to_proto("get_order"), 15);
        assert_eq!(response_message_type_to_proto("system_health"), 0);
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
