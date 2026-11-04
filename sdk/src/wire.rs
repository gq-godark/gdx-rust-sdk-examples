//! Trading WebSocket binary frames (`TradingWsBinaryFrame`).

use prost::Message;

use crate::error::GodarkError;
use crate::generated::edge::v1 as edge;
use crate::hpke::WIRE_VERSION;

pub fn encode_hpke_setup(account: &[u8], conn_id: u64, encapped_key: &[u8]) -> Vec<u8> {
    let frame = edge::TradingWsBinaryFrame {
        subscription_epoch: 0,
        stream_seq: 0,
        body: Some(edge::trading_ws_binary_frame::Body::HpkeSetup(
            edge::HpkeSetup {
                account: account.to_vec(),
                conn_id,
                encapped_key: encapped_key.to_vec(),
            },
        )),
    };
    frame.encode_to_vec()
}

pub fn encode_encrypted_order(req: edge::EncryptedEdgeRequest) -> Vec<u8> {
    let frame = edge::TradingWsBinaryFrame {
        subscription_epoch: 0,
        stream_seq: 0,
        body: Some(edge::trading_ws_binary_frame::Body::EncryptedOrder(req)),
    };
    frame.encode_to_vec()
}

pub fn encrypted_order_request(
    header: edge::RequestHeader,
    encrypted_body: Vec<u8>,
) -> edge::EncryptedEdgeRequest {
    edge::EncryptedEdgeRequest {
        version: WIRE_VERSION,
        header: Some(header),
        encrypted_body,
    }
}

pub enum DecodedBinary {
    EncryptedPush(edge::EncryptedEdgeResponse),
    EncryptedOrder(edge::EncryptedEdgeRequest),
    HpkeSetup(edge::HpkeSetup),
    HpkeSetupReply { conn_id: u64, established: bool },
    Ignored,
}

/// JSON `correlation_id` as core sends it: a decimal string.
pub(crate) fn parse_correlation_text(value: &serde_json::Value) -> Option<u128> {
    value.as_str()?.parse().ok()
}

/// `message_type_id` carries the header's own `i32` so the AAD is rebuilt
/// exactly; `message_type` is only for routing.
pub fn encrypted_push_to_json(
    push: &edge::EncryptedEdgeResponse,
) -> Result<serde_json::Value, GodarkError> {
    let h = push
        .header
        .as_ref()
        .ok_or_else(|| GodarkError::Encryption("encrypted_push without header".into()))?;
    let message_type = crate::enums::response_message_type_name(h.message_type);
    let corr = match h.correlation_id.len() {
        0 => serde_json::Value::Null,
        16 => {
            let mut buf = [0u8; 16];
            buf.copy_from_slice(&h.correlation_id);
            serde_json::Value::String(u128::from_be_bytes(buf).to_string())
        }
        n => {
            return Err(GodarkError::Encryption(format!(
                "encrypted_push correlation_id is {n} bytes, expected 16"
            )))
        }
    };
    Ok(serde_json::json!({
        "type": "encrypted_push",
        "message_type": message_type,
        "message_type_id": h.message_type,
        "encrypted_body": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &push.encrypted_body),
        "nonce": h.nonce,
        "fencing_epoch": h.fencing_epoch,
        "correlation_id": corr,
        "session_seq": h.session_seq,
        "conn_id": h.conn_id,
        "body_length": h.body_length,
    }))
}

pub fn decode_binary_frame(bytes: &[u8]) -> Result<DecodedBinary, GodarkError> {
    let frame = match edge::TradingWsBinaryFrame::decode(bytes) {
        Ok(frame) => frame,
        Err(_) => return Ok(DecodedBinary::Ignored),
    };
    Ok(match frame.body {
        Some(edge::trading_ws_binary_frame::Body::EncryptedPush(push)) => {
            DecodedBinary::EncryptedPush(push)
        }
        Some(edge::trading_ws_binary_frame::Body::HpkeSetupReply(r)) => {
            DecodedBinary::HpkeSetupReply {
                conn_id: r.conn_id,
                established: r.established,
            }
        }
        Some(edge::trading_ws_binary_frame::Body::EncryptedOrder(req)) => {
            DecodedBinary::EncryptedOrder(req)
        }
        Some(edge::trading_ws_binary_frame::Body::HpkeSetup(setup)) => {
            DecodedBinary::HpkeSetup(setup)
        }
        _ => DecodedBinary::Ignored,
    })
}

pub fn encode_hpke_setup_reply(conn_id: u64, established: bool) -> Vec<u8> {
    let frame = edge::TradingWsBinaryFrame {
        subscription_epoch: 0,
        stream_seq: 0,
        body: Some(edge::trading_ws_binary_frame::Body::HpkeSetupReply(
            edge::HpkeSetupReply {
                conn_id,
                established,
            },
        )),
    };
    frame.encode_to_vec()
}

pub fn encode_encrypted_push(resp: edge::EncryptedEdgeResponse) -> Vec<u8> {
    let frame = edge::TradingWsBinaryFrame {
        subscription_epoch: 0,
        stream_seq: 0,
        body: Some(edge::trading_ws_binary_frame::Body::EncryptedPush(resp)),
    };
    frame.encode_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generated::edge::v1 as edge;

    use crate::generated::common::v1::ResponseMessageType;

    fn push(message_type: i32, correlation_id: Vec<u8>) -> edge::EncryptedEdgeResponse {
        edge::EncryptedEdgeResponse {
            version: WIRE_VERSION,
            header: Some(edge::ResponseHeader {
                message_type,
                correlation_id,
                ..Default::default()
            }),
            encrypted_body: vec![1, 2, 3],
        }
    }

    #[test]
    fn encrypted_push_keeps_the_header_message_type_int() {
        let unknown = 9_999;
        let json = encrypted_push_to_json(&push(unknown, vec![])).expect("json");
        assert_eq!(json["message_type_id"], unknown);
        assert_eq!(json["message_type"], "unknown");
        let ty = ResponseMessageType::GetOrder as i32;
        let json = encrypted_push_to_json(&push(ty, vec![])).expect("json");
        assert_eq!(json["message_type_id"], ty);
        assert_eq!(json["message_type"], "get_order");
    }

    #[test]
    fn encrypted_push_correlation_is_16_bytes_or_refused() {
        let corr = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10_u128;
        let json = encrypted_push_to_json(&push(1, corr.to_be_bytes().to_vec())).expect("json");
        assert_eq!(json["correlation_id"], corr.to_string());
        assert!(json["correlation_id"].as_str().is_some());
        for bad in [vec![1u8; 8], vec![1u8; 15], vec![1u8; 17]] {
            assert!(encrypted_push_to_json(&push(1, bad)).is_err());
        }
    }

    #[test]
    fn json_correlation_is_decimal_text_only() {
        assert_eq!(parse_correlation_text(&serde_json::json!("42")), Some(42));
        for bad in [
            serde_json::json!(42),
            serde_json::json!("0x2a"),
            serde_json::json!("0000000000000000000000000000002a"),
            serde_json::json!("00000000-0000-0000-0000-00000000002a"),
        ] {
            assert_eq!(parse_correlation_text(&bad), None, "{bad}");
        }
    }
}
