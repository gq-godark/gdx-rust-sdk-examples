//! `GodarkClient` — WebSocket trading client.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde_json::Value;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::config::{self, GodarkConfig, GodarkConfigBuilder};
use crate::enums::{CancelReason, OrderStatus, OrderType, OrderUpdateType, Side, TimeInForce};
use crate::error::GodarkError;
use crate::generated::edge::v1 as edge;
use crate::hpke::parse_pinned_static_public_key;
use crate::order_recovery;
use crate::proto_bridge::{self, EdgeMessage};
use crate::session::CryptoSession;
use crate::transport::{EdgeTransport, TransportEvent};
use crate::types::{
    AccountId, AccountMarginUpdate, AccountSummary, AccountSummaryUpdate, BalanceUpdate,
    Confirmation, FundingRateUpdate, LeverageSettings, OpenOrderRow, OpenOrdersSnapshot, OrderAck,
    OrderRow, OrderUpdate, PositionsSnapshot, ReconnectEvent, SystemHealthUpdate,
};
use crate::wire;

const HPKE_SETUP_TIMEOUT: Duration = Duration::from_secs(10);
fn reconnect_backoff_delay(attempt: u32, retry_after: Duration) -> Duration {
    crate::backoff::reconnect_delay(attempt, retry_after, crate::backoff::random_u64())
}
struct PlaceOutcomeWaiter {
    token: u64,
    order_id: Option<String>,
    sender: Option<oneshot::Sender<Result<OrderUpdate, GodarkError>>>,
}

#[derive(Default)]
struct PlaceOutcomeState {
    next_token: u64,
    waiters: Vec<PlaceOutcomeWaiter>,
    recent: VecDeque<OrderUpdate>,
}

/// Removes an encrypted-command waiter when its caller returns or is dropped.
struct AckWaiterGuard<'a> {
    waiters: &'a Mutex<HashMap<u128, oneshot::Sender<Value>>>,
    key: u128,
}

impl Drop for AckWaiterGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut waiters) = self.waiters.lock() {
            waiters.remove(&self.key);
        }
    }
}

/// Removes a place-outcome waiter when its caller returns or is dropped.
struct PlaceWaiterGuard<'a> {
    state: &'a Mutex<PlaceOutcomeState>,
    token: u64,
}

impl Drop for PlaceWaiterGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.waiters.retain(|waiter| waiter.token != self.token);
        }
    }
}

pub struct GodarkClient {
    config: GodarkConfig,
    transport: Arc<AsyncMutex<EdgeTransport>>,
    session: Arc<Mutex<CryptoSession>>,
    account: Arc<Mutex<Option<AccountId>>>,
    connected: Arc<AtomicBool>,
    desired_channels: Arc<Mutex<HashSet<String>>>,
    order_tx: mpsc::Sender<OrderUpdate>,
    order_rx: Option<mpsc::Receiver<OrderUpdate>>,
    positions_snapshot_tx: mpsc::Sender<PositionsSnapshot>,
    positions_snapshot_rx: Option<mpsc::Receiver<PositionsSnapshot>>,
    open_orders_snapshot_tx: mpsc::Sender<OpenOrdersSnapshot>,
    open_orders_snapshot_rx: Option<mpsc::Receiver<OpenOrdersSnapshot>>,
    system_health_tx: mpsc::Sender<SystemHealthUpdate>,
    system_health_rx: Option<mpsc::Receiver<SystemHealthUpdate>>,
    balance_tx: mpsc::Sender<BalanceUpdate>,
    balance_rx: Option<mpsc::Receiver<BalanceUpdate>>,
    funding_rate_tx: mpsc::Sender<FundingRateUpdate>,
    funding_rate_rx: Option<mpsc::Receiver<FundingRateUpdate>>,
    account_margin_tx: mpsc::Sender<AccountMarginUpdate>,
    account_margin_rx: Option<mpsc::Receiver<AccountMarginUpdate>>,
    leverage_settings_tx: mpsc::Sender<LeverageSettings>,
    leverage_settings_rx: Option<mpsc::Receiver<LeverageSettings>>,
    error_tx: mpsc::Sender<GodarkError>,
    error_rx: Option<mpsc::Receiver<GodarkError>>,
    event_handle: Option<JoinHandle<()>>,
    reconnect_attempts: Arc<AtomicU32>,
    /// Floor for the next reconnect or login delay, in milliseconds. A place
    /// does not read this. Login stores `retry_after_ms` from a failed login.
    login_retry_after_ms: Arc<AtomicU64>,
    intentional_close: Arc<AtomicBool>,
    reconnect_tx: mpsc::Sender<ReconnectEvent>,
    reconnect_rx: Option<mpsc::Receiver<ReconnectEvent>>,
    place_outcomes: Arc<Mutex<PlaceOutcomeState>>,
    /// Correlation-keyed waiters for encrypted command acks (web parity).
    encrypted_ack_waiters: Arc<Mutex<HashMap<u128, oneshot::Sender<Value>>>>,
    /// Serializes HPKE encrypt + WS send so ciphertext nonces hit the wire
    /// in order under concurrent place/cancel/modify.
    encrypted_send_lock: Arc<AsyncMutex<()>>,
    /// Legacy opaque login token, when used. Unset for API-key login.
    access_token: Arc<Mutex<Option<String>>>,
}

impl GodarkClient {
    pub fn builder() -> GodarkConfigBuilder {
        GodarkConfigBuilder::new()
    }

    pub fn new(config: GodarkConfig) -> Self {
        let ws_url = config::ws_url(&config.base_url);
        let (order_tx, order_rx) = mpsc::channel(256);
        let (positions_snapshot_tx, positions_snapshot_rx) = mpsc::channel(64);
        let (open_orders_snapshot_tx, open_orders_snapshot_rx) = mpsc::channel(64);
        let (system_health_tx, system_health_rx) = mpsc::channel(64);
        let (balance_tx, balance_rx) = mpsc::channel(64);
        let (funding_rate_tx, funding_rate_rx) = mpsc::channel(64);
        let (account_margin_tx, account_margin_rx) = mpsc::channel(64);
        let (leverage_settings_tx, leverage_settings_rx) = mpsc::channel(64);
        let (error_tx, error_rx) = mpsc::channel(256);
        let (reconnect_tx, reconnect_rx) = mpsc::channel(256);
        Self {
            transport: Arc::new(AsyncMutex::new(EdgeTransport::new(
                &ws_url,
                config.transport.clone(),
            ))),
            session: Arc::new(Mutex::new(CryptoSession::new())),
            account: Arc::new(Mutex::new(None)),
            connected: Arc::new(AtomicBool::new(false)),
            desired_channels: Arc::new(Mutex::new(HashSet::new())),
            order_tx,
            order_rx: Some(order_rx),
            positions_snapshot_tx,
            positions_snapshot_rx: Some(positions_snapshot_rx),
            open_orders_snapshot_tx,
            open_orders_snapshot_rx: Some(open_orders_snapshot_rx),
            system_health_tx,
            system_health_rx: Some(system_health_rx),
            balance_tx,
            balance_rx: Some(balance_rx),
            funding_rate_tx,
            funding_rate_rx: Some(funding_rate_rx),
            account_margin_tx,
            account_margin_rx: Some(account_margin_rx),
            leverage_settings_tx,
            leverage_settings_rx: Some(leverage_settings_rx),
            error_tx,
            error_rx: Some(error_rx),
            event_handle: None,
            reconnect_attempts: Arc::new(AtomicU32::new(0)),
            login_retry_after_ms: Arc::new(AtomicU64::new(0)),
            intentional_close: Arc::new(AtomicBool::new(false)),
            reconnect_tx,
            reconnect_rx: Some(reconnect_rx),
            place_outcomes: Arc::new(Mutex::new(PlaceOutcomeState::default())),
            encrypted_ack_waiters: Arc::new(Mutex::new(HashMap::new())),
            encrypted_send_lock: Arc::new(AsyncMutex::new(())),
            access_token: Arc::new(Mutex::new(None)),
            config,
        }
    }

    pub fn account(&self) -> Option<AccountId> {
        self.account.lock().ok().and_then(|guard| *guard)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn take_order_receiver(&mut self) -> Option<mpsc::Receiver<OrderUpdate>> {
        self.order_rx.take()
    }

    /// Receive full per-user [`PositionsSnapshot`] batches (initial / periodic /
    /// event-triggered) from the sequencer.
    pub fn take_positions_snapshot_receiver(
        &mut self,
    ) -> Option<mpsc::Receiver<PositionsSnapshot>> {
        self.positions_snapshot_rx.take()
    }

    /// Receive full working-order snapshots (`open_orders_snapshot`).
    ///
    /// Delivered on `orders` subscribe (cleartext hydrate) and on later encrypted
    /// pushes of the same message type. Latest snapshot replaces the previous one
    /// on the caller side.
    pub fn take_open_orders_snapshot_receiver(
        &mut self,
    ) -> Option<mpsc::Receiver<OpenOrdersSnapshot>> {
        self.open_orders_snapshot_rx.take()
    }

    /// Receive sequencer / MPC node health pulses.
    pub fn take_system_health_receiver(&mut self) -> Option<mpsc::Receiver<SystemHealthUpdate>> {
        self.system_health_rx.take()
    }

    /// Receive sequencer trading-collateral updates.
    pub fn take_balance_receiver(&mut self) -> Option<mpsc::Receiver<BalanceUpdate>> {
        self.balance_rx.take()
    }

    /// Receive per-symbol funding rate ticks.
    pub fn take_funding_rate_receiver(&mut self) -> Option<mpsc::Receiver<FundingRateUpdate>> {
        self.funding_rate_rx.take()
    }

    /// Receive account-level margin summaries.
    pub fn take_account_margin_receiver(&mut self) -> Option<mpsc::Receiver<AccountMarginUpdate>> {
        self.account_margin_rx.take()
    }

    /// Per-symbol leverage settings pushed on positions subscribe and after
    /// `update_leverage`.
    pub fn take_leverage_settings_receiver(&mut self) -> Option<mpsc::Receiver<LeverageSettings>> {
        self.leverage_settings_rx.take()
    }

    /// Receive non-fatal background errors (rekey failures, push decrypt/parse failures).
    pub fn take_error_receiver(&mut self) -> Option<mpsc::Receiver<GodarkError>> {
        self.error_rx.take()
    }

    /// Receive reconnect lifecycle events (disconnect, backoff, success, failed attempt).
    pub fn take_reconnect_receiver(&mut self) -> Option<mpsc::Receiver<ReconnectEvent>> {
        self.reconnect_rx.take()
    }

    // ------------------------------------------------------------------
    // Lifecycle
    // ------------------------------------------------------------------

    pub async fn connect(&mut self) -> Result<(), GodarkError> {
        self.intentional_close.store(false, Ordering::SeqCst);
        if !self.config.explicit_symbol_map {
            let rest =
                crate::rest_client::resolve_rest_base_url(Some(self.config.base_url.clone()));
            // In-process mock edges are WebSocket-only. An instruments GET on
            // that port consumes their single accept and the later WebSocket
            // connect fails. Localhost keeps the offline map unless the caller
            // set symbols explicitly. A real edge (including this host's
            // offchain stack) is reached by setting symbols from
            // GET /api/v1/instruments before connect, or by using a non-local URL.
            let local = rest.contains("127.0.0.1") || rest.contains("localhost");
            if local {
                let offline = crate::instruments::offline_catalog();
                self.config.symbol_map = offline.symbol_map;
                self.config.instrument_decimals = offline.decimals;
            } else {
                let catalog = crate::instruments::load_catalog_from_edge(&rest).await;
                self.config.symbol_map = catalog.symbol_map;
                self.config.instrument_decimals = catalog.decimals;
            }
        }
        if let Some(h) = self.event_handle.take() {
            h.abort();
        }
        let rx = establish_transport_connection(
            &self.config,
            &self.transport,
            &self.session,
            &self.account,
            &self.access_token,
            &self.login_retry_after_ms,
        )
        .await?;
        self.connected.store(true, Ordering::SeqCst);
        self.reconnect_attempts.store(0, Ordering::SeqCst);

        self.start_event_loop(rx);

        tracing::info!("GodarkClient connected and authenticated");
        Ok(())
    }

    pub async fn disconnect(&mut self) {
        self.intentional_close.store(true, Ordering::SeqCst);
        self.connected.store(false, Ordering::SeqCst);
        fail_place_outcome_waiters(
            &self.place_outcomes,
            "disconnected while waiting for order confirmation",
        );
        fail_encrypted_ack_waiters(
            &self.encrypted_ack_waiters,
            "disconnected while waiting for encrypted command ack",
        );
        if let Some(h) = self.event_handle.take() {
            h.abort();
        }
        self.transport.lock().await.disconnect().await;
        if let Ok(mut session) = self.session.lock() {
            session.reset();
        }
        if let Ok(mut guard) = self.account.lock() {
            *guard = None;
        }
        if let Ok(mut token) = self.access_token.lock() {
            *token = None;
        }
    }

    pub async fn logout(&mut self) -> Result<(), GodarkError> {
        self.intentional_close.store(true, Ordering::SeqCst);
        let result = async {
            if self.connected.load(Ordering::SeqCst) {
                let payload = serde_json::json!({
                    "id": Uuid::new_v4().to_string(),
                    "op": "logout",
                    "args": serde_json::json!({})
                });
                self.transport.lock().await.send_command(&payload).await?;
            }
            Ok(())
        }
        .await;
        self.disconnect().await;
        result
    }

    // ------------------------------------------------------------------
    // Trading
    // ------------------------------------------------------------------

    /// Place an order and wait for book confirmation (`OPEN` / reject / fill / cancel).
    ///
    /// Equivalent to [`Self::place_order_with_confirmation`] with
    /// [`Confirmation::Book`]. Use that method with [`Confirmation::Ack`] when
    /// you only want the sequencer fast-ack.
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order(
        &self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: &str,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
    ) -> Result<OrderAck, GodarkError> {
        self.place_order_with_confirmation(
            symbol,
            side,
            order_type,
            quantity,
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            Confirmation::Book,
        )
        .await
    }

    /// Place an order with optional reduce-only / post-only / STP flags.
    ///
    /// Pass `None` for `quantity` and set
    /// [`PlaceOrderOptions::quote_notional`](crate::types::PlaceOrderOptions::quote_notional)
    /// to size in quote currency. Prices and sizes are human decimal strings.
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order_with_options(
        &self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: Option<&str>,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
        confirmation: Confirmation,
        options: crate::types::PlaceOrderOptions,
    ) -> Result<OrderAck, GodarkError> {
        self.place_order_with_confirmation_and_options(
            symbol,
            side,
            order_type,
            quantity,
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            confirmation,
            options,
        )
        .await
    }

    /// Place an order with an explicit confirmation boundary.
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order_with_confirmation(
        &self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: &str,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
        confirmation: Confirmation,
    ) -> Result<OrderAck, GodarkError> {
        self.place_order_with_confirmation_and_options(
            symbol,
            side,
            order_type,
            Some(quantity),
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            confirmation,
            crate::types::PlaceOrderOptions::default(),
        )
        .await
    }

    /// Place an order with an explicit confirmation boundary and order flags.
    ///
    /// * [`Confirmation::Book`] (safe default) — after a successful ack, wait for
    ///   a matching terminal order update and map `REJECTED` to
    ///   [`GodarkError::Order`] with code + `reject_text`/`msg`.
    /// * [`Confirmation::Ack`] — return as soon as the sequencer acknowledges;
    ///   the caller must consume order updates for later rejects/fills.
    ///
    /// Prices and sizes are human decimal strings validated against instrument
    /// decimals (never converted from `f64`).
    #[allow(clippy::too_many_arguments)]
    pub async fn place_order_with_confirmation_and_options(
        &self,
        symbol: &str,
        side: Side,
        order_type: OrderType,
        quantity: Option<&str>,
        price: Option<&str>,
        time_in_force: TimeInForce,
        aon: bool,
        min_fill_size: Option<&str>,
        expiry_time: Option<u64>,
        confirmation: Confirmation,
        options: crate::types::PlaceOrderOptions,
    ) -> Result<OrderAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let client_order_id = options.client_order_id.clone();

        let plaintext = proto_bridge::build_place_order_proto(
            symbol_id,
            side,
            order_type,
            quantity,
            uuid.as_bytes(),
            price,
            time_in_force,
            aon,
            min_fill_size,
            expiry_time,
            &corr_id,
            options,
            timestamp_ns(),
            self.resolve_decimals(symbol_id),
        )?;

        // Register before send so a terminal push that races the ack is not lost.
        let outcome = if confirmation == Confirmation::Book {
            Some(self.register_place_outcome_waiter()?)
        } else {
            None
        };
        let _outcome_guard = outcome.as_ref().map(|(token, _)| PlaceWaiterGuard {
            state: &self.place_outcomes,
            token: *token,
        });
        let ack = match self
            .send_encrypted_order("place", symbol_id, &plaintext, &corr_id)
            .await
        {
            Ok(ack) => ack,
            Err(err) => {
                if let Some((token, _)) = outcome {
                    self.cancel_place_outcome_waiter(token);
                }
                let query_id = client_order_id.clone().unwrap_or_default();
                let place_symbol = symbol.to_string();
                return order_recovery::recover_unconfirmed_place(
                    client_order_id.as_deref(),
                    err,
                    || async {
                        self.wait_for_reconnect().await;
                        self.wait_for_session().await;
                        self.get_order_by_client_id_hint(&query_id, Some(place_symbol.as_str()))
                            .await
                    },
                )
                .await;
            }
        };
        let Some((token, receiver)) = outcome else {
            return Ok(ack);
        };
        // Timeout starts after ack (order_id is known).
        let update = self
            .await_place_outcome(&ack.order_id, token, receiver)
            .await?;
        if update.update_type == OrderUpdateType::Rejected || update.status == OrderStatus::Rejected
        {
            let detail = update.msg;
            return Err(match update.reject_reason {
                Some(code) if code.parse::<u32>().is_ok() => {
                    let parsed = code.parse::<u32>().ok();
                    crate::order_error_code::make_order_error_from_code(parsed, detail.as_deref())
                }
                code => crate::order_error_code::make_order_error_from_json(detail, code),
            });
        }
        Ok(ack)
    }

