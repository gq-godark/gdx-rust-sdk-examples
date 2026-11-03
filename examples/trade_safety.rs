//! Checks shared by the trader samples.
//! After cancel, the sample's own order id must be absent.

pub fn assert_order_absent(open_ids: &[String], own_id: &str) -> Result<(), String> {
    if open_ids.iter().any(|id| id == own_id) {
        return Err(format!("order still open: {own_id}"));
    }
    Ok(())
}
