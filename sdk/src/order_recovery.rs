//! Recover a place whose ack never arrived.
//!
//! A timeout or disconnect before a definitive ack is not a reason to submit
//! the place again. When the place carried a `client_order_id`, query private
//! Get Order. An existing row is the place result. A confirmed miss may be
//! retried. A failed query is [`GodarkError::UnknownOutcome`].

use std::collections::HashMap;

use crate::error::GodarkError;
use crate::types::{OrderAck, OrderRow};

/// Header symbol for Get Order. The body selects the order. The header still
/// needs a symbol the edge accepts. Order: the hint (place symbol), the
/// configured default, then the lowest id. The lowest id is sorted. It does
/// not follow `HashMap` iteration order.
pub(crate) fn query_symbol_id(
    symbol_map: &HashMap<String, u64>,
    default_symbol: Option<&str>,
    hint: Option<&str>,
) -> u64 {
    for name in [hint, default_symbol] {
        if let Some(id) = positive_symbol(symbol_map, name) {
            return id;
        }
    }
    symbol_map
        .values()
        .copied()
        .filter(|id| *id > 0)
        .min()
        .unwrap_or(1)
}

fn positive_symbol(symbol_map: &HashMap<String, u64>, name: Option<&str>) -> Option<u64> {
    let name = name.map(str::trim).filter(|name| !name.is_empty())?;
    symbol_map.get(name).copied().filter(|id| *id > 0)
}

/// Transport died or timed out before the sequencer ack was definitive.
pub(crate) fn outcome_is_unconfirmed(err: &GodarkError) -> bool {
    match err {
        GodarkError::Timeout(_) | GodarkError::WebSocket(_) => true,
        GodarkError::Http { status, .. } => matches!(*status, 408 | 500 | 502 | 503 | 504),
        GodarkError::Order {
            error_code: Some(code),
            ..
        } => code == "SYSTEM_UNAVAILABLE",
        GodarkError::Connection(_) => true,
        _ => false,
    }
}

pub(crate) fn ack_from_order_row(row: OrderRow) -> OrderAck {
    OrderAck {
        order_id: row.order_id,
        success: true,
        sequence: String::new(),
        error_code: None,
        error: None,
    }
}