    pub async fn cancel_order(
        &self,
        order_id: &str,
        symbol: &str,
    ) -> Result<OrderAck, GodarkError> {
        let symbol_id = self.resolve_symbol(symbol)?;
        self.cancel_order_for_symbol_id(order_id, symbol_id).await
    }

    async fn cancel_order_for_symbol_id(
        &self,
        order_id: &str,
        symbol_id: u64,
    ) -> Result<OrderAck, GodarkError> {
        if symbol_id == 0 {
            return Err(GodarkError::InvalidInput(
                "cannot cancel an order with symbol_id 0".into(),
            ));
        }
        self.ensure_ready()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;

        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;

        let plaintext =
            proto_bridge::build_cancel_order_proto(oid, uuid.as_bytes(), symbol_id, &corr_id);

        self.send_encrypted_order("cancel", symbol_id, &plaintext, &corr_id)
            .await
    }

    /// Private Get Order by venue id. Decrypts `GetOrderReply`.
    pub async fn get_order(&self, order_id: &str) -> Result<OrderRow, GodarkError> {
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        if oid == 0 {
            return Err(GodarkError::InvalidInput(
                "get order requires a non-zero order_id".into(),
            ));
        }
        self.query_order(oid, None, None).await
    }

    /// Private Get Order by bot client id (`order_id` unset).
    pub async fn get_order_by_client_id(
        &self,
        client_order_id: &str,
    ) -> Result<OrderRow, GodarkError> {
        self.get_order_by_client_id_hint(client_order_id, None)
            .await
    }

    async fn get_order_by_client_id_hint(
        &self,
        client_order_id: &str,
        symbol_hint: Option<&str>,
    ) -> Result<OrderRow, GodarkError> {
        let id = proto_bridge::normalize_client_order_id(Some(client_order_id))?
            .ok_or_else(|| GodarkError::InvalidInput("client_order_id is empty".into()))?;
        self.query_order(0, Some(&id), symbol_hint).await
    }

    /// Get Order by client id, then cancel that venue order on the row's symbol.
    /// Terminal rows are not cancelled.
    pub async fn cancel_order_by_client_id(
        &self,
        client_order_id: &str,
        symbol: &str,
    ) -> Result<OrderAck, GodarkError> {
        let row = self.get_order_by_client_id(client_order_id).await?;
        if matches!(
            row.order_status,
            OrderStatus::Filled
                | OrderStatus::Cancelled
                | OrderStatus::Rejected
                | OrderStatus::Triggered
        ) {
            return Err(GodarkError::InvalidInput(
                "cannot cancel a terminal order".into(),
            ));
        }
        if row.symbol_id == 0 {
            return Err(GodarkError::InvalidInput(
                "cannot cancel an order with symbol_id 0".into(),
            ));
        }
        let _ = symbol;
        self.cancel_order_for_symbol_id(&row.order_id, row.symbol_id)
            .await
    }

    async fn query_order(
        &self,
        order_id: u64,
        client_order_id: Option<&str>,
        symbol_hint: Option<&str>,
    ) -> Result<OrderRow, GodarkError> {
        self.ensure_ready()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let plaintext = proto_bridge::build_get_order_proto(
            uuid.as_bytes(),
            order_id,
            client_order_id,
            &corr_id,
        )?;
        let response = self
            .send_encrypted_command(
                "get_order",
                order_recovery::query_symbol_id(
                    &self.config.symbol_map,
                    Some("BTC-USDC-PERP"),
                    symbol_hint,
                ),
                &plaintext,
                &corr_id,
            )
            .await?;
        let message_type = response
            .get("message_type")
            .and_then(|v| v.as_str())
            .unwrap_or("get_order");
        let body = self
            .decrypt_command_plaintext(&response, "get_order")
            .map_err(order_not_found_as_absent)?;
        proto_bridge::parse_get_order_reply(&body, message_type)
    }

    pub async fn modify_order(
        &self,
        order_id: &str,
        symbol: &str,
        new_price: Option<&str>,
        new_quantity: Option<&str>,
        new_trigger_price: Option<&str>,
    ) -> Result<OrderAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;

        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;

        let plaintext = proto_bridge::build_modify_order_proto(
            oid,
            uuid.as_bytes(),
            symbol_id,
            new_price,
            new_quantity,
            new_trigger_price,
            &corr_id,
            self.resolve_decimals(symbol_id),
        )?;

