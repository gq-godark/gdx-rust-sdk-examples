//! Sealed order history. The edge returns base64 `SealedRecord` envelopes; the
//! viewing private key stays with the caller. Layout matches the sequencer
//! (`gdx-record/v1`).

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use bech32::primitives::decode::CheckedHrpstring;
use bech32::Bech32m;
use prost::Message;
use zeroize::Zeroizing;

use crate::error::GodarkError;
use crate::generated::sequencer::v1::{OrderHistoryRow, RecipientKind, SealedRecord};
use crate::hpke::open_base;

const RECORD_DOMAIN: &[u8] = b"gdx-record/v1\0";
const VIEWING_KEY_HRP: &str = "gdxview";
const VIEWING_KEY_FORMAT: u8 = 1;
const VIEWING_KEY_BYTES: usize = 1 + 32 + 4 + 32;

/// A viewing key exported from the web app (Settings, Encryption). It opens
/// every record sealed to `key_version` and cannot trade.
#[derive(Clone)]
pub struct ViewingKey {
    pub account: [u8; 32],
    pub key_version: u32,
    pub private_key: Zeroizing<[u8; 32]>,
}

impl std::fmt::Debug for ViewingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ViewingKey")
            .field("account", &hex::encode(self.account))
            .field("key_version", &self.key_version)
            .finish_non_exhaustive()
    }
}

/// Parse the `gdxview1...` text: format | account | key_version (u32 BE) |
/// private key.
pub fn parse_viewing_key(text: &str) -> Result<ViewingKey, GodarkError> {
    let bad = || GodarkError::InvalidInput("not a GoDark viewing key".into());
    let checked = CheckedHrpstring::new::<Bech32m>(text.trim()).map_err(|_| bad())?;
    checked.validate_segwit_padding().map_err(|_| bad())?;
    if checked.hrp().to_lowercase() != VIEWING_KEY_HRP {
        return Err(bad());
    }
    let payload = Zeroizing::new(checked.byte_iter().collect::<Vec<u8>>());
    if payload.len() != VIEWING_KEY_BYTES || payload[0] != VIEWING_KEY_FORMAT {
        return Err(bad());
    }
    let mut account = [0u8; 32];
    account.copy_from_slice(&payload[1..33]);
    let mut private_key = Zeroizing::new([0u8; 32]);
    private_key.copy_from_slice(&payload[37..]);
    Ok(ViewingKey {
        account,
        key_version: u32::from_be_bytes(payload[33..37].try_into().map_err(|_| bad())?),
        private_key,
    })
}

/// Plaintext inside one `SealedRecord`. `private_key` is the 32-byte viewing key.
pub fn open_sealed_record(envelope: &[u8], private_key: &[u8]) -> Result<Vec<u8>, GodarkError> {
    let record = SealedRecord::decode(envelope)?;
    if record.account.len() != 32 {
        return Err(GodarkError::InvalidInput(
            "record account must be 32 bytes".into(),
        ));
    }
    let recipient = record
        .recipients
        .iter()
        .find(|r| r.kind == RecipientKind::User as i32)
        .ok_or_else(|| GodarkError::InvalidInput("record has no key for this account".into()))?;

    let mut aad = Vec::with_capacity(RECORD_DOMAIN.len() + 48);
    aad.extend_from_slice(RECORD_DOMAIN);
    aad.extend_from_slice(&record.account);
    aad.extend_from_slice(&(record.kind as u32).to_be_bytes());
    aad.extend_from_slice(&record.log_offset.to_be_bytes());
    aad.extend_from_slice(&record.key_version.to_be_bytes());
    let mut info = Vec::with_capacity(RECORD_DOMAIN.len() + 36);
    info.extend_from_slice(RECORD_DOMAIN);
    info.extend_from_slice(&record.account);
    info.extend_from_slice(&(RecipientKind::User as u32).to_be_bytes());

    let content_key = Zeroizing::new(open_base(
        private_key,
        &recipient.encapped_key,
        &info,
        &recipient.wrapped_key,
        &aad,
    )?);
    if content_key.len() != 32 || record.nonce.len() != 12 {
        return Err(GodarkError::Encryption(
            "sealed record key or nonce has the wrong length".into(),
        ));
    }
    Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&content_key))
        .decrypt(
            Nonce::from_slice(&record.nonce),
            Payload {
                msg: &record.ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| GodarkError::Encryption("sealed record does not open".into()))
}

/// Open one order history envelope into its row.
pub fn open_order_history(
    envelope: &[u8],
    private_key: &[u8],
) -> Result<OrderHistoryRow, GodarkError> {
    Ok(OrderHistoryRow::decode(
        open_sealed_record(envelope, private_key)?.as_slice(),
    )?)
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;

    fn golden() -> serde_json::Value {
        serde_json::from_str(include_str!("../tests/golden/sealed_history.json")).unwrap()
    }

    #[test]
    fn web_viewing_key_opens_the_golden_record() {
        let g = golden();
        let key = crate::parse_viewing_key(g["viewing_key"].as_str().unwrap()).unwrap();
        assert_eq!(hex::encode(key.account), g["account_hex"]);
        assert_eq!(u64::from(key.key_version), g["key_version"]);
        assert_eq!(hex::encode(*key.private_key), g["private_key_hex"]);

        let record = base64::engine::general_purpose::STANDARD
            .decode(g["record_b64"].as_str().unwrap())
            .unwrap();
        let row = crate::open_order_history(&record, &*key.private_key).unwrap();
        let w = &g["row"];
        assert_eq!(row.order_id, w["order_id"]);
        assert_eq!(row.symbol_id, w["symbol_id"]);
        assert_eq!(row.price, w["price"]);
        assert_eq!(row.quantity, w["quantity"]);
        assert_eq!(row.filled_qty, w["filled_qty"]);
        assert_eq!(u64::from(row.leverage), w["leverage"]);
        assert_eq!(row.trading_fee.as_deref(), w["trading_fee"].as_str());
        assert_eq!(row.post_only, w["post_only"]);

        assert!(crate::open_order_history(&record, &[3u8; 32]).is_err());
    }

    #[test]
    fn viewing_key_refuses_other_strings() {
        let g = golden();
        let text = g["viewing_key"].as_str().unwrap();
        let swap = if text.ends_with('q') { 'p' } else { 'q' };
        let changed = format!("{}{}", &text[..text.len() - 1], swap);
        for bad in [
            changed.as_str(),
            "a1lqfn3a",
            "abcdef1l7aum6echk45nj3s0wdvt2fg8x9yrzpqzd3ryx",
            "a12uel5l",
        ] {
            assert!(crate::parse_viewing_key(bad).is_err(), "{bad}");
        }
    }
}
