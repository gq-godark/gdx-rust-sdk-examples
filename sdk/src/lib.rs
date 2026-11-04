//! GoDark DEX Rust SDK — HPKE-encrypted trading over gdx-edge.
//!
//! Protocol source of truth: **gdx-edge** + **gdx-sequencer** (HPKE Base,
//! `TradingWsBinaryFrame`, REST one-shot HPKE).

mod backoff;
mod client;
mod config;
mod decimals;
mod enums;
mod error;
mod generated;
mod heartbeat;
mod history;
mod hpke;
mod instruments;
mod order_error_catalog;
mod order_error_code;
mod order_error_reasons;
mod order_recovery;
mod proto_bridge;
mod rest_client;
mod rest_transport;
mod session;
mod transport;
mod types;
mod wire;
mod ws_admit_error_catalog;
mod ws_admit_error_code;
mod ws_admit_error_reasons;
mod ws_connect;

/// Raw protobuf types (`gdx.common.v1`, `gdx.sequencer.v1`, `gdx.edge.v1`).
pub mod pb {
    pub mod common {
        pub mod v1 {
            pub use crate::generated::common::v1::*;
        }
    }
    pub mod sequencer {
        pub mod v1 {
            pub use crate::generated::sequencer::v1::*;
        }
    }
    pub mod edge {
        pub mod v1 {
            pub use crate::generated::edge::v1::*;
        }
    }
}

/// Helpers for in-repo integration tests (not part of the supported SDK API).
#[doc(hidden)]
pub mod testing {
    pub use crate::hpke::{
        info_for_conn, info_for_rest_request, nonce_from_u64, open_session, SealedSession,
        StaticKeyPair, WIRE_VERSION,
    };
    pub use crate::rest_transport::{sign_request, RestSigner, RestTransport};
    pub use crate::session::CryptoSession;

    pub mod proto_bridge {
        pub use crate::proto_bridge::*;
    }
    pub mod wire {
        pub use crate::wire::*;
    }
}

pub use client::GodarkClient;
pub use config::{
    resolve_private_key, Environment, GodarkConfig, GodarkConfigBuilder, TransportConfig,
};
pub use decimals::{normalize_decimal, InstrumentDecimals};
pub use enums::{
    CancelReason, OrderStatus, OrderType, OrderUpdateType, Side, StpMode, TimeInForce,
};
pub use error::GodarkError;
pub use history::{open_order_history, open_sealed_record, parse_viewing_key, ViewingKey};
pub use hpke::open_base;
pub use order_error_code::{find as find_order_error, OrderErrorEntry, ORDER_ERROR_CODES};
pub use rest_client::{GodarkRestClient, GodarkRestClientBuilder};
pub use types::{
    AccountId, AccountSummary, AccountSummaryUpdate, BatchCancelAck, BatchCancelLegResult,
    BatchModifyAck, BatchModifyLegInput, BatchModifyLegResult, Confirmation, CountAck,
    FundingRateUpdate, LeverageSetting, LeverageSettings, MassQuoteAck, MassQuoteLegInput,
    MassQuoteLegResult, OpenOrderRow, OpenOrdersSnapshot, OrderAck, OrderRow, OrderUpdate,
    PlaceOrderOptions, PositionRow, PositionsSnapshot, PositionsSnapshotSource, ReconnectEvent,
    TpslAck, TpslUpdate,
};
pub use ws_admit_error_code::{
    find as find_ws_admit_error, WsAdmitErrorEntry, WS_ADMIT_ERROR_CODES,
};