        self.send_encrypted_order("modify", symbol_id, &plaintext, &corr_id)
            .await
    }

    pub async fn update_leverage(
        &self,
        symbol: &str,
        leverage: u32,
    ) -> Result<OrderAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let plaintext = proto_bridge::build_update_leverage_proto(
            uuid.as_bytes(),
            symbol_id,
            leverage,
            &corr_id,
        );
        self.send_encrypted_order("update_leverage", symbol_id, &plaintext, &corr_id)
            .await
    }

    /// Cancel all open orders. When `symbol` is `None`, cancels across every market.
    pub async fn cancel_all_orders(
        &self,
        symbol: Option<&str>,
    ) -> Result<crate::types::CountAck, GodarkError> {
        self.ensure_ready()?;
        let header_symbol_id = if let Some(sym) = symbol {
            self.resolve_symbol(sym)?
        } else {
            0
        };
        let body_symbol_id = symbol.map(|sym| self.resolve_symbol(sym)).transpose()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let plaintext =
            proto_bridge::build_cancel_all_proto(body_symbol_id, uuid.as_bytes(), &corr_id);
        let response = self
            .send_encrypted_command("cancel_all", header_symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_count_ack_response(&response, "cancel_all_ack")
    }

    /// Close all positions at market (reduce-only IOC). Scoped to `symbol` when set.
    pub async fn close_all(
        &self,
        symbol: Option<&str>,
    ) -> Result<crate::types::CountAck, GodarkError> {
        self.ensure_ready()?;
        let header_symbol_id = if let Some(sym) = symbol {
            self.resolve_symbol(sym)?
        } else {
            0
        };
        let body_symbol_id = symbol.map(|sym| self.resolve_symbol(sym)).transpose()?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let plaintext =
            proto_bridge::build_close_all_proto(body_symbol_id, uuid.as_bytes(), &corr_id);
        let response = self
            .send_encrypted_command("close_all", header_symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_count_ack_response(&response, "close_all_ack")
    }

    /// Reverse the open position on `symbol` (flatten + open opposite side).
    pub async fn reverse_position(
        &self,
        symbol: &str,
    ) -> Result<crate::types::CountAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let plaintext = proto_bridge::build_reverse_proto(symbol_id, uuid.as_bytes(), &corr_id);
        let response = self
            .send_encrypted_command("reverse", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_count_ack_response(&response, "reverse_ack")
    }

    /// Amend / attach TP-SL on a resting order or open position.
    ///
    /// Set `order_id` to `"0"` and supply `position_side` to attach TP/SL to an open
    /// position leg with no existing attachment. Price fields are decimal strings:
    /// `None` = leave unchanged, `Some("0")` = clear that leg, `Some(x)` where
    /// `x` is a positive decimal = set.
    pub async fn amend_tpsl(
        &self,
        symbol: &str,
        order_id: &str,
        take_profit_price: Option<&str>,
        stop_loss_price: Option<&str>,
        position_side: Option<crate::enums::Side>,
    ) -> Result<crate::types::TpslAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        if oid == 0 && position_side.is_none() {
            return Err(GodarkError::Config(
                "position_side is required when order_id is 0".into(),
            ));
        }
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let body_symbol_id = if oid == 0 { Some(symbol_id) } else { None };
        let plaintext = proto_bridge::build_amend_tpsl_proto(
            uuid.as_bytes(),
            oid,
            &corr_id,
            take_profit_price,
            stop_loss_price,
            body_symbol_id,
            position_side,
            self.resolve_decimals(symbol_id),
        )?;
        let response = self
            .send_encrypted_command("amend_tpsl", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_tpsl_ack_response(&response)
    }

    /// Cancel TP/SL without cancelling the parent entry or flattening the position.
    pub async fn cancel_tpsl(
        &self,
        symbol: &str,
        order_id: &str,
        position_side: Option<crate::enums::Side>,
    ) -> Result<crate::types::TpslAck, GodarkError> {
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let oid: u64 = order_id
            .parse()
            .map_err(|_| GodarkError::Config(format!("Invalid order_id: {order_id}")))?;
        if oid == 0 && position_side.is_none() {
            return Err(GodarkError::Config(
                "position_side is required when order_id is 0".into(),
            ));
        }
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;
        let body_symbol_id = if oid == 0 { Some(symbol_id) } else { None };
        let plaintext = proto_bridge::build_cancel_tpsl_proto(
            uuid.as_bytes(),
            oid,
            &corr_id,
            body_symbol_id,
            position_side,
        );
        let response = self
            .send_encrypted_command("cancel_tpsl", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_tpsl_ack_response(&response)
    }

    // ------------------------------------------------------------------
    // Mass quote / batch operations
    // ------------------------------------------------------------------

    /// Maximum legs / ids per mass-quote, batch-cancel, or batch-modify request.
    /// The node fans batches out at ~constant MPC cost only up to this bound.
    const MAX_BATCH_LEGS: usize = 20;

    /// Reject empty or oversized batches client-side before hitting the wire.
    fn validate_batch_len(op: &str, len: usize) -> Result<(), GodarkError> {
        if len == 0 {
            return Err(GodarkError::InvalidInput(format!(
                "{op} requires at least one leg"
            )));
        }
        if len > Self::MAX_BATCH_LEGS {
            return Err(GodarkError::InvalidInput(format!(
                "{op} accepts at most {} legs, got {len}",
                Self::MAX_BATCH_LEGS
            )));
        }
        Ok(())
    }

    /// Bulk cancel-replace (market-maker mass quote) on one symbol.
    ///
    /// Up to 20 legs per batch, fused into one MPC round. `post_only` selects
    /// the batch matching mode: `None` keeps the node default (post-only), where
    /// a leg that would cross is rejected as `failed`; `Some(false)` enables the
    /// relaxed path, where a crossing leg takes liquidity up to its limit and
    /// rests the remainder (per-leg taker fills are surfaced as `fill_count`).
    /// Returns one result per leg.
    pub async fn mass_quote(
        &self,
        symbol: &str,
        legs: &[crate::types::MassQuoteLegInput],
        post_only: Option<bool>,
    ) -> Result<crate::types::MassQuoteAck, GodarkError> {
        Self::validate_batch_len("mass quote", legs.len())?;
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;

        let plaintext = proto_bridge::build_mass_quote_proto(
            symbol_id,
            uuid.as_bytes(),
            legs,
            &corr_id,
            post_only,
            self.resolve_decimals(symbol_id),
        )?;
        let response = self
            .send_encrypted_command("mass_quote", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_mass_quote_response(&response)
    }

    /// Cancel multiple resting orders on one symbol in a single fanned-out
    /// request (up to 20 ids). Cancels are pure index removals (zero online MPC
    /// rounds). An id that is not resting is reported `cancelled=false`
    /// (error_code 2003) and never aborts the rest of the batch.
    pub async fn batch_cancel(
        &self,
        symbol: &str,
        order_ids: &[u64],
    ) -> Result<crate::types::BatchCancelAck, GodarkError> {
        Self::validate_batch_len("batch cancel", order_ids.len())?;
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;

        let plaintext =
            proto_bridge::build_batch_cancel_proto(symbol_id, uuid.as_bytes(), order_ids, &corr_id);
        let response = self
            .send_encrypted_command("batch_cancel", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_batch_cancel_response(&response)
    }

    /// Amend multiple resting orders on one symbol in a single fanned-out
    /// post-only request (up to 20 legs). Each leg sets `new_price` and/or
    /// `new_quantity` (at least one). A leg whose amended order would cross is
    /// rejected (`modified=false`, error_code 2018) rather than taking
    /// liquidity; a missing order id is reported `modified=false`
    /// (error_code 2003). Neither aborts the rest of the batch.
    pub async fn batch_modify(
        &self,
        symbol: &str,
        legs: &[crate::types::BatchModifyLegInput],
    ) -> Result<crate::types::BatchModifyAck, GodarkError> {
        Self::validate_batch_len("batch modify", legs.len())?;
        if let Some(i) = legs
            .iter()
            .position(|l| l.new_price.is_none() && l.new_quantity.is_none())
        {
            return Err(GodarkError::InvalidInput(format!(
                "batch modify leg {i} must set new_price and/or new_quantity"
            )));
        }
        self.ensure_ready()?;
        let symbol_id = self.resolve_symbol(symbol)?;
        let corr_id = Uuid::new_v4().into_bytes().to_vec();
        let uuid = self.current_account()?;

        let plaintext = proto_bridge::build_batch_modify_proto(
            symbol_id,
            uuid.as_bytes(),
            legs,
            &corr_id,
            self.resolve_decimals(symbol_id),
        )?;
        let response = self
            .send_encrypted_command("batch_modify", symbol_id, &plaintext, &corr_id)
            .await?;
        self.parse_batch_modify_response(&response)
    }

    // ------------------------------------------------------------------
    // Subscriptions
    // ------------------------------------------------------------------

    pub async fn subscribe(&mut self, channels: &[&str]) -> Result<(), GodarkError> {
        self.ensure_ready()?;
        let ch_list: Vec<String> = channels.iter().map(|c| c.to_string()).collect();
        self.transport
            .lock()
            .await
            .send_subscribe(&ch_list, "subscribe")
            .await?;
        let mut desired = self
            .desired_channels
            .lock()
            .map_err(|_| GodarkError::Connection("Desired channel mutex poisoned".into()))?;
        for c in &ch_list {
            desired.insert(c.clone());
        }
        Ok(())
    }

    pub async fn unsubscribe(&mut self, channels: &[&str]) -> Result<(), GodarkError> {
        let ch_list: Vec<String> = channels.iter().map(|c| c.to_string()).collect();
        {
            let mut desired = self
                .desired_channels
                .lock()
                .map_err(|_| GodarkError::Connection("Desired channel mutex poisoned".into()))?;
            for c in &ch_list {
                desired.remove(c);
            }
        }
        let transport = self.transport.lock().await;
        if transport.is_connected() {
            transport.send_subscribe(&ch_list, "unsubscribe").await?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Internals: encrypted order pipeline
    // ------------------------------------------------------------------

    async fn send_encrypted_order(
        &self,
        request_type: &str,
        symbol_id: u64,
        plaintext: &[u8],
        correlation_id: &[u8],
    ) -> Result<OrderAck, GodarkError> {
        let response = self
            .send_encrypted_command(request_type, symbol_id, plaintext, correlation_id)
            .await?;
        self.parse_order_response(&response)
    }

    /// Encrypts `plaintext`, sends it over the wire with the appropriate op for
    /// `request_type`, and returns the raw response `Value`. Shared by the
    /// single-order pipeline and the mass-quote / batch pipelines.
    async fn send_encrypted_command(
        &self,
        request_type: &str,
        symbol_id: u64,
        plaintext: &[u8],
        correlation_id: &[u8],
    ) -> Result<Value, GodarkError> {
        let body_length = CryptoSession::body_length_for_plaintext(plaintext.len())?;
        let uuid = self.current_account()?;
        let corr_u128 = if correlation_id.len() == 16 {
            let arr: [u8; 16] = correlation_id.try_into().unwrap();
            let v = u128::from_be_bytes(arr);
            if v == 0 {
                None
            } else {
                Some(v)
            }
        } else {
            None
        };
        let corr_key = corr_u128.ok_or_else(|| {
            GodarkError::Config("encrypted command requires non-zero correlation_id".into())
        })?;
        let (tx, rx) = oneshot::channel();
        let _waiter_guard;

        // Encrypt + register waiter + send under one lock so concurrent callers
        // cannot interleave HPKE send nonces on the wire.
        {
            let _send_guard = self.encrypted_send_lock.lock().await;
            let (actual_nonce, ciphertext, conn_id) = {
                let mut session = self
                    .session
                    .lock()
                    .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?;
                let nonce_counter = session.next_nonce();
                let conn_id = session
                    .conn_id()
                    .ok_or_else(|| GodarkError::Session("HPKE session not established".into()))?;

                let aad = proto_bridge::build_order_header_aad(
                    uuid.as_bytes(),
                    symbol_id,
                    request_type,
                    nonce_counter,
                    body_length,
                    correlation_id,
                    conn_id,
                );

                let (nonce, ct) = session.encrypt_order(&aad, plaintext).map_err(|e| {
                    GodarkError::Encryption(format!("Failed to encrypt order: {e}"))
                })?;
                (nonce, ct, conn_id)
            };

            let header = edge::OrderHeader {
                account: uuid.as_bytes().to_vec(),
                symbol_id,
                request_type: crate::enums::request_type_to_proto(request_type),
                nonce: actual_nonce,
                body_length,
                correlation_id: correlation_id.to_vec(),
                conn_id,
            };
            let frame =
                wire::encode_encrypted_order(wire::encrypted_order_request(header, ciphertext));

            {
                let mut waiters = self.encrypted_ack_waiters.lock().map_err(|_| {
                    GodarkError::Session("encrypted ack waiter mutex poisoned".into())
                })?;
                waiters.insert(corr_key, tx);
            }
            _waiter_guard = AckWaiterGuard {
                waiters: &self.encrypted_ack_waiters,
                key: corr_key,
            };

            self.transport.lock().await.send_binary(frame).await?;
        }

        let cmd_to = self.config.transport.command_timeout;
        match tokio::time::timeout(cmd_to, rx).await {
            Ok(Ok(response)) => {
                if response.get("_unconfirmed").and_then(|v| v.as_bool()) == Some(true) {
                    let message = response
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("in-flight command invalidated");
                    return Err(GodarkError::Connection(message.to_string()));
                }
                Ok(response)
            }
            Ok(Err(_)) => Err(GodarkError::Connection(
                "encrypted command ack cancelled".into(),
            )),
            Err(_) => Err(GodarkError::Timeout(format!(
                "Command timed out after {cmd_to:?}"
            ))),
        }
    }

    fn parse_order_response(&self, msg: &Value) -> Result<OrderAck, GodarkError> {
        let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");

        match msg_type {
            "error" => {
                let message = msg
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown error");
                Err(crate::order_error_code::make_order_error_from_json(
                    Some(message.to_string()),
                    crate::order_error_code::json_error_code_text(msg.get("error_code")),
                ))
            }
            "ack" => {
                if let Some(code) =
                    crate::order_error_code::rejecting_json_error_code(msg.get("error_code"))
                {
                    let reason = msg.get("error").and_then(|v| v.as_str()).map(String::from);
                    return Err(crate::order_error_code::make_order_error_from_json(
                        reason,
                        Some(code),
                    ));
                }
                if msg.get("success").and_then(|v| v.as_bool()) != Some(true) {
                    let reason = msg.get("error").and_then(|v| v.as_str()).map(String::from);
                    let code = msg
                        .get("error_code")
                        .and_then(|v| v.as_str())
                        .map(String::from);
                    return Err(crate::order_error_code::make_order_error_from_json(
                        reason, code,
                    ));
                }
                Ok(OrderAck {
                    order_id: msg
                        .get("order_id")
                        .and_then(|v| {
                            v.as_str()
                                .map(String::from)
                                .or_else(|| v.as_u64().map(|n| n.to_string()))
                        })
                        .unwrap_or_default(),
                    success: true,
                    sequence: msg
                        .get("sequence")
                        .map(|v| v.to_string())
                        .unwrap_or_default(),
                    error_code: None,
                    error: None,
                })
            }
            "encrypted_push" => self.decrypt_ack_push(msg),
            _ => Err(GodarkError::Order {
                message: format!("Unexpected response type: {msg_type}"),
                error_code: None,
                user_message: None,
            }),
        }
    }

    fn decrypt_ack_push(&self, msg: &Value) -> Result<OrderAck, GodarkError> {
        if let Some(err) = msg.get("_decrypt_error").and_then(|v| v.as_str()) {
            return Err(GodarkError::Encryption(err.to_string()));
        }
        let plaintext = if let Some(b64) = msg.get("_decrypted_plaintext").and_then(|v| v.as_str())
        {
            BASE64
                .decode(b64)
                .map_err(|e| GodarkError::Encryption(format!("cached ack plaintext: {e}")))?
        } else {
            let ct_b64 = msg
                .get("encrypted_body")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let ct = BASE64
                .decode(ct_b64)
                .map_err(|e| GodarkError::Encryption(format!("base64 decode: {e}")))?;
            let nonce = msg.get("nonce").and_then(|v| v.as_u64()).unwrap_or(0);
            let account_bytes = self.current_account_bytes();
            let message_type = msg
                .get("message_type")
                .and_then(|v| v.as_str())
                .unwrap_or("ack");
            let fencing_epoch = msg
                .get("fencing_epoch")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);

            let aad = proto_bridge::build_response_header_aad(
                &account_bytes,
                message_type,
                ct.len() as u32,
                nonce,
                fencing_epoch,
                &response_correlation_id_bytes(msg),
                json_u64(msg, "session_seq").unwrap_or_default(),
                self.session
                    .lock()
                    .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?
                    .conn_id()
                    .unwrap_or_default(),
            );

            self.session
                .lock()
                .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?
                .decrypt_push(nonce, &aad, &ct)
                .map_err(|e| GodarkError::Encryption(format!("Failed to decrypt ack: {e}")))?
        };

        let ack_result = proto_bridge::parse_node_response(&plaintext)?;
        match ack_result {
            proto_bridge::NodeResponseKind::Ack {
                order_id,
                success,
                sequence,
                error_code,
                reject_text,
                ..
            } => {
                if !success {
                    return Err(crate::order_error_code::make_order_error_from_code(
                        error_code,
                        reject_text.as_deref(),
                    ));
                }
                Ok(OrderAck {
                    order_id: order_id.to_string(),
                    success: true,
                    sequence: sequence.to_string(),
                    error_code: None,
                    error: None,
                })
            }
            _ => Err(GodarkError::Order {
                message: "Expected ack response".to_string(),
                error_code: None,
                user_message: None,
            }),
        }
    }

    /// Decrypts an `encrypted_push` command response and returns the plaintext
    /// `NodeResponse` bytes. Used by the mass-quote / batch ack pipelines.
    fn decrypt_command_plaintext(
        &self,
        msg: &Value,
        default_message_type: &str,
    ) -> Result<Vec<u8>, GodarkError> {
        let msg_type = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if msg_type == "error" {
            let message = msg
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown error");
            return Err(crate::order_error_code::make_order_error_from_json(
                Some(message.to_string()),
                crate::order_error_code::json_error_code_text(msg.get("error_code")),
            ));
        }
        if msg_type != "encrypted_push" {
            return Err(GodarkError::Order {
                message: format!("Unexpected response type: {msg_type}"),
                error_code: None,
                user_message: None,
            });
        }
        if let Some(err) = msg.get("_decrypt_error").and_then(|v| v.as_str()) {
            return Err(GodarkError::Encryption(err.to_string()));
        }
        if let Some(b64) = msg.get("_decrypted_plaintext").and_then(|v| v.as_str()) {
            return BASE64
                .decode(b64)
                .map_err(|e| GodarkError::Encryption(format!("cached ack plaintext: {e}")));
        }

        let ct_b64 = msg
            .get("encrypted_body")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let ct = BASE64
            .decode(ct_b64)
            .map_err(|e| GodarkError::Encryption(format!("base64 decode: {e}")))?;
        let nonce = msg.get("nonce").and_then(|v| v.as_u64()).unwrap_or(0);
        let account_bytes = self.current_account_bytes();
        let message_type = msg
            .get("message_type")
            .and_then(|v| v.as_str())
            .unwrap_or(default_message_type);
        let fencing_epoch = msg
            .get("fencing_epoch")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        let aad = proto_bridge::build_response_header_aad(
            &account_bytes,
            message_type,
            ct.len() as u32,
            nonce,
            fencing_epoch,
            &response_correlation_id_bytes(msg),
            json_u64(msg, "session_seq").unwrap_or_default(),
            self.session
                .lock()
                .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?
                .conn_id()
                .unwrap_or_default(),
        );

        self.session
            .lock()
            .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?
            .decrypt_push(nonce, &aad, &ct)
            .map_err(|e| GodarkError::Encryption(format!("Failed to decrypt ack: {e}")))
    }

    fn parse_mass_quote_response(
        &self,
        msg: &Value,
    ) -> Result<crate::types::MassQuoteAck, GodarkError> {
        let plaintext = self.decrypt_command_plaintext(msg, "mass_quote_ack")?;
        reject_plain_ack_reply(msg, &plaintext, "mass_quote_ack")?;
        proto_bridge::parse_mass_quote_ack(&plaintext)
    }

    fn parse_batch_cancel_response(
        &self,
        msg: &Value,
    ) -> Result<crate::types::BatchCancelAck, GodarkError> {
        let plaintext = self.decrypt_command_plaintext(msg, "batch_cancel_ack")?;
        reject_plain_ack_reply(msg, &plaintext, "batch_cancel_ack")?;
        proto_bridge::parse_batch_cancel_ack(&plaintext)
    }

    fn parse_batch_modify_response(
        &self,
        msg: &Value,
    ) -> Result<crate::types::BatchModifyAck, GodarkError> {
        let plaintext = self.decrypt_command_plaintext(msg, "batch_modify_ack")?;
        reject_plain_ack_reply(msg, &plaintext, "batch_modify_ack")?;
        match proto_bridge::parse_batch_modify_ack(&plaintext) {
            Ok(ack) => Ok(ack),
            Err(first) => {
                if let Ok(proto_bridge::NodeResponseKind::Ack {
                    success: false,
                    error_code,
                    reject_text,
                    ..
                }) = proto_bridge::parse_node_response(&plaintext)
                {
                    return Err(crate::order_error_code::make_order_error_from_code(
                        error_code,
                        reject_text.as_deref(),
                    ));
                }
                Err(first)
            }
        }
    }

    fn parse_count_ack_response(
        &self,
        msg: &Value,
        message_type: &str,
    ) -> Result<crate::types::CountAck, GodarkError> {
        let plaintext = self.decrypt_command_plaintext(msg, message_type)?;
        let ack = proto_bridge::parse_count_ack(&plaintext, message_type)?;
        if let Some(code) = ack.error_code {
            return Err(crate::order_error_code::make_order_error_from_code(
                Some(code),
                ack.reject_text.as_deref(),
            ));
        }
        Ok(ack)
    }

    fn parse_tpsl_ack_response(&self, msg: &Value) -> Result<crate::types::TpslAck, GodarkError> {
        let plaintext = self.decrypt_command_plaintext(msg, "tpsl_ack")?;
        let ack = proto_bridge::parse_tpsl_ack(&plaintext)?;
        if let Some(code) = ack.error_code {
            return Err(crate::order_error_code::make_order_error_from_code(
                Some(code),
                ack.reject_text.as_deref(),
            ));
        }
        Ok(ack)
    }

    fn register_place_outcome_waiter(
        &self,
    ) -> Result<(u64, oneshot::Receiver<Result<OrderUpdate, GodarkError>>), GodarkError> {
        let (sender, receiver) = oneshot::channel();
        let mut state = self
            .place_outcomes
            .lock()
            .map_err(|_| GodarkError::Session("Place outcome mutex poisoned".into()))?;
        state.next_token += 1;
        let token = state.next_token;
        state.waiters.push(PlaceOutcomeWaiter {
            token,
            order_id: None,
            sender: Some(sender),
        });
        Ok((token, receiver))
    }

    fn cancel_place_outcome_waiter(&self, token: u64) {
        if let Ok(mut state) = self.place_outcomes.lock() {
            state.waiters.retain(|waiter| waiter.token != token);
        }
    }

    async fn await_place_outcome(
        &self,
        order_id: &str,
        token: u64,
        receiver: oneshot::Receiver<Result<OrderUpdate, GodarkError>>,
    ) -> Result<OrderUpdate, GodarkError> {
        {
            let mut state = self
                .place_outcomes
                .lock()
                .map_err(|_| GodarkError::Session("Place outcome mutex poisoned".into()))?;
            if let Some(update) = state
                .recent
                .iter()
                .find(|update| update.order_id == order_id)
                .cloned()
            {
                state.waiters.retain(|waiter| waiter.token != token);
                return Ok(update);
            }
            if let Some(waiter) = state
                .waiters
                .iter_mut()
                .find(|waiter| waiter.token == token)
            {
                waiter.order_id = Some(order_id.to_string());
            }
        }
        match tokio::time::timeout(self.config.place_order_terminal_timeout, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(GodarkError::Connection(
                "place_order outcome waiter was closed".into(),
            )),
            Err(_) => {
                self.cancel_place_outcome_waiter(token);
                Err(GodarkError::Timeout(format!(
                    "place_order timed out waiting for book confirmation after {:?}",
                    self.config.place_order_terminal_timeout
                )))
            }
        }
    }

    // ------------------------------------------------------------------
    // Internals: event loop
    // ------------------------------------------------------------------

    fn start_event_loop(&mut self, mut rx: mpsc::Receiver<TransportEvent>) {
        let config = self.config.clone();
        let transport = Arc::clone(&self.transport);
        let order_tx = self.order_tx.clone();
        let positions_snapshot_tx = self.positions_snapshot_tx.clone();
        let open_orders_snapshot_tx = self.open_orders_snapshot_tx.clone();
        let system_health_tx = self.system_health_tx.clone();
        let balance_tx = self.balance_tx.clone();
        let funding_rate_tx = self.funding_rate_tx.clone();
        let account_margin_tx = self.account_margin_tx.clone();
        let leverage_settings_tx = self.leverage_settings_tx.clone();
        let error_tx = self.error_tx.clone();
        let session = Arc::clone(&self.session);
        let account = Arc::clone(&self.account);
        let connected = Arc::clone(&self.connected);
        let desired_channels = Arc::clone(&self.desired_channels);
        let reconnect_attempts = Arc::clone(&self.reconnect_attempts);
        let login_retry_after_ms = Arc::clone(&self.login_retry_after_ms);
        let intentional_close = Arc::clone(&self.intentional_close);
        let reconnect_tx = self.reconnect_tx.clone();
        let place_outcomes = Arc::clone(&self.place_outcomes);
        let encrypted_ack_waiters = Arc::clone(&self.encrypted_ack_waiters);
        let access_token = Arc::clone(&self.access_token);

        self.event_handle = Some(tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    TransportEvent::OpenOrdersSnapshot(val) => {
                        if let Some(snap) = parse_cleartext_open_orders_snapshot(&val) {
                            let _ = open_orders_snapshot_tx.send(snap).await;
                        }
                    }
                    TransportEvent::OrderUpdate(val) => {
                        if let Some(update) = parse_cleartext_order_update(&val) {
                            observe_place_order_update(&place_outcomes, &update);
                            let _ = order_tx.send(update).await;
                        }
                    }
                    TransportEvent::SystemHealth(val) => {
                        if let Some(health) = parse_cleartext_system_health(&val) {
                            let _ = system_health_tx.send(health).await;
                        }
                    }
                    TransportEvent::AccountUpdate(val) => {
                        let acct = account
                            .lock()
                            .ok()
                            .and_then(|guard| *guard)
                            .unwrap_or_default();
                        if let Some((balance, margin)) = parse_cleartext_account_update(&val, acct)
                        {
                            if let Some(balance) = balance {
                                let _ = balance_tx.send(balance).await;
                            }
                            let _ = account_margin_tx.send(margin).await;
                        }
                    }
                    TransportEvent::PublicMessage(val) => {
                        for update in proto_bridge::parse_funding_rate_snapshot_json(&val) {
                            if update.funding_rate.is_empty() {
                                continue;
                            }
                            let _ = funding_rate_tx.send(update).await;
                        }
                    }
                    TransportEvent::EncryptedPush(val) => {
                        match decrypt_push_plaintext(&session, &account, &val) {
                            Ok(plaintext) => {
                                let message_type = val
                                    .get("message_type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let normalized_message_type = normalize_message_type(message_type);
                                if command_waiter_message(&normalized_message_type) {
                                    let mut enriched = val.clone();
                                    if let Some(obj) = enriched.as_object_mut() {
                                        obj.insert(
                                            "_decrypted_plaintext".into(),
                                            Value::String(BASE64.encode(&plaintext)),
                                        );
                                    }
                                    let wire_corr =
                                        json_u128(&val, "correlation_id").filter(|c| *c != 0);
                                    // Raw body correlation before reject_whole_batch.
                                    let plaintext_corr = proto_bridge::peek_body_correlation(
                                        &plaintext,
                                        Some(&normalized_message_type),
                                    )
                                    .as_deref()
                                    .and_then(corr_bytes_to_u128)
                                    .filter(|c| *c != 0)
                                    .or_else(|| {
                                        proto_bridge::parse_node_response_with_expected(
                                            &plaintext,
                                            Some(&normalized_message_type),
                                        )
                                        .ok()
                                        .and_then(|kind| {
                                            kind.body_correlation_id().map(corr_bytes_to_u128)
                                        })
                                        .flatten()
                                        .filter(|c| *c != 0)
                                    });
                                    if let Ok(mut waiters) = encrypted_ack_waiters.lock() {
                                        if let Some(tx) = take_encrypted_ack_waiter(
                                            &mut waiters,
                                            [wire_corr, plaintext_corr],
                                        ) {
                                            let _ = tx.send(enriched);
                                        }
                                    }
                                } else if let Ok(push) =
                                    decode_decrypted_push(&normalized_message_type, &plaintext)
                                {
                                    match push {
                                        DecodedPush::Order(update) => {
                                            observe_place_order_update(&place_outcomes, &update);
                                            let _ = order_tx.send(update).await;
                                        }
                                        DecodedPush::PositionsSnapshot(snap) => {
                                            let _ = positions_snapshot_tx.send(snap).await;
                                        }
                                        DecodedPush::OpenOrdersSnapshot(snap) => {
                                            let _ = open_orders_snapshot_tx.send(snap).await;
                                        }
                                        DecodedPush::SystemHealth(health) => {
                                            let _ = system_health_tx.send(health).await;
                                        }
                                        DecodedPush::Balance(b) => {
                                            let _ = balance_tx.send(b).await;
                                        }
                                        DecodedPush::FundingRate(f) => {
                                            let _ = funding_rate_tx.send(f).await;
                                        }
                                        DecodedPush::AccountMargin(a) => {
                                            let _ = account_margin_tx.send(a).await;
                                        }
                                        DecodedPush::LeverageSettings(settings) => {
                                            let _ = leverage_settings_tx.send(settings).await;
                                        }
                                        DecodedPush::BalanceAndPosition { balance, positions } => {
                                            if let Some(b) = balance {
                                                let _ = balance_tx.send(b).await;
                                            }
                                            if let Some(snap) = positions {
                                                let _ = positions_snapshot_tx.send(snap).await;
                                            }
                                        }
                                        DecodedPush::Ignored => {}
                                    }
                                }
                            }
                            Err(e) => {
                                tracing::warn!("Encrypted push error: {e}");
                                // Unblock a waiting command so callers fail fast instead of
                                // hanging for the full command timeout after a decrypt failure.
                                if val
                                    .get("message_type")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(command_waiter_message)
                                {
                                    let mut err_msg = val.clone();
                                    if let Some(obj) = err_msg.as_object_mut() {
                                        obj.insert(
                                            "_decrypt_error".into(),
                                            Value::String(e.to_string()),
                                        );
                                    }
                                    let wire_corr =
                                        json_u128(&val, "correlation_id").filter(|c| *c != 0);
                                    if let Ok(mut waiters) = encrypted_ack_waiters.lock() {
                                        if let Some(tx) = take_encrypted_ack_waiter(
                                            &mut waiters,
                                            [wire_corr, None],
                                        ) {
                                            let _ = tx.send(err_msg);
                                        }
                                    }
                                }
                                let _ = error_tx.try_send(e);
                            }
                        }
                    }
                    TransportEvent::CorrelatedReply(val) => {
                        let wire_corr = json_u128(&val, "correlation_id").filter(|c| *c != 0);
                        if let Ok(mut waiters) = encrypted_ack_waiters.lock() {
                            if let Some(tx) =
                                take_encrypted_ack_waiter(&mut waiters, [wire_corr, None])
                            {
                                let _ = tx.send(val);
                            }
                        }
                    }
                    TransportEvent::RekeyRequired(payload) => {
                        tracing::debug!(?payload, "rekey required");
                        // A rekey frame invalidates in-flight commands. Place recovery
                        // then sends one Get. There is no separate wire op for this.
                        fail_encrypted_ack_waiters(
                            &encrypted_ack_waiters,
                            "in-flight command invalidated",
                        );
                        let current_uuid = account.lock().ok().and_then(|guard| *guard);
                        if let Some(uid) = current_uuid {
                            if let Err(err) = {
                                let transport = transport.lock().await;
                                setup_hpke_session_with_transport(
                                    &uid,
                                    session.lock().ok().and_then(|s| s.conn_id()).unwrap_or(0),
                                    &config,
                                    &transport,
                                    &session,
                                )
                                .await
                            } {
                                tracing::warn!("Rust client rekey failed: {err:?}");
                                let _ = error_tx
                                    .try_send(GodarkError::Session(format!("Rekey failed: {err}")));
                                if let Ok(mut guard) = session.lock() {
                                    guard.reset();
                                }
                            }
                        }
                    }
                    TransportEvent::StaleDisconnect { reason } => {
                        tracing::warn!("{reason}");
                        let _ = error_tx.try_send(GodarkError::Connection(reason));
                        connected.store(false, Ordering::SeqCst);
                        if let Ok(mut guard) = session.lock() {
                            guard.reset();
                        }
                        fail_place_outcome_waiters(
                            &place_outcomes,
                            "connection lost while waiting for order confirmation",
                        );
                        fail_encrypted_ack_waiters(
                            &encrypted_ack_waiters,
                            "connection lost while waiting for encrypted command ack",
                        );
                        let _ = reconnect_tx.send(ReconnectEvent::Disconnected).await;
                        if let Some(next_rx) = reconnect_transport(
                            &config,
                            &transport,
                            &session,
                            &account,
                            &access_token,
                            &desired_channels,
                            &connected,
                            &reconnect_attempts,
                            &login_retry_after_ms,
                            &intentional_close,
                            &reconnect_tx,
                        )
                        .await
                        {
                            rx = next_rx;
                            continue;
                        }
                        break;
                    }
                    TransportEvent::Disconnected => {
                        connected.store(false, Ordering::SeqCst);
                        if let Ok(mut guard) = session.lock() {
                            guard.reset();
                        }
                        fail_place_outcome_waiters(
                            &place_outcomes,
                            "connection lost while waiting for order confirmation",
                        );
                        fail_encrypted_ack_waiters(
                            &encrypted_ack_waiters,
                            "connection lost while waiting for encrypted command ack",
                        );
                        let _ = reconnect_tx.send(ReconnectEvent::Disconnected).await;
                        if let Some(next_rx) = reconnect_transport(
                            &config,
                            &transport,
                            &session,
                            &account,
                            &access_token,
                            &desired_channels,
                            &connected,
                            &reconnect_attempts,
                            &login_retry_after_ms,
                            &intentional_close,
                            &reconnect_tx,
                        )
                        .await
                        {
                            rx = next_rx;
                            continue;
                        }
                        break;
                    }
                    TransportEvent::AuthResult(payload) => {
                        tracing::debug!(?payload, "ignoring late auth_result");
                    }
                    TransportEvent::HpkeSetupReply {
                        conn_id,
                        established,
                    } => {
                        tracing::debug!(conn_id, established, "hpke setup reply already applied");
                    }
                }
            }
        }));
    }

    // ------------------------------------------------------------------
    // Helpers
    // ------------------------------------------------------------------

    /// After a disconnect, give auto-reconnect up to one command timeout so
    /// place recovery can query Get Order instead of failing on a dead socket.
    async fn wait_for_reconnect(&self) {
        if self.connected.load(Ordering::SeqCst)
            || !self.config.auto_reconnect
            || self.intentional_close.load(Ordering::SeqCst)
        {
            return;
        }
        let deadline = tokio::time::Instant::now() + self.config.transport.command_timeout;
        while !self.connected.load(Ordering::SeqCst) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// One Get waits until HPKE is up again (rekey or reconnect). It does not send.
    async fn wait_for_session(&self) {
        let deadline = tokio::time::Instant::now() + self.config.transport.command_timeout;
        while tokio::time::Instant::now() < deadline {
            if self.ensure_ready().is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn ensure_ready(&self) -> Result<(), GodarkError> {
        if !self.connected.load(Ordering::SeqCst) {
            return Err(GodarkError::Connection("Not connected".into()));
        }
        if self.account.lock().ok().and_then(|guard| *guard).is_none() {
            return Err(GodarkError::Connection("Not authenticated".into()));
        }
        let session = self
            .session
            .lock()
            .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?;
        if !session.is_established() {
            return Err(GodarkError::Session("HPKE session not established".into()));
        }
        Ok(())
    }

    fn current_account(&self) -> Result<AccountId, GodarkError> {
        self.account
            .lock()
            .map_err(|_| GodarkError::Connection("User id mutex poisoned".into()))?
            .ok_or_else(|| GodarkError::Connection("Not authenticated".into()))
    }

    fn current_account_bytes(&self) -> Vec<u8> {
        self.account
            .lock()
            .ok()
            .and_then(|g| *g)
            .map(|u| u.as_bytes().to_vec())
            .unwrap_or_default()
    }

    fn resolve_symbol(&self, symbol: &str) -> Result<u64, GodarkError> {
        self.config.symbol_map.get(symbol).copied().ok_or_else(|| {
            GodarkError::Config(format!(
                "Unknown symbol '{symbol}'. Known: {:?}",
                self.config.symbol_map.keys().collect::<Vec<_>>()
            ))
        })
    }

    fn resolve_decimals(&self, symbol_id: u64) -> crate::decimals::InstrumentDecimals {
        self.config
            .instrument_decimals
            .get(&symbol_id)
            .copied()
            .unwrap_or(crate::decimals::InstrumentDecimals::FALLBACK)
    }
}

impl Drop for GodarkClient {
    fn drop(&mut self) {
        self.intentional_close.store(true, Ordering::SeqCst);
        self.connected.store(false, Ordering::SeqCst);
        fail_place_outcome_waiters(
            &self.place_outcomes,
            "client dropped while waiting for order confirmation",
        );
        fail_encrypted_ack_waiters(
            &self.encrypted_ack_waiters,
            "client dropped while waiting for encrypted command ack",
        );
        if let Some(h) = self.event_handle.take() {
            h.abort();
        }
    }
}

impl std::fmt::Debug for GodarkClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GodarkClient")
            .field("config", &self.config)
            .field("account", &self.account())
            .field("connected", &self.is_connected())
            .field("access_token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

fn timestamp_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

/// Legacy opaque `api_key` sent as the WebSocket login token.
///
/// API-key clients do not use this path: they Ed25519-sign `GET /ws/v1` and
/// send the API key id, timestamp, and signature.
async fn resolve_ws_login_token(config: &GodarkConfig) -> Result<String, GodarkError> {
    if config.auth_token.is_empty() {
        return Err(GodarkError::Config(
            "missing WebSocket login credentials".into(),
        ));
    }
    Ok(config.auth_token.clone())
}

async fn establish_transport_connection(
    config: &GodarkConfig,
    transport: &Arc<AsyncMutex<EdgeTransport>>,
    session: &Arc<Mutex<CryptoSession>>,
    account_slot: &Arc<Mutex<Option<AccountId>>>,
    access_token: &Arc<Mutex<Option<String>>>,
    login_retry_after_ms: &AtomicU64,
) -> Result<mpsc::Receiver<TransportEvent>, GodarkError> {
    let signed = match config.api_key_id.as_ref().zip(config.private_key.as_ref()) {
        Some((id, pem)) => {
            let key = <ed25519_dalek::SigningKey as ed25519_dalek::pkcs8::DecodePrivateKey>::from_pkcs8_pem(pem)
                .map_err(|e| GodarkError::Config(format!("invalid Ed25519 private key: {e}")))?;
            Some((id.clone(), key))
        }
        None => None,
    };
    let login_token = if signed.is_none() {
        resolve_ws_login_token(config).await?
    } else {
        String::new()
    };
    {
        let mut slot = access_token
            .lock()
            .map_err(|_| GodarkError::Session("access token mutex poisoned".into()))?;
        *slot = if login_token.is_empty() {
            None
        } else {
            Some(login_token.clone())
        };
    }
    let clear_token = || {
        if let Ok(mut slot) = access_token.lock() {
            *slot = None;
        }
    };

    let mut transport = transport.lock().await;
    if let Err(err) = transport.connect().await {
        clear_token();
        return Err(err);
    }

    let auth_result = match if let Some((id, key)) = signed {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| GodarkError::Authentication(e.to_string()))?
            .as_millis() as i64;
        let sig = crate::rest_transport::sign_request(&key, ts, "GET", "/ws/v1", b"");
        transport.authenticate_signed(&id, ts, &sig).await
    } else {
        transport.authenticate(&login_token).await
    } {
        Ok(result) => result,
        Err(err) => {
            transport.disconnect().await;
            clear_token();
            return Err(err);
        }
    };
    if auth_result.get("success").and_then(|v| v.as_bool()) != Some(true) {
        if let Some(ms) = auth_result.get("retry_after_ms").and_then(|v| v.as_u64()) {
            login_retry_after_ms.store(ms, Ordering::SeqCst);
        }
        transport.disconnect().await;
        clear_token();
        let err = auth_result
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("authentication failed");
        return Err(GodarkError::Authentication(err.to_string()));
    }

    let uid = parse_account_from_auth(&auth_result).or_else(|_| {
        config.account.ok_or_else(|| {
            clear_token();
            GodarkError::Authentication(
                "auth response has no account and none configured \
                     (set GODARK_ACCOUNT or pass .account() to the builder)"
                    .into(),
            )
        })
    })?;

    {
        let mut guard = account_slot
            .lock()
            .map_err(|_| GodarkError::Connection("User id mutex poisoned".into()))?;
        *guard = Some(uid);
    }

    if let Err(err) = setup_hpke_session_with_transport(
        &uid,
        parse_conn_id_from_auth(&auth_result).inspect_err(|_| clear_token())?,
        config,
        &transport,
        session,
    )
    .await
    {
        transport.disconnect().await;
        clear_token();
        if let Ok(mut guard) = account_slot.lock() {
            *guard = None;
        }
        return Err(err);
    }

    match transport.take_event_receiver() {
        Some(rx) => Ok(rx),
        None => {
            clear_token();
            Err(GodarkError::Session(
                "No event receiver after connect".into(),
            ))
        }
    }
}

async fn setup_hpke_session_with_transport(
    account: &AccountId,
    conn_id: u64,
    config: &GodarkConfig,
    transport: &EdgeTransport,
    session: &Arc<Mutex<CryptoSession>>,
) -> Result<(), GodarkError> {
    let pin_hex = config.hpke_static_public_key_hex.as_deref().ok_or_else(|| {
        GodarkError::Config(
            "HPKE static public key unset; pass .hpke_static_public_key_hex() or set GDX_HPKE_STATIC_PUBLIC_KEY".into(),
        )
    })?;
    let remote_static = parse_pinned_static_public_key(pin_hex)?;
    let encapped = {
        let mut sess = session
            .lock()
            .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?;
        sess.setup(&remote_static, *account, conn_id)?
    };
    let frame = wire::encode_hpke_setup(account.as_bytes(), conn_id, &encapped);
    let reply =
        match tokio::time::timeout(HPKE_SETUP_TIMEOUT, transport.send_hpke_setup(frame)).await {
            Ok(Ok(reply)) => reply,
            Ok(Err(err)) => {
                if let Ok(mut sess) = session.lock() {
                    sess.abort_setup();
                }
                return Err(err);
            }
            Err(_) => {
                if let Ok(mut sess) = session.lock() {
                    sess.abort_setup();
                }
                return Err(GodarkError::Session("HPKE setup timed out".into()));
            }
        };
    let reply_conn_id = reply
        .get("conn_id")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    if reply_conn_id != conn_id {
        if let Ok(mut sess) = session.lock() {
            sess.abort_setup();
        }
        return Err(GodarkError::Session(format!(
            "HPKE setup conn_id mismatch: expected {conn_id}, got {reply_conn_id}"
        )));
    }
    if reply.get("established").and_then(|v| v.as_bool()) != Some(true) {
        if let Ok(mut sess) = session.lock() {
            sess.abort_setup();
        }
        return Err(GodarkError::Session("HPKE setup not established".into()));
    }
    {
        let mut sess = session
            .lock()
            .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?;
        sess.establish()?;
    }
    tracing::info!("HPKE session established (conn_id={conn_id})");
    Ok(())
}

fn parse_conn_id_from_auth(msg: &Value) -> Result<u64, GodarkError> {
    msg.get("conn_id")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .filter(|id| *id != 0)
        .ok_or_else(|| GodarkError::Session("login response missing conn_id".into()))
}

async fn resubscribe_desired_channels(
    transport: &Arc<AsyncMutex<EdgeTransport>>,
    desired_channels: &Arc<Mutex<HashSet<String>>>,
) -> Result<(), GodarkError> {
    let channels = desired_channels
        .lock()
        .map_err(|_| GodarkError::Connection("Desired channel mutex poisoned".into()))?
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    if channels.is_empty() {
        return Ok(());
    }

    transport
        .lock()
        .await
        .send_subscribe(&channels, "subscribe")
        .await
}

#[allow(clippy::too_many_arguments)]
async fn reconnect_transport(
    config: &GodarkConfig,
    transport: &Arc<AsyncMutex<EdgeTransport>>,
    session: &Arc<Mutex<CryptoSession>>,
    account_slot: &Arc<Mutex<Option<AccountId>>>,
    access_token: &Arc<Mutex<Option<String>>>,
    desired_channels: &Arc<Mutex<HashSet<String>>>,
    connected: &Arc<AtomicBool>,
    reconnect_attempts: &Arc<AtomicU32>,
    login_retry_after_ms: &Arc<AtomicU64>,
    intentional_close: &Arc<AtomicBool>,
    reconnect_tx: &mpsc::Sender<ReconnectEvent>,
) -> Option<mpsc::Receiver<TransportEvent>> {
    if !config.auto_reconnect || intentional_close.load(Ordering::SeqCst) {
        return None;
    }

    loop {
        if intentional_close.load(Ordering::SeqCst) {
            return None;
        }

        let prev = reconnect_attempts.fetch_add(1, Ordering::SeqCst);
        let retry_after = Duration::from_millis(login_retry_after_ms.swap(0, Ordering::SeqCst));
        let delay = reconnect_backoff_delay(prev, retry_after);
        let _ = reconnect_tx
            .send(ReconnectEvent::Attempting {
                attempt: prev.saturating_add(1),
                delay,
            })
            .await;
        tracing::warn!("Rust client disconnected; reconnecting in {:?}", delay);
        tokio::time::sleep(delay).await;

        if intentional_close.load(Ordering::SeqCst) {
            return None;
        }

        {
            let mut guard = transport.lock().await;
            *guard =
                EdgeTransport::new(&config::ws_url(&config.base_url), config.transport.clone());
        }

        match establish_transport_connection(
            config,
            transport,
            session,
            account_slot,
            access_token,
            login_retry_after_ms,
        )
        .await
        {
            Ok(rx) => {
                if let Err(err) = resubscribe_desired_channels(transport, desired_channels).await {
                    connected.store(false, Ordering::SeqCst);
                    let _ = reconnect_tx
                        .send(ReconnectEvent::Failed {
                            error: err.to_string(),
                        })
                        .await;
                    tracing::warn!("Rust client resubscribe failed after reconnect: {err:?}");
                    continue;
                }
                reconnect_attempts.store(0, Ordering::SeqCst);
                connected.store(true, Ordering::SeqCst);
                let _ = reconnect_tx.send(ReconnectEvent::Reconnected).await;
                tracing::info!("Rust client reconnected");
                return Some(rx);
            }
            Err(err) => {
                connected.store(false, Ordering::SeqCst);
                let _ = reconnect_tx
                    .send(ReconnectEvent::Failed {
                        error: err.to_string(),
                    })
                    .await;
                tracing::warn!("Rust client reconnect attempt failed: {err:?}");
            }
        }
    }
}

enum DecodedPush {
    Order(OrderUpdate),
    PositionsSnapshot(PositionsSnapshot),
    OpenOrdersSnapshot(OpenOrdersSnapshot),
    SystemHealth(SystemHealthUpdate),
    Balance(BalanceUpdate),
    FundingRate(FundingRateUpdate),
    AccountMargin(AccountMarginUpdate),
    BalanceAndPosition {
        balance: Option<BalanceUpdate>,
        positions: Option<PositionsSnapshot>,
    },
    LeverageSettings(LeverageSettings),
    Ignored,
}

fn decrypt_push_plaintext(
    session: &Arc<Mutex<CryptoSession>>,
    account_slot: &Arc<Mutex<Option<AccountId>>>,
    msg: &Value,
) -> Result<Vec<u8>, GodarkError> {
    let ct_b64 = msg
        .get("encrypted_body")
        .and_then(|v| v.as_str())
        .ok_or_else(|| GodarkError::Encryption("missing encrypted_body".into()))?;
    let ct = BASE64
        .decode(ct_b64)
        .map_err(|e| GodarkError::Encryption(format!("base64 decode: {e}")))?;
    let nonce =
        json_u64(msg, "nonce").ok_or_else(|| GodarkError::Encryption("missing nonce".into()))?;
    let account_bytes = account_slot
        .lock()
        .ok()
        .and_then(|g| *g)
        .map(|u| u.as_bytes().to_vec())
        .unwrap_or_default();
    let message_type = msg
        .get("message_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| GodarkError::Encryption("missing message_type".into()))?;
    let message_type = normalize_message_type(message_type);
    let fencing_epoch = json_u64(msg, "fencing_epoch").unwrap_or_default();
    let conn_id = json_u64(msg, "conn_id").unwrap_or_else(|| {
        session
            .lock()
            .ok()
            .and_then(|s| s.conn_id())
            .unwrap_or_default()
    });

    let corr_bytes = response_correlation_id_bytes(msg);
    let session_seq = json_u64(msg, "session_seq").unwrap_or_default();
    let aad = proto_bridge::build_response_header_aad(
        &account_bytes,
        &message_type,
        ct.len() as u32,
        nonce,
        fencing_epoch,
        &corr_bytes,
        session_seq,
        conn_id,
    );

    session
        .lock()
        .map_err(|_| GodarkError::Session("Session mutex poisoned".into()))?
        .decrypt_push(nonce, &aad, &ct)
        .map_err(|e| GodarkError::Encryption(format!("Failed to decrypt push: {e}")))
}

fn decode_decrypted_push(message_type: &str, plaintext: &[u8]) -> Result<DecodedPush, GodarkError> {
    let message_type = normalize_message_type(message_type);
    let message_type = message_type.as_str();
    if message_type.ends_with("ack") {
        return Ok(DecodedPush::Ignored);
    }

    if message_type == "open_orders_snapshot" {
        if let Ok(proto_bridge::NodeResponseKind::OpenOrdersSnapshot(snapshot)) =
            proto_bridge::parse_node_response_with_expected(plaintext, Some("open_orders_snapshot"))
        {
            return Ok(DecodedPush::OpenOrdersSnapshot(snapshot));
        }
    }

    match proto_bridge::parse_sequencer_to_edge_message(plaintext, message_type)? {
        EdgeMessage::OrderUpdate(update) => Ok(DecodedPush::Order(update)),
        EdgeMessage::PositionsSnapshot(snap) => Ok(DecodedPush::PositionsSnapshot(snap)),
        EdgeMessage::SystemHealth(h) => Ok(DecodedPush::SystemHealth(h)),
        EdgeMessage::BalanceUpdate(b) => Ok(DecodedPush::Balance(b)),
        EdgeMessage::FundingRateUpdate(f) => Ok(DecodedPush::FundingRate(f)),
        EdgeMessage::AccountMarginUpdate(a) => Ok(DecodedPush::AccountMargin(a)),
        EdgeMessage::BalanceAndPosition { balance, positions } => {
            Ok(DecodedPush::BalanceAndPosition { balance, positions })
        }
        EdgeMessage::LeverageSettings(settings) => Ok(DecodedPush::LeverageSettings(settings)),
        EdgeMessage::Unknown => Ok(DecodedPush::Ignored),
    }
}

/// A batch command answered with a plain `ack` was rejected as a whole. Its
/// bytes are an `AckMessage`, not the batch ack, so they must not be decoded
/// as an (empty) batch result.
fn reject_plain_ack_reply(
    msg: &Value,
    plaintext: &[u8],
    expected: &str,
) -> Result<(), GodarkError> {
    let message_type = msg
        .get("message_type")
        .and_then(|v| v.as_str())
        .unwrap_or(expected);
    if normalize_message_type(message_type) != "ack" {
        return Ok(());
    }
    match proto_bridge::parse_node_response(plaintext)? {
        proto_bridge::NodeResponseKind::Ack {
            success: false,
            error_code,
            reject_text,
            ..
        } => Err(crate::order_error_code::make_order_error_from_code(
            error_code,
            reject_text.as_deref(),
        )),
        other => Err(GodarkError::Order {
            message: format!("expected {expected}, got {other:?}"),
            error_code: None,
            user_message: None,
        }),
    }
}

fn command_waiter_message(message_type: &str) -> bool {
    let normalized = normalize_message_type(message_type);
    normalized == "get_order" || normalized.ends_with("_ack") || normalized == "ack"
}

/// Canonicalize docs-wire aliases before rebuilding response AAD or routing
/// command replies. The current edge emits snake_case, but older docs-wire
/// adapters emitted `MassQuoteAck` / `MASS_QUOTE_ACK`.
fn normalize_message_type(message_type: &str) -> String {
    let compact: String = message_type
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    match compact.as_str() {
        "massquoteack" => "mass_quote_ack".into(),
        "batchcancelack" => "batch_cancel_ack".into(),
        "batchmodifyack" => "batch_modify_ack".into(),
        "cancelallack" => "cancel_all_ack".into(),
        "closeallack" => "close_all_ack".into(),
        "reverseack" => "reverse_ack".into(),
        "tpslack" => "tpsl_ack".into(),
        "getorder" => "get_order".into(),
        _ => message_type.trim().replace('-', "_").to_ascii_lowercase(),
    }
}

/// Resolve a command waiter by wire or plaintext correlation.
/// A 32-char hex id and a decimal id name the same u128. A reply whose keys
/// match no waiter completes nothing, even when only one command is in flight.
fn take_encrypted_ack_waiter(
    waiters: &mut HashMap<u128, oneshot::Sender<Value>>,
    keys: [Option<u128>; 2],
) -> Option<oneshot::Sender<Value>> {
    for key in keys.into_iter().flatten().filter(|c| *c != 0) {
        if let Some(tx) = waiters.remove(&key) {
            return Some(tx);
        }
    }
    None
}

fn corr_bytes_to_u128(raw: &[u8]) -> Option<u128> {
    if raw.len() == 16 {
        let mut arr = [0u8; 16];
        arr.copy_from_slice(raw);
        // Proto body stores correlation as LE u128.
        Some(u128::from_le_bytes(arr))
    } else if raw.len() == 8 {
        let mut arr = [0u8; 8];
        arr.copy_from_slice(raw);
        Some(u128::from(u64::from_le_bytes(arr)))
    } else {
        None
    }
}

fn is_terminal_place_update(update: &OrderUpdate) -> bool {
    matches!(
        update.update_type,
        OrderUpdateType::Open
            | OrderUpdateType::Rejected
            | OrderUpdateType::Filled
            | OrderUpdateType::PartiallyFilled
            | OrderUpdateType::Cancelled
    ) || matches!(
        update.status,
        OrderStatus::Rejected
            | OrderStatus::Filled
            | OrderStatus::Cancelled
            | OrderStatus::Triggered
    )
}

fn fail_place_outcome_waiters(state: &Arc<Mutex<PlaceOutcomeState>>, message: &str) {
    let Ok(mut state) = state.lock() else {
        return;
    };
    state.recent.clear();
    let waiters = std::mem::take(&mut state.waiters);
    for waiter in waiters {
        if let Some(sender) = waiter.sender {
            let _ = sender.send(Err(GodarkError::Connection(message.to_string())));
        }
    }
}

/// Drop all pending encrypted-command oneshots. Closing the sender makes the
/// awaiting `rx` complete with `RecvError`, which `send_encrypted_command`
/// maps to a connection error — fail-fast instead of waiting out the timeout.
fn fail_encrypted_ack_waiters(
    waiters: &Arc<Mutex<HashMap<u128, oneshot::Sender<Value>>>>,
    message: &str,
) {
    let Ok(mut waiters) = waiters.lock() else {
        return;
    };
    for (_, tx) in waiters.drain() {
        let _ = tx.send(serde_json::json!({
            "type": "error",
            "message": message,
            "_unconfirmed": true
        }));
    }
}

fn observe_place_order_update(state: &Arc<Mutex<PlaceOutcomeState>>, update: &OrderUpdate) {
    if !is_terminal_place_update(update) {
        return;
    }
    let Ok(mut state) = state.lock() else {
        return;
    };
    state.recent.push_back(update.clone());
    if state.recent.len() > 64 {
        state.recent.pop_front();
    }
    if let Some(index) = state
        .waiters
        .iter()
        .position(|waiter| waiter.order_id.as_deref() == Some(update.order_id.as_str()))
    {
        if let Some(sender) = state.waiters.remove(index).sender {
            let _ = sender.send(Ok(update.clone()));
        }
    }
}

/// The edge can answer a WebSocket Get Order miss with a cleartext
/// `ORDER_NOT_FOUND` error before the sealed 2003 ack. Both are the same
/// sequencer answer, so it is the single not-found result.
fn order_not_found_as_absent(err: GodarkError) -> GodarkError {
    match err {
        GodarkError::Order {
            error_code: Some(ref code),
            ..
        } if code == "ORDER_NOT_FOUND" || code == "2003" => GodarkError::NotFound,
        other => other,
    }
}

fn parse_cleartext_system_health(msg: &Value) -> Option<SystemHealthUpdate> {
    let kind = msg.get("type").and_then(Value::as_str)?;
    if kind != "system_health" && kind != "health_report" {
        return None;
    }
    Some(SystemHealthUpdate {
        component_id: json_str(msg, "component_id").unwrap_or(kind).to_string(),
        state: msg.get("state").and_then(Value::as_i64).unwrap_or(0) as i32,
        serving: msg.get("serving").and_then(Value::as_bool).unwrap_or(true),
        cause: json_str(msg, "cause").unwrap_or("").to_string(),
        updated_at_nanos: json_u64(msg, "updated_at_nanos")
            .or_else(|| json_u64(msg, "timestamp"))
            .unwrap_or(0),
        sequence: json_u64(msg, "sequence").unwrap_or(0),
        schema_version: json_u64(msg, "schema_version").unwrap_or(0) as u32,
    })
}

fn json_str<'a>(msg: &'a Value, key: &str) -> Option<&'a str> {
    msg.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

/// Map the public plaintext `account_update` onto the balance and margin receivers.
/// A `null` summary is unknown, so it yields no balance update.
fn parse_cleartext_account_update(
    msg: &Value,
    account: AccountId,
) -> Option<(Option<BalanceUpdate>, AccountMarginUpdate)> {
    if msg.get("type").and_then(Value::as_str) != Some("account_update") {
        return None;
    }
    let timestamp = json_u64(msg, "timestamp").unwrap_or_default();
    let summary = msg.get("summary").and_then(|v| {
        if v.is_null() {
            return None;
        }
        Some(AccountSummary {
            cash_balance: json_str(v, "cash_balance").unwrap_or("0").to_string(),
            unrealized_pnl: json_str(v, "unrealized_pnl").unwrap_or("0").to_string(),
            equity: json_str(v, "equity").unwrap_or("0").to_string(),
            position_margin: json_str(v, "position_margin").unwrap_or("0").to_string(),
            order_margin: json_str(v, "order_margin").unwrap_or("0").to_string(),
            initial_margin: json_str(v, "initial_margin").unwrap_or("0").to_string(),
            maintenance_margin: json_str(v, "maintenance_margin").unwrap_or("0").to_string(),
            available: json_str(v, "available").unwrap_or("0").to_string(),
            withdrawable: json_str(v, "withdrawable").unwrap_or("0").to_string(),
            pending_withdrawals: json_str(v, "pending_withdrawals")
                .unwrap_or("0")
                .to_string(),
            realized_pnl: json_str(v, "realized_pnl").unwrap_or("0").to_string(),
        })
    });
    let balance = summary.as_ref().map(|s| BalanceUpdate {
        account,
        balance_raw: 0,
        timestamp,
        balance: s.cash_balance.clone(),
        signed_balance_8dp: 0,
        free_collateral_8dp: 0,
    });
    Some((
        balance,
        AccountSummaryUpdate {
            account,
            server_timestamp: timestamp,
            summary,
            as_of_tx: json_u64(msg, "as_of_tx").unwrap_or_default(),
        },
    ))
}

fn parse_cleartext_open_orders_snapshot(msg: &Value) -> Option<OpenOrdersSnapshot> {
    let rows = msg.get("rows").and_then(Value::as_array)?;
    Some(OpenOrdersSnapshot {
        rows: rows.iter().map(parse_open_order_row_json).collect(),
        server_timestamp: json_u64(msg, "server_timestamp").unwrap_or_default(),
        correlation_id: json_u128(msg, "correlation_id").unwrap_or_default(),
    })
}

fn parse_open_order_row_json(msg: &Value) -> OpenOrderRow {
    OpenOrderRow {
        order_id: json_string(msg, "order_id", "0"),
        symbol_id: json_u64(msg, "symbol_id").unwrap_or_default(),
        side: parse_side(msg.get("side").and_then(Value::as_str).unwrap_or("BUY")),
        order_type: parse_order_type(
            msg.get("order_type")
                .and_then(Value::as_str)
                .unwrap_or("LIMIT"),
        ),
        price: json_string(msg, "price", "0"),
        quantity: json_string(msg, "quantity", "0"),
        filled_qty: json_string(msg, "filled_qty", "0"),
        remaining_qty: json_string(msg, "remaining_qty", "0"),
        order_status: parse_order_status(
            msg.get("order_status")
                .or_else(|| msg.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("NEW"),
        ),
        time_in_force: parse_time_in_force(
            msg.get("time_in_force")
                .and_then(Value::as_str)
                .unwrap_or("GTC"),
        ),
        leverage: json_u64(msg, "leverage").unwrap_or(1) as u32,
        timestamp: json_u64(msg, "timestamp").unwrap_or_default(),
        correlation_id: json_u128(msg, "correlation_id").unwrap_or_default(),
        expiry_time: json_u64(msg, "expiry_time"),
        reduce_only: msg
            .get("reduce_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        post_only: msg
            .get("post_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        take_profit: msg
            .get("take_profit")
            .and_then(Value::as_str)
            .map(str::to_string),
        stop_loss: msg
            .get("stop_loss")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

fn parse_cleartext_order_update(msg: &Value) -> Option<OrderUpdate> {
    Some(OrderUpdate {
        order_id: json_string(msg, "order_id", ""),
        account: json_account(msg),
        symbol_id: json_u64(msg, "symbol_id").unwrap_or_default(),
        side: parse_side(msg.get("side").and_then(Value::as_str).unwrap_or("BUY")),
        status: parse_order_status(
            msg.get("order_status")
                .or_else(|| msg.get("status"))
                .and_then(Value::as_str)
                .unwrap_or("NEW"),
        ),
        update_type: parse_order_update_type(
            msg.get("message_type")
                .and_then(Value::as_str)
                .unwrap_or("OPEN"),
        ),
        price: json_string(msg, "price", "0"),
        quantity: json_string(msg, "quantity", "0"),
        filled_qty: json_string(msg, "filled_qty", "0"),
        remaining_qty: json_string(msg, "remaining_qty", "0"),
        cum_fill: json_string(msg, "cum_fill", "0"),
        cancel_reason: parse_cancel_reason(msg.get("cancel_reason").and_then(Value::as_str)),
        reject_reason: msg
            .get("reject_reason")
            .or_else(|| msg.get("reject_reason_code"))
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string())
            }),
        msg: msg
            .get("msg")
            .or_else(|| msg.get("reject_text"))
            .and_then(Value::as_str)
            .map(str::to_string),
        reduce_only: msg
            .get("reduce_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        post_only: msg
            .get("post_only")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        correlation_id: json_u128(msg, "correlation_id").unwrap_or_default(),
        timestamp: json_u64(msg, "timestamp").unwrap_or_default(),
        avg_fill_price: json_opt_decimal(msg, "avg_fill_price"),
        trading_fee: json_opt_decimal(msg, "trading_fee"),
        realized_pnl: json_opt_decimal(msg, "realized_pnl"),
        triggered_order_id: json_u64(msg, "triggered_order_id")
            .filter(|id| *id != 0)
            .map(|id| id.to_string()),
    })
}

/// Parse the base58 account from an authenticated login result.
fn parse_account_from_auth(msg: &Value) -> Result<AccountId, GodarkError> {
    if let Some(s) = msg.get("account").and_then(|v| v.as_str()) {
        return s.parse().map_err(|e| {
            GodarkError::Authentication(format!("invalid account in auth_result: {e}"))
        });
    }
    Err(GodarkError::Authentication(
        "authentication succeeded but account missing".into(),
    ))
}

fn json_account(msg: &Value) -> AccountId {
    msg.get("account")
        .and_then(Value::as_str)
        .and_then(|value| value.parse().ok())
        .unwrap_or_default()
}

/// Exact decimal string from JSON. Missing, null, empty, and non-string
/// values are `None` so prices and fees are never coerced through `f64`.
fn json_opt_decimal(msg: &Value, key: &str) -> Option<String> {
    match msg.get(key)? {
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn json_string(msg: &Value, key: &str, default: &str) -> String {
    msg.get(key)
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_f64().map(|n| n.to_string()))
        })
        .unwrap_or_else(|| default.to_string())
}

fn json_u64(msg: &Value, key: &str) -> Option<u64> {
    msg.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

fn json_u128(msg: &Value, key: &str) -> Option<u128> {
    msg.get(key).and_then(|v| {
        v.as_u64()
            .map(u128::from)
            .or_else(|| v.as_str().and_then(parse_u128_wire))
    })
}

/// Edge `correlation_id`: 32-char hex (or dashed UUID) first, otherwise decimal.
/// Matches the JS waiter (`^[0-9a-f]{32}$` before `BigInt`).
fn parse_u128_wire(raw: &str) -> Option<u128> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix("0x") {
        return u128::from_str_radix(hex, 16).ok();
    }
    let compact: String = lower.chars().filter(|c| *c != '-').collect();
    if compact.len() == 32 && compact.chars().all(|c| c.is_ascii_hexdigit()) {
        return u128::from_str_radix(&compact, 16).ok();
    }
    s.parse().ok()
}

fn response_correlation_id_bytes(msg: &Value) -> Vec<u8> {
    json_u128(msg, "correlation_id")
        .filter(|value| *value != 0)
        .map(|value| value.to_be_bytes().to_vec())
        .unwrap_or_default()
}

fn parse_side(raw: &str) -> Side {
    match raw {
        "SELL" => Side::Sell,
        _ => Side::Buy,
    }
}

fn parse_order_type(raw: &str) -> OrderType {
    match raw {
        "MARKET" => OrderType::Market,
        "PEG" => OrderType::Peg,
        "STOP_MARKET" | "STOP" => OrderType::StopMarket,
        "STOP_LIMIT" => OrderType::StopLimit,
        _ => OrderType::Limit,
    }
}

fn parse_time_in_force(raw: &str) -> TimeInForce {
    match raw {
        "IOC" => TimeInForce::Ioc,
        "FOK" => TimeInForce::Fok,
        "GTD" => TimeInForce::Gtd,
        _ => TimeInForce::Gtc,
    }
}

fn parse_order_status(raw: &str) -> OrderStatus {
    match raw {
        "PARTIALLY_FILLED" => OrderStatus::PartiallyFilled,
        "FILLED" => OrderStatus::Filled,
        "CANCELLED" => OrderStatus::Cancelled,
        "REJECTED" => OrderStatus::Rejected,
        "TRIGGERED" => OrderStatus::Triggered,
        _ => OrderStatus::New,
    }
}

fn parse_order_update_type(raw: &str) -> OrderUpdateType {
    match raw {
        "FILLED" => OrderUpdateType::Filled,
        "PARTIALLY_FILLED" => OrderUpdateType::PartiallyFilled,
        "CANCELLED" => OrderUpdateType::Cancelled,
        "REJECTED" => OrderUpdateType::Rejected,
        "MODIFIED" => OrderUpdateType::Modified,
        "CANCEL_REJECTED" => OrderUpdateType::CancelRejected,
        "MODIFY_REJECTED" => OrderUpdateType::ModifyRejected,
        _ => OrderUpdateType::Open,
    }
}

fn parse_cancel_reason(raw: Option<&str>) -> Option<CancelReason> {
    match raw {
        Some("USER_REQUESTED") => Some(CancelReason::UserRequested),
        Some("IOC_REMAINDER") => Some(CancelReason::IocRemainder),
        Some("FOK_NOT_FILLED") => Some(CancelReason::FokNotFilled),
        Some("EXPIRED") => Some(CancelReason::Expired),
        Some("SYSTEM") => Some(CancelReason::System),
        Some("ADL") => Some(CancelReason::Adl),
        Some("LIQUIDATED_CANCELED") => Some(CancelReason::LiquidatedCanceled),
        Some("MARGIN_CANCELED") => Some(CancelReason::MarginCanceled),
        Some("REDUCE_ONLY") => Some(CancelReason::ReduceOnly),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::*;
    use crate::enums::{OrderType, Side, TimeInForce};
    use crate::types::{Confirmation, ReconnectEvent};

    fn test_config() -> GodarkConfig {
        GodarkClient::builder().api_key("test").build().unwrap()
    }

    #[test]
    fn test_builder_creates_client() {
        let config = GodarkClient::builder().api_key("test").build().unwrap();
        let client = GodarkClient::new(config);
        assert!(!client.is_connected());
    }

    #[test]
    fn test_new_client_not_connected() {
        let client = GodarkClient::new(test_config());
        assert!(!client.is_connected());
        assert!(client.account().is_none());
    }

    #[tokio::test]
    async fn test_place_outcome_waiter_handles_push_before_ack() {
        let client = GodarkClient::new(test_config());
        let (token, receiver) = client.register_place_outcome_waiter().unwrap();
        let update = OrderUpdate {
            order_id: "42".into(),
            account: AccountId::default(),
            symbol_id: 1,
            side: Side::Buy,
            status: OrderStatus::New,
            update_type: OrderUpdateType::Open,
            price: "1".into(),
            quantity: "1".into(),
            filled_qty: "0".into(),
            remaining_qty: "1".into(),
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
        };
        observe_place_order_update(&client.place_outcomes, &update);
        let got = client
            .await_place_outcome("42", token, receiver)
            .await
            .unwrap();
        assert_eq!(got, update);
    }

    #[tokio::test]
    async fn test_place_outcome_waiter_disconnect_clears_cache() {
        let client = GodarkClient::new(test_config());
        let (token, receiver) = client.register_place_outcome_waiter().unwrap();
        {
            let mut state = client.place_outcomes.lock().unwrap();
            state
                .waiters
                .iter_mut()
                .find(|w| w.token == token)
                .unwrap()
                .order_id = Some("99".into());
            state.recent.push_back(OrderUpdate {
                order_id: "99".into(),
                account: AccountId::default(),
                symbol_id: 1,
                side: Side::Buy,
                status: OrderStatus::New,
                update_type: OrderUpdateType::Open,
                price: "1".into(),
                quantity: "1".into(),
                filled_qty: "0".into(),
                remaining_qty: "1".into(),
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
            });
        }
        fail_place_outcome_waiters(&client.place_outcomes, "disconnected while waiting");
        let err = receiver.await.unwrap().unwrap_err();
        assert!(matches!(err, GodarkError::Connection(ref m) if m.contains("disconnected")));
        let state = client.place_outcomes.lock().unwrap();
        assert!(state.waiters.is_empty());
        assert!(state.recent.is_empty());
    }

    #[tokio::test]
    async fn test_fail_encrypted_ack_waiters_cancels_pending() {
        let client = GodarkClient::new(test_config());
        let (tx, rx) = oneshot::channel();
        {
            let mut waiters = client.encrypted_ack_waiters.lock().unwrap();
            waiters.insert(0xabcdu128, tx);
        }
        fail_encrypted_ack_waiters(
            &client.encrypted_ack_waiters,
            "disconnected while waiting for encrypted command ack",
        );
        assert!(
            client.encrypted_ack_waiters.lock().unwrap().is_empty(),
            "map must be cleared"
        );
        let value = rx.await.expect("waiter receives the invalidation");
        assert_eq!(value["_unconfirmed"], true);
        assert_eq!(
            value["message"],
            "disconnected while waiting for encrypted command ack"
        );
    }

    #[test]
    fn dropped_callers_remove_their_waiters() {
        let client = GodarkClient::new(test_config());
        let (tx, _rx) = oneshot::channel();
        client.encrypted_ack_waiters.lock().unwrap().insert(7, tx);
        drop(AckWaiterGuard {
            waiters: &client.encrypted_ack_waiters,
            key: 7,
        });
        assert!(client.encrypted_ack_waiters.lock().unwrap().is_empty());

        let (token, _receiver) = client.register_place_outcome_waiter().unwrap();
        drop(PlaceWaiterGuard {
            state: &client.place_outcomes,
            token,
        });
        assert!(client.place_outcomes.lock().unwrap().waiters.is_empty());
    }

    #[test]
    fn test_confirmation_default_is_book() {
        assert_eq!(Confirmation::default(), Confirmation::Book);
    }

    #[test]
    fn test_is_terminal_place_update_covers_fill_states() {
        let base = OrderUpdate {
            order_id: "1".into(),
            account: AccountId::default(),
            symbol_id: 1,
            side: Side::Buy,
            status: OrderStatus::New,
            update_type: OrderUpdateType::Modified,
            price: "1".into(),
            quantity: "1".into(),
            filled_qty: "0".into(),
            remaining_qty: "1".into(),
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
        };
        assert!(!is_terminal_place_update(&base));
        for update_type in [
            OrderUpdateType::Open,
            OrderUpdateType::Rejected,
            OrderUpdateType::Filled,
            OrderUpdateType::PartiallyFilled,
            OrderUpdateType::Cancelled,
        ] {
            let mut u = base.clone();
            u.update_type = update_type;
            assert!(is_terminal_place_update(&u));
        }
    }

    #[test]
    fn test_place_order_terminal_timeout_rejects_zero() {
        let err = GodarkClient::builder()
            .api_key("k")
            .place_order_terminal_timeout(Duration::ZERO)
            .build()
            .unwrap_err();
        assert!(matches!(err, GodarkError::Config(ref m) if m.contains("greater than zero")));
    }

    #[test]
    fn get_order_cleartext_not_found_is_the_not_found_result() {
        for code in ["ORDER_NOT_FOUND", "2003"] {
            let err = crate::order_error_code::make_order_error_from_json(
                Some("order not found".into()),
                Some(code.into()),
            );
            assert!(matches!(
                order_not_found_as_absent(err),
                GodarkError::NotFound
            ));
        }
        let other = crate::order_error_code::make_order_error_from_json(
            Some("busy".into()),
            Some("SEQUENCER_BUSY".into()),
        );
        assert!(matches!(
            order_not_found_as_absent(other),
            GodarkError::Order { .. }
        ));
    }

    #[test]
    fn test_parse_cleartext_order_update_reject_text() {
        let msg = json!({
            "order_id": "7",
            "account": "11111111111111111111111111111111",
            "symbol_id": 1,
            "side": "BUY",
            "status": "REJECTED",
            "update_type": "REJECTED",
            "price": "1",
            "quantity": "1",
            "filled_qty": "0",
            "remaining_qty": "1",
            "cum_fill": "0",
            "reject_reason": 2007,
            "reject_text": "far from mark",
            "correlation_id": 0,
            "timestamp": 1
        });
        let update = parse_cleartext_order_update(&msg).expect("parse");
        assert_eq!(update.reject_reason.as_deref(), Some("2007"));
        assert_eq!(update.msg.as_deref(), Some("far from mark"));
        assert_eq!(update.price, "1");
        assert!(update.avg_fill_price.is_none());
        assert!(update.trading_fee.is_none());
        assert!(update.realized_pnl.is_none());

        let numeric = json!({
            "order_id": "7",
            "price": "68043.125",
            "avg_fill_price": 68043.125,
            "trading_fee": -0.125,
            "realized_pnl": 12.50
        });
        let dropped = parse_cleartext_order_update(&numeric).expect("parse");
        assert!(dropped.avg_fill_price.is_none());
        assert!(dropped.trading_fee.is_none());
        assert!(dropped.realized_pnl.is_none());
        assert_eq!(dropped.price, "68043.125");
    }

    #[test]
    fn test_parse_cleartext_order_update_fill_economics() {
        let msg = json!({
            "order_id": "8",
            "price": "68000",
            "avg_fill_price": "68043.125",
            "trading_fee": "-0.125",
            "realized_pnl": "12.50"
        });
        let update = parse_cleartext_order_update(&msg).expect("parse");
        assert_eq!(update.price, "68000");
        assert_eq!(update.avg_fill_price.as_deref(), Some("68043.125"));
        assert_eq!(update.trading_fee.as_deref(), Some("-0.125"));
        assert_eq!(update.realized_pnl.as_deref(), Some("12.50"));
    }

    #[tokio::test]
    async fn test_ensure_ready_not_connected() {
        let client = GodarkClient::new(test_config());
        let err = client
            .place_order(
                "BTC-USDC-PERP",
                Side::Buy,
                OrderType::Limit,
                "1",
                Some("100"),
                TimeInForce::Gtc,
                false,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, GodarkError::Connection(ref s) if s == "Not connected"));
    }

    #[test]
    fn test_resolve_symbol_known() {
        let client = GodarkClient::new(test_config());
        assert_eq!(client.resolve_symbol("BTC-USDC-PERP").unwrap(), 1);
    }

    #[test]
    fn test_resolve_symbol_unknown() {
        let client = GodarkClient::new(test_config());
        let err = client.resolve_symbol("UNKNOWN").unwrap_err();
        assert!(matches!(err, GodarkError::Config(_)));
    }

    #[test]
    fn test_take_error_receiver() {
        let mut client = GodarkClient::new(test_config());
        assert!(client.take_error_receiver().is_some());
        assert!(client.take_error_receiver().is_none());
    }

    #[test]
    fn test_take_order_receiver() {
        let mut client = GodarkClient::new(test_config());
        assert!(client.take_order_receiver().is_some());
        assert!(client.take_order_receiver().is_none());
    }

    #[test]
    fn test_take_positions_snapshot_receiver() {
        let mut client = GodarkClient::new(test_config());
        assert!(client.take_positions_snapshot_receiver().is_some());
        assert!(client.take_positions_snapshot_receiver().is_none());
    }

    #[test]
    fn test_take_open_orders_snapshot_receiver() {
        let mut client = GodarkClient::new(test_config());
        assert!(client.take_open_orders_snapshot_receiver().is_some());
        assert!(client.take_open_orders_snapshot_receiver().is_none());
    }

    #[test]
    fn test_decode_open_orders_snapshot_is_delivered() {
        use crate::generated::sequencer::v1 as sequencer;
        use prost::Message;

        let row = sequencer::OpenOrderRow {
            order_id: 42,
            symbol_id: 7,
            side: Side::Buy.to_proto(),
            order_type: OrderType::Limit.to_proto(),
            price: "100".into(),
            quantity: "1.5".into(),
            filled_qty: "0".into(),
            remaining_qty: "1.5".into(),
            order_status: OrderStatus::New.to_proto(),
            time_in_force: TimeInForce::Gtc.to_proto(),
            leverage: 5,
            timestamp: 9,
            correlation_id: vec![],
            expiry_time: None,
            reduce_only: false,
            post_only: true,
            take_profit: Some("110".into()),
            stop_loss: Some("90".into()),
            tpsl_status: None,
            close_reason: None,
            peg_offset_bps: None,
            trigger_price: None,
        };
        let snap = sequencer::OpenOrdersSnapshot {
            rows: vec![row],
            server_timestamp: 99,
            correlation_id: 7u128.to_le_bytes().to_vec(),
            decimal_places: 0,
            error_code: None,
            reject_text: None,
        };
        match decode_decrypted_push("open_orders_snapshot", &snap.encode_to_vec())
            .expect("decode snapshot")
        {
            DecodedPush::OpenOrdersSnapshot(parsed) => {
                assert_eq!(parsed.server_timestamp, 99);
                assert_eq!(parsed.rows.len(), 1);
                assert_eq!(parsed.rows[0].order_id, "42");
                assert_eq!(parsed.rows[0].price, "100");
                assert_eq!(parsed.rows[0].take_profit.as_deref(), Some("110"));
                assert_eq!(parsed.rows[0].stop_loss.as_deref(), Some("90"));
                assert!(parsed.rows[0].post_only);
            }
            DecodedPush::Ignored => panic!("open_orders_snapshot was parsed and dropped"),
            _ => panic!("expected OpenOrdersSnapshot"),
        }
    }

    #[tokio::test]
    async fn test_place_order_when_disconnected() {
        let client = GodarkClient::new(test_config());
        let err = client
            .place_order(
                "BTC-USDC-PERP",
                Side::Buy,
                OrderType::Market,
                "0.1",
                None,
                TimeInForce::Ioc,
                false,
                None,
                None,
            )
            .await
            .unwrap_err();
        match err {
            GodarkError::Connection(msg) => assert_eq!(msg, "Not connected"),
            other => panic!("expected Connection error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_cancel_order_when_disconnected() {
        let client = GodarkClient::new(test_config());
        let err = client
            .cancel_order("12345", "BTC-USDC-PERP")
            .await
            .unwrap_err();
        assert!(matches!(err, GodarkError::Connection(_)));
    }

    #[tokio::test]
    async fn test_modify_order_when_disconnected() {
        let client = GodarkClient::new(test_config());
        let err = client
            .modify_order("12345", "BTC-USDC-PERP", Some("100"), None, None)
            .await
            .unwrap_err();
        assert!(matches!(err, GodarkError::Connection(_)));
    }

    #[tokio::test]
    async fn test_start_event_loop_routes_order_updates() {
        let mut client = GodarkClient::new(test_config());
        let mut order_rx = client.take_order_receiver().expect("order receiver");
        let (event_tx, event_rx) = mpsc::channel(8);

        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::OrderUpdate(json!({
                "type": "order_update",
                "order_id": "42",
                "account": "11111111111111111111111111111111",
                "symbol_id": 1,
                "side": "SELL",
                "order_status": "PARTIALLY_FILLED",
                "message_type": "PARTIALLY_FILLED",
                "price": "101.5",
                "quantity": "2",
                "filled_qty": "1",
                "remaining_qty": "1",
                "cum_fill": "1",
                "cancel_reason": "USER_REQUESTED",
                "correlation_id": "99",
                "timestamp": 123,
                "avg_fill_price": "68043.125",
                "trading_fee": "-0.125",
                "realized_pnl": "12.50"
            })))
            .await
            .expect("send event");

        let update = tokio::time::timeout(Duration::from_millis(100), order_rx.recv())
            .await
            .expect("receive timeout")
            .expect("order update");

        assert_eq!(update.order_id, "42");
        assert_eq!(update.account, AccountId::default());
        assert_eq!(update.symbol_id, 1);
        assert_eq!(update.side, Side::Sell);
        assert_eq!(update.status, OrderStatus::PartiallyFilled);
        assert_eq!(update.update_type, OrderUpdateType::PartiallyFilled);
        assert_eq!(update.cancel_reason, Some(CancelReason::UserRequested));
        assert_eq!(update.correlation_id, 99);
        assert_eq!(update.timestamp, 123);
        assert_eq!(update.price, "101.5");
        assert_eq!(update.avg_fill_price.as_deref(), Some("68043.125"));
        assert_eq!(update.trading_fee.as_deref(), Some("-0.125"));
        assert_eq!(update.realized_pnl.as_deref(), Some("12.50"));
    }

    #[tokio::test]
    async fn test_start_event_loop_routes_open_orders_snapshot() {
        let mut client = GodarkClient::new(test_config());
        let mut snap_rx = client
            .take_open_orders_snapshot_receiver()
            .expect("snapshot receiver");
        let (event_tx, event_rx) = mpsc::channel(8);
        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::OpenOrdersSnapshot(json!({
                "type": "open_orders_snapshot",
                "server_timestamp": 11,
                "correlation_id": "7",
                "rows": [{
                    "order_id": "42",
                    "symbol_id": 1,
                    "side": "BUY",
                    "order_type": "LIMIT",
                    "price": "100",
                    "quantity": "1",
                    "filled_qty": "0",
                    "remaining_qty": "1",
                    "order_status": "NEW",
                    "time_in_force": "GTC",
                    "leverage": 2,
                    "timestamp": 3,
                    "correlation_id": "8",
                    "take_profit": "120",
                    "stop_loss": "80",
                    "post_only": true
                }]
            })))
            .await
            .expect("send event");

        let snap = tokio::time::timeout(Duration::from_millis(200), snap_rx.recv())
            .await
            .expect("receive timeout")
            .expect("snapshot");
        assert_eq!(snap.server_timestamp, 11);
        assert_eq!(snap.correlation_id, 7);
        assert_eq!(snap.rows.len(), 1);
        assert_eq!(snap.rows[0].order_id, "42");
        assert_eq!(snap.rows[0].take_profit.as_deref(), Some("120"));
        assert_eq!(snap.rows[0].stop_loss.as_deref(), Some("80"));
        assert!(snap.rows[0].post_only);
    }

    #[tokio::test]
    async fn test_start_event_loop_routes_account_update() {
        let mut client = GodarkClient::new(test_config());
        let mut bal_rx = client.take_balance_receiver().expect("balance");
        let mut mar_rx = client.take_account_margin_receiver().expect("margin");
        let (event_tx, event_rx) = mpsc::channel(8);
        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::AccountUpdate(json!({
                "type": "account_update",
                "timestamp": "42",
                "summary": {
                    "cash_balance": "10.5",
                    "available": "7",
                    "order_margin": "1",
                    "equity": "10.5",
                    "unrealized_pnl": "0",
                    "position_margin": "0",
                    "initial_margin": "0",
                    "maintenance_margin": "0",
                    "withdrawable": "0",
                    "pending_withdrawals": "0",
                    "realized_pnl": "0"
                }
            })))
            .await
            .expect("send");
        let bal = tokio::time::timeout(Duration::from_millis(200), bal_rx.recv())
            .await
            .expect("balance timeout")
            .expect("balance");
        let mar = tokio::time::timeout(Duration::from_millis(200), mar_rx.recv())
            .await
            .expect("margin timeout")
            .expect("margin");
        assert_eq!(bal.balance, "10.5");
        assert_eq!(bal.timestamp, 42);
        let summary = mar.summary.expect("summary");
        assert_eq!(summary.available, "7");
        assert_eq!(summary.order_margin, "1");
        assert_eq!(summary.cash_balance, "10.5");
        assert_eq!(mar.server_timestamp, 42);

        event_tx
            .send(TransportEvent::AccountUpdate(json!({
                "type": "account_update",
                "account_mode": "CLASSIC",
                "quote": "USDC",
                "summary": null,
                "balances": [],
                "timestamp": "43"
            })))
            .await
            .expect("send null summary");
        let unknown = tokio::time::timeout(Duration::from_millis(200), mar_rx.recv())
            .await
            .expect("margin timeout")
            .expect("margin");
        assert!(unknown.summary.is_none(), "null summary is unknown");
        assert_eq!(unknown.server_timestamp, 43);
        assert!(
            bal_rx.try_recv().is_err(),
            "a null summary must not publish a zero balance"
        );
    }

    #[tokio::test]
    async fn test_start_event_loop_routes_system_health() {
        let mut client = GodarkClient::new(test_config());
        let mut rx = client.take_system_health_receiver().expect("health");
        let (event_tx, event_rx) = mpsc::channel(4);
        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::SystemHealth(json!({
                "type": "system_health",
                "component_id": "sequencer",
                "serving": true,
                "timestamp": "77"
            })))
            .await
            .expect("send");
        let health = tokio::time::timeout(Duration::from_millis(200), rx.recv())
            .await
            .expect("timeout")
            .expect("health");
        assert_eq!(health.component_id, "sequencer");
        assert!(health.serving);
        assert_eq!(health.updated_at_nanos, 77);
    }

    #[tokio::test]
    async fn test_start_event_loop_marks_client_disconnected() {
        let mut client = GodarkClient::new(test_config());
        client.connected.store(true, Ordering::SeqCst);
        let (event_tx, event_rx) = mpsc::channel(8);

        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::Disconnected)
            .await
            .expect("send event");

        tokio::time::sleep(Duration::from_millis(25)).await;
        assert!(!client.is_connected());
    }

    #[tokio::test]
    async fn test_reconnect_hook_emits_disconnected_when_auto_reconnect_off() {
        let config = GodarkClient::builder()
            .api_key("test")
            .auto_reconnect(false)
            .build()
            .unwrap();
        let mut client = GodarkClient::new(config);
        let mut reconnect_rx = client
            .take_reconnect_receiver()
            .expect("reconnect receiver");
        let (event_tx, event_rx) = mpsc::channel(8);
        client.connected.store(true, Ordering::SeqCst);
        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::Disconnected)
            .await
            .expect("send event");

        let ev = tokio::time::timeout(Duration::from_millis(200), reconnect_rx.recv())
            .await
            .expect("timeout")
            .expect("event");
        assert_eq!(ev, ReconnectEvent::Disconnected);
    }

    #[tokio::test]
    async fn test_stale_disconnect_reports_error_before_reconnect() {
        let config = GodarkClient::builder()
            .api_key("test")
            .auto_reconnect(false)
            .build()
            .unwrap();
        let mut client = GodarkClient::new(config);
        let mut error_rx = client.take_error_receiver().expect("error receiver");
        let mut reconnect_rx = client
            .take_reconnect_receiver()
            .expect("reconnect receiver");
        let (event_tx, event_rx) = mpsc::channel(8);
        client.connected.store(true, Ordering::SeqCst);
        client.start_event_loop(event_rx);

        let reason = "stale heartbeat: missed 2 heartbeat responses (limit 2)".to_string();
        event_tx
            .send(TransportEvent::StaleDisconnect {
                reason: reason.clone(),
            })
            .await
            .expect("send stale");
        event_tx
            .send(TransportEvent::Disconnected)
            .await
            .expect("send disconnected");

        let err = tokio::time::timeout(Duration::from_millis(200), error_rx.recv())
            .await
            .expect("error timeout")
            .expect("error event");
        match err {
            GodarkError::Connection(msg) => assert!(msg.contains("stale heartbeat")),
            other => panic!("expected Connection stale error, got {other:?}"),
        }

        let ev = tokio::time::timeout(Duration::from_millis(200), reconnect_rx.recv())
            .await
            .expect("reconnect timeout")
            .expect("reconnect event");
        assert_eq!(ev, ReconnectEvent::Disconnected);
    }

    #[tokio::test]
    async fn test_manual_disconnect_does_not_reconnect() {
        let config = GodarkClient::builder()
            .api_key("test")
            .auto_reconnect(true)
            .build()
            .unwrap();
        let mut client = GodarkClient::new(config);
        let mut reconnect_rx = client
            .take_reconnect_receiver()
            .expect("reconnect receiver");
        client.connected.store(true, Ordering::SeqCst);
        client.intentional_close.store(true, Ordering::SeqCst);
        let (event_tx, event_rx) = mpsc::channel(8);
        client.start_event_loop(event_rx);
        event_tx
            .send(TransportEvent::Disconnected)
            .await
            .expect("send event");

        let ev = tokio::time::timeout(Duration::from_millis(200), reconnect_rx.recv())
            .await
            .expect("timeout")
            .expect("event");
        assert_eq!(ev, ReconnectEvent::Disconnected);

        let second = tokio::time::timeout(Duration::from_millis(100), reconnect_rx.recv()).await;
        assert!(
            second.is_err(),
            "manual disconnect must not emit Attempting"
        );
    }

    #[test]
    fn correlation_hex_or_decimal_and_single_inflight_fallback() {
        let n: u128 = 0x1339_6737_5519_8158_3490_4458_1307_2284;
        let hex = format!("{n:032x}");
        assert_eq!(parse_u128_wire(&hex), Some(n));
        assert_eq!(parse_u128_wire(&n.to_string()), Some(n));
        let dashed = format!(
            "{}-{}-{}-{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        assert_eq!(parse_u128_wire(&dashed), Some(n));
        assert_eq!(parse_u128_wire("99"), Some(99));

        let (tx, _rx) = oneshot::channel();
        let mut waiters = HashMap::new();
        waiters.insert(1u128, tx);
        assert!(take_encrypted_ack_waiter(&mut waiters, [Some(99), None]).is_none());
        assert_eq!(waiters.len(), 1);

        let (a, _) = oneshot::channel();
        let (b, _) = oneshot::channel();
        let mut waiters = HashMap::new();
        waiters.insert(1u128, a);
        waiters.insert(2u128, b);
        assert!(take_encrypted_ack_waiter(&mut waiters, [Some(99), None]).is_none());
        assert_eq!(waiters.len(), 2);
        assert!(take_encrypted_ack_waiter(&mut waiters, [Some(2), None]).is_some());
        assert!(waiters.contains_key(&1));
    }

    fn applied_ack(correlation: u128) -> Vec<u8> {
        use crate::generated::sequencer::v1 as sequencer;
        use prost::Message;
        sequencer::AckMessage {
            sequence: 1,
            order_id: 77,
            correlation_id: correlation.to_le_bytes().to_vec(),
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::Applied as i32,
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    /// Seal `plaintext` as the sequencer would and wrap it in an `encrypted_push`.
    fn sealed_push(
        server: &crate::hpke::SealedSession,
        account: AccountId,
        conn_id: u64,
        nonce: u64,
        message_type: &str,
        wire_corr: u128,
        plaintext: &[u8],
    ) -> Value {
        let aad = proto_bridge::build_response_header_aad(
            account.as_bytes(),
            message_type,
            (plaintext.len() + crate::hpke::TAG_LEN) as u32,
            nonce,
            0,
            &wire_corr.to_be_bytes(),
            0,
            conn_id,
        );
        let ct = server
            .seal_s2c(&crate::hpke::nonce_from_u64(nonce), &aad, plaintext)
            .unwrap();
        json!({
            "type": "encrypted_push",
            "message_type": message_type,
            "nonce": nonce,
            "conn_id": conn_id,
            "correlation_id": format!("{wire_corr:032x}"),
            "encrypted_body": BASE64.encode(ct),
        })
    }

    #[tokio::test]
    async fn late_ack_with_different_correlation_does_not_complete_the_waiter() {
        let seq = crate::hpke::StaticKeyPair::generate().unwrap();
        let account = AccountId::from_bytes([7; AccountId::LEN]);
        let conn_id = 11;
        let mut client = GodarkClient::new(test_config());
        *client.account.lock().unwrap() = Some(account);
        let encapped = {
            let mut session = client.session.lock().unwrap();
            let enc = session.setup(seq.public_key(), account, conn_id).unwrap();
            session.establish().unwrap();
            enc
        };
        let server = crate::hpke::open_session(
            &seq,
            &encapped,
            &crate::hpke::info_for_conn(account, conn_id),
        )
        .unwrap();

        let get_order_corr: u128 = 0xAAAA_0000_0000_0000_0000_0000_0000_0001;
        let place_corr: u128 = 0xBBBB_0000_0000_0000_0000_0000_0000_0002;
        let (tx, mut get_order_rx) = oneshot::channel();
        client
            .encrypted_ack_waiters
            .lock()
            .unwrap()
            .insert(get_order_corr, tx);

        let (event_tx, event_rx) = mpsc::channel(8);
        client.start_event_loop(event_rx);

        let late_place_ack = applied_ack(place_corr);
        event_tx
            .send(TransportEvent::EncryptedPush(sealed_push(
                &server,
                account,
                conn_id,
                1,
                "ack",
                place_corr,
                &late_place_ack,
            )))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            get_order_rx.try_recv().is_err(),
            "a place ack with another correlation must not complete Get Order"
        );
        assert!(client
            .encrypted_ack_waiters
            .lock()
            .unwrap()
            .contains_key(&get_order_corr));

        let get_order_reply = applied_ack(get_order_corr);
        event_tx
            .send(TransportEvent::EncryptedPush(sealed_push(
                &server,
                account,
                conn_id,
                2,
                "ack",
                get_order_corr,
                &get_order_reply,
            )))
            .await
            .unwrap();
        let delivered = tokio::time::timeout(Duration::from_secs(1), get_order_rx)
            .await
            .expect("matching correlation completes the waiter")
            .expect("sender kept");
        assert_eq!(delivered["nonce"].as_u64(), Some(2));
    }

    #[test]
    fn json_ack_with_error_code_is_not_applied() {
        let body = json!({"success": true, "error_code": "2007"});
        let err = crate::rest_client::parse_order_ack(&body).unwrap_err();
        assert!(matches!(err, GodarkError::Order { .. }), "{err:?}");

        let client = GodarkClient::new(test_config());
        let msg = json!({"type": "ack", "success": true, "error_code": "2007"});
        let err = client.parse_order_response(&msg).unwrap_err();
        assert!(matches!(err, GodarkError::Order { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn mass_quote_reject_routes_by_body_correlation() {
        use crate::generated::sequencer::v1 as sequencer;
        use prost::Message;

        let seq = crate::hpke::StaticKeyPair::generate().unwrap();
        let account = AccountId::from_bytes([7; AccountId::LEN]);
        let conn_id = 11u64;
        let mut client = GodarkClient::new(test_config());
        *client.account.lock().unwrap() = Some(account);
        let encapped = {
            let mut session = client.session.lock().unwrap();
            let enc = session.setup(seq.public_key(), account, conn_id).unwrap();
            session.establish().unwrap();
            enc
        };
        let server = crate::hpke::open_session(
            &seq,
            &encapped,
            &crate::hpke::info_for_conn(account, conn_id),
        )
        .unwrap();

        let waiter_key: u128 = 0x1111_0000_0000_0000_0000_0000_0000_0042;
        let (tx, rx) = oneshot::channel();
        client
            .encrypted_ack_waiters
            .lock()
            .unwrap()
            .insert(waiter_key, tx);
        let (event_tx, event_rx) = mpsc::channel(4);
        client.start_event_loop(event_rx);

        let plaintext = sequencer::MassQuoteAck {
            correlation_id: waiter_key.to_le_bytes().to_vec(),
            error_code: Some(2009),
            reject_text: Some("batch rejected".into()),
            ..Default::default()
        }
        .encode_to_vec();
        let nonce = 1u64;
        let aad = proto_bridge::build_response_header_aad(
            account.as_bytes(),
            "mass_quote_ack",
            (plaintext.len() + crate::hpke::TAG_LEN) as u32,
            nonce,
            0,
            &[],
            0,
            conn_id,
        );
        let ct = server
            .seal_s2c(&crate::hpke::nonce_from_u64(nonce), &aad, &plaintext)
            .unwrap();
        event_tx
            .send(TransportEvent::EncryptedPush(json!({
                "type": "encrypted_push",
                "message_type": "mass_quote_ack",
                "nonce": nonce,
                "conn_id": conn_id,
                "correlation_id": 0,
                "encrypted_body": BASE64.encode(ct),
            })))
            .await
            .unwrap();
        let delivered = tokio::time::timeout(Duration::from_secs(1), rx)
            .await
            .expect("body correlation completes the waiter")
            .expect("sender kept");
        let err = client.parse_mass_quote_response(&delivered).unwrap_err();
        assert!(matches!(err, GodarkError::Order { .. }), "{err:?}");
    }

    #[test]
    fn ws_batch_ops_reject_a_non_applied_plain_ack() {
        use crate::generated::sequencer::v1 as sequencer;
        use prost::Message;

        let client = GodarkClient::new(test_config());
        let ack = sequencer::AckMessage {
            sequence: 3,
            correlation_id: vec![1; 16],
            reject_text: Some("price too far from oracle".into()),
            ack_outcome: Some(sequencer::AckOutcomeWire {
                kind: sequencer::AckOutcomeKind::Applied as i32,
                business_error_code: Some(2011),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec();
        let reply = json!({
            "type": "encrypted_push",
            "message_type": "ack",
            "_decrypted_plaintext": BASE64.encode(&ack),
        });
        let errors = [
            client.parse_mass_quote_response(&reply).unwrap_err(),
            client.parse_batch_cancel_response(&reply).unwrap_err(),
            client.parse_batch_modify_response(&reply).unwrap_err(),
        ];
        for err in errors {
            assert!(err.to_string().contains("oracle"), "{err:?}");
        }
    }

    #[tokio::test]
    async fn dropping_client_frees_pending_waiters() {
        let client = GodarkClient::new(test_config());
        let (_token, place_rx) = client.register_place_outcome_waiter().unwrap();
        let (tx, command_rx) = oneshot::channel();
        client.encrypted_ack_waiters.lock().unwrap().insert(9, tx);
        drop(client);
        let place = tokio::time::timeout(Duration::from_secs(1), place_rx)
            .await
            .expect("place waiter must not hang");
        assert!(matches!(place, Ok(Err(GodarkError::Connection(_)))));
        let command = tokio::time::timeout(Duration::from_secs(1), command_rx)
            .await
            .expect("command waiter must not hang")
            .expect("invalidation is delivered");
        assert_eq!(command["_unconfirmed"], true);
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let config = GodarkClient::builder()
            .api_key_id("gdk_00112233445566778899aabbccddeeff")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            )
            .build()
            .unwrap();
        let client = GodarkClient::new(config.clone());
        *client.access_token.lock().unwrap() = Some("jwt-token-value".into());
        for rendered in [format!("{config:?}"), format!("{client:?}")] {
            for secret in ["MC4CAQAw", "jwt-token-value"] {
                assert!(!rendered.contains(secret), "{secret} leaked: {rendered}");
            }
            assert!(rendered.contains("gdk_00112233445566778899aabbccddeeff"));
        }
        let builder = GodarkClient::builder()
            .api_key("legacy-token-value")
            .private_key(
                "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f
-----END PRIVATE KEY-----
",
            );
        let rendered = format!("{builder:?}");
        assert!(!rendered.contains("legacy-token-value"), "{rendered}");
        assert!(!rendered.contains("MC4CAQAw"), "{rendered}");
        let legacy = GodarkClient::builder()
            .api_key("legacy-token-value")
            .build()
            .unwrap();
        assert!(!format!("{legacy:?}").contains("legacy-token-value"));
    }

    #[tokio::test]
    async fn get_order_by_client_id_validates_before_network() {
        let client = GodarkClient::new(test_config());
        for bad in ["   ", &"a".repeat(65), "bad id!"] {
            assert!(
                matches!(
                    client.get_order_by_client_id(bad).await,
                    Err(GodarkError::InvalidInput(_))
                ),
                "{bad:?} must fail validation"
            );
        }
        assert!(matches!(
            client.get_order_by_client_id("bot-1").await,
            Err(GodarkError::Connection(_))
        ));
    }

    #[test]
    fn command_ack_classification_normalizes_documented_aliases() {
        for message_type in [
            "mass_quote_ack",
            "MassQuoteAck",
            "MASS_QUOTE_ACK",
            "batch-cancel-ack",
            "ACK",
            "GetOrder",
        ] {
            assert!(
                command_waiter_message(message_type),
                "{message_type} must route to a command waiter"
            );
        }
        assert!(!command_waiter_message("order_update"));
        assert_eq!(normalize_message_type("MassQuoteAck"), "mass_quote_ack");
        assert_eq!(normalize_message_type("MASS_QUOTE_ACK"), "mass_quote_ack");

        // Protobuf body correlations are canonically LE. Envelope correlations
        // are already parsed from their canonical BE representation before
        // reaching waiter matching; do not guess both byte orders here.
        let correlation = 0x0011_2233_4455_6677_8899_aabb_ccdd_eeff_u128;
        assert_eq!(
            corr_bytes_to_u128(&correlation.to_le_bytes()),
            Some(correlation)
        );
        assert_ne!(
            corr_bytes_to_u128(&correlation.to_be_bytes()),
            Some(correlation)
        );
    }
}