/// Resolve an unconfirmed place. Does not submit another place.
///
/// `query` runs once. A failure after that Get was sent is
/// [`GodarkError::UnknownOutcome`]. This function does not send a second Get.
pub(crate) async fn recover_unconfirmed_place<F, Fut>(
    client_order_id: Option<&str>,
    place_err: GodarkError,
    query: F,
) -> Result<OrderAck, GodarkError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<OrderRow, GodarkError>>,
{
    if !outcome_is_unconfirmed(&place_err) {
        return Err(place_err);
    }
    let Some(coid) = client_order_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(GodarkError::UnknownOutcome(format!(
            "place outcome unknown ({place_err}); no client_order_id to query; do not retry the place"
        )));
    };
    match query().await {
        Ok(row) if row.order_status == crate::enums::OrderStatus::Rejected => Err(
            crate::order_error_code::make_order_error_from_code(row.reject_reason_code, None),
        ),
        Ok(row) => Ok(ack_from_order_row(row)),
        Err(GodarkError::NotFound) => Err(GodarkError::PlaceAbsent(format!(
            "client_order_id {coid} is absent; retry the place with the same client_order_id"
        ))),
        Err(err) => Err(GodarkError::UnknownOutcome(format!(
            "place outcome unknown ({place_err}); get order failed ({err}); do not retry the place"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::{OrderStatus, OrderType, Side, TimeInForce};

    fn row(order_id: &str) -> OrderRow {
        OrderRow {
            order_id: order_id.into(),
            symbol_id: 1,
            side: Side::Buy,
            order_type: OrderType::Limit,
            price: "1".into(),
            quantity: "1".into(),
            filled_qty: "0".into(),
            remaining_qty: "1".into(),
            order_status: OrderStatus::New,
            time_in_force: TimeInForce::Gtc,
            leverage: 1,
            timestamp: 1,
            correlation_id: 2,
            expiry_time: None,
            reduce_only: false,
            post_only: false,
            take_profit: None,
            stop_loss: None,
            tpsl_status: None,
            close_reason: None,
            peg_offset_bps: None,
            trigger_price: None,
            avg_fill_price: None,
            cancel_reason: None,
            reject_reason_code: None,
            realized_pnl: None,
            trading_fee: None,
            terminal_timestamp: None,
            client_order_id: Some("bot-1".into()),
            triggered_order_id: None,
        }
    }

    #[tokio::test]
    async fn found_order_is_returned_and_absent_may_be_retried() {
        let found = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Timeout("ack".into()),
            || async { Ok(row("42")) },
        )
        .await
        .expect("found");
        assert_eq!(found.order_id, "42");
        assert!(found.success);

        let absent = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Connection("reset by peer".into()),
            || async { Err(GodarkError::NotFound) },
        )
        .await
        .expect_err("absent");
        assert!(matches!(absent, GodarkError::PlaceAbsent(_)));
    }

    #[tokio::test]
    async fn query_failure_is_unknown_and_does_not_hide_definitive_rejects() {
        let unknown = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Timeout("ack".into()),
            || async {
                Err(GodarkError::Http {
                    status: 503,
                    body: String::new(),
                    retry_after_ms: None,
                })
            },
        )
        .await
        .expect_err("query failed");
        assert!(
            matches!(unknown, GodarkError::UnknownOutcome(_)),
            "{unknown:?}"
        );

        let no_id = recover_unconfirmed_place(
            None,
            GodarkError::WebSocket(tokio_tungstenite::tungstenite::Error::ConnectionClosed),
            || async { unreachable!("must not query") },
        )
        .await
        .expect_err("no id");
        assert!(matches!(no_id, GodarkError::UnknownOutcome(_)));

        let rejected = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Order {
                message: "no".into(),
                error_code: Some("ORDER_NOT_FOUND".into()),
                user_message: None,
            },
            || async { unreachable!("definitive") },
        )
        .await
        .expect_err("reject");
        assert!(matches!(rejected, GodarkError::Order { .. }));

        assert!(!outcome_is_unconfirmed(&GodarkError::Http {
            status: 400,
            body: "bad".into(),
            retry_after_ms: None,
        }));
        assert!(outcome_is_unconfirmed(&GodarkError::Http {
            status: 408,
            body: String::new(),
            retry_after_ms: None,
        }));

        let mut rejected_row = row("0");
        rejected_row.order_status = OrderStatus::Rejected;
        rejected_row.reject_reason_code = Some(2007);
        let rejected_recovery = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Timeout("ack".into()),
            || async { Ok(rejected_row) },
        )
        .await
        .expect_err("rejected row");
        assert!(
            matches!(
                &rejected_recovery,
                GodarkError::Order { error_code: Some(code), .. }
                    if code == "PRICE_DEVIATION_TOO_LARGE"
            ),
            "{rejected_recovery:?}"
        );
    }

    #[test]
    fn status_classifier_table() {
        let http = |status| GodarkError::Http {
            status,
            body: String::new(),
            retry_after_ms: None,
        };
        for status in [408, 500, 502, 503, 504] {
            assert!(outcome_is_unconfirmed(&http(status)), "{status} is unknown");
        }
        for status in [400, 401, 403, 404, 429, 501, 505] {
            assert!(
                !outcome_is_unconfirmed(&http(status)),
                "{status} is definitive"
            );
        }
        assert!(outcome_is_unconfirmed(&GodarkError::Connection(
            "error sending request: connection refused".into()
        )));
        assert!(outcome_is_unconfirmed(&GodarkError::Timeout("ack".into())));
        assert!(outcome_is_unconfirmed(&GodarkError::WebSocket(
            tokio_tungstenite::tungstenite::Error::ConnectionClosed
        )));
        assert!(!outcome_is_unconfirmed(&GodarkError::InvalidInput(
            "bad".into()
        )));
        assert!(!outcome_is_unconfirmed(&GodarkError::Authentication(
            "REST code=1410 rejected".into()
        )));
    }

    #[tokio::test]
    async fn triggered_row_is_a_placed_order() {
        let mut triggered = row("42");
        triggered.order_status = OrderStatus::Triggered;
        triggered.triggered_order_id = Some("43".into());
        let ack = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Http {
                status: 408,
                body: String::new(),
                retry_after_ms: None,
            },
            || async { Ok(triggered) },
        )
        .await
        .expect("triggered parent is placed");
        assert_eq!(ack.order_id, "42");
        assert!(ack.success);
    }

    #[test]
    fn admission_symbol_is_deterministic_and_uses_hint() {
        let mut map = HashMap::new();
        map.insert("Z".into(), 9);
        map.insert("Y".into(), 4);
        for _ in 0..100 {
            assert_eq!(query_symbol_id(&map, Some("BTC-USDC-PERP"), None), 4);
        }
        map.insert("SOL-USDC-PERP".into(), 5);
        assert_eq!(
            query_symbol_id(&map, Some("BTC-USDC-PERP"), Some("SOL-USDC-PERP")),
            5
        );
        assert_eq!(query_symbol_id(&map, Some("Z"), None), 9);
    }

    #[tokio::test]
    async fn recovery_get_runs_once_and_classifies_place_codes() {
        let mut calls = 0u32;
        let busy =
            recover_unconfirmed_place(Some("bot-1"), GodarkError::Timeout("ack".into()), || {
                calls += 1;
                async {
                    Err(crate::order_error_code::make_order_error_from_code(
                        Some(3011),
                        None,
                    ))
                }
            })
            .await
            .expect_err("sequencer busy");
        assert_eq!(calls, 1, "a sent Get is not repeated");
        assert!(
            matches!(busy, GodarkError::UnknownOutcome(_)),
            "SEQUENCER_BUSY is unknown, not absent: {busy:?}"
        );
        assert!(!matches!(busy, GodarkError::PlaceAbsent(_)));

        let mut rate_calls = 0u32;
        let limited =
            recover_unconfirmed_place(Some("bot-1"), GodarkError::Timeout("ack".into()), || {
                rate_calls += 1;
                async {
                    Err(GodarkError::Http {
                        status: 429,
                        body: "slow".into(),
                        retry_after_ms: Some(3_000),
                    })
                }
            })
            .await
            .expect_err("rate limited get");
        assert_eq!(rate_calls, 1);
        assert!(
            matches!(limited, GodarkError::UnknownOutcome(_)),
            "{limited:?}"
        );
        assert!(!matches!(limited, GodarkError::PlaceAbsent(_)));

        for code in ["CLIENT_ID_LIMIT_EXCEEDED", "4099", "RATE_LIMITED"] {
            let err = recover_unconfirmed_place(
                Some("bot-1"),
                GodarkError::Order {
                    message: "rejected".into(),
                    error_code: Some(code.into()),
                    user_message: None,
                },
                || async { unreachable!("final place code must not query") },
            )
            .await
            .expect_err(code);
            assert!(
                matches!(err, GodarkError::Order { error_code: Some(ref got), .. } if got == code),
                "{code}: {err:?}"
            );
        }

        let system = recover_unconfirmed_place(
            Some("bot-1"),
            GodarkError::Order {
                message: "down".into(),
                error_code: Some("SYSTEM_UNAVAILABLE".into()),
                user_message: None,
            },
            || async { Ok(row("7")) },
        )
        .await
        .expect("system unavailable recovers");
        assert_eq!(system.order_id, "7");
    }
}
