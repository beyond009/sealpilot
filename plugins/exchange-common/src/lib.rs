//! Shared machinery of the `exchange.*` built-in plugins.
//!
//! Each plugin is a manifest plus [`plugin`]: it provides one [`ExchangeAdapter`] named after its exchange.
//! The adapter runs the `sealpilot_exchange` clients on:
//!
//! - [`KernelTransport`]: HTTPS through `ctx.http()` and WebSocket through `ctx.ws()`, so every request passes
//!   the kernel's egress checks (manifest hosts, public addresses, audit). The OKX passphrase is attached by
//!   the kernel (`SecretPlacement::Header` / `WsConn::send_with_secret`), and so is Bitget's;
//! - [`VaultKeys`]: HMACs and ES256 signatures from the vault (`secrets:sign:exchange`). The adapter holds the
//!   public API key only.
//!
//! Coinbase fills and tastytrade stock trades carry no realized result: the adapter replays them
//! ([`sealpilot_exchange::book::Book`]) and keeps the replay in the plugin's key-value store
//! (`<exchange>/book/<account>`).
//!
//! tastytrade authenticates with an OAuth refresh-token grant: the transport asks the kernel to attach an access
//! token (`SecretPlacement::OAuth2Bearer`), which the kernel mints from the stored refresh token and client
//! secret; the key check asks the kernel which scopes the grant has (`VaultHandle::oauth2_scopes`,
//! `oauth2_probe`). The plugin holds none of the three.

use std::sync::Arc;

use async_trait::async_trait;
use sealpilot_exchange::bitget::BitgetAccount;
use sealpilot_exchange::history::BinanceFutures;
use sealpilot_exchange::stream::{Event, StreamError};
use sealpilot_exchange::{
    Attach, Client, Exchange, ExchangeError, HttpRequest, HttpResponse, KeyField, Keys, OAuth2,
    ScopeProbe, Transport, WsFrame, WsLink, PASSPHRASE,
};
use sealpilot_kernel::exchange::{
    AccountView, AdapterError, Candles, CloseResult, ExOrder, ExPosition, ExStop, ExchangeAccount,
    ExchangeAdapter, HistFill, HistIncome, HistoryBatch, HistoryCursor, KeyCheck, KeyIssue,
    MarkPrice, OrderUpdate, PositionUpdate, StreamEvent,
};
use sealpilot_kernel::{
    BoxFuture, Ctx, EgressRequest, Manifest, OAuth2Grant, Plugin, Result, SecretPlacement,
    SecretRef, TokenBody, WsConn, WsMessage, SECRET_PLACEHOLDER,
};
use serde_json::Value;
use tokio::sync::mpsc;

pub use sealpilot_exchange as exchange;
pub use sealpilot_kernel as kernel;

mod history;
mod replay;

const DAY: i64 = 86_400_000;

// ------------------------------------------------------------------------------------------------- errors

fn kernel_err(e: anyhow::Error) -> ExchangeError {
    // Kernel errors never quote a secret; keep the message.
    ExchangeError::Network(format!("{e:#}"))
}

/// The library error as the adapter error, inside `anyhow`.
pub fn adapter_err(e: ExchangeError) -> anyhow::Error {
    match e {
        ExchangeError::Network(m) => AdapterError::Network(m),
        ExchangeError::Refused(m) => AdapterError::Refused(m),
        ExchangeError::Restricted => AdapterError::Restricted,
        ExchangeError::Missing(m) => AdapterError::Missing(m.into()),
    }
    .into()
}

fn stream_err(e: StreamError) -> anyhow::Error {
    match e {
        StreamError::Exchange(e) => adapter_err(e),
        StreamError::Connect(m) => AdapterError::Network(m).into(),
        StreamError::Refused(m) => AdapterError::Refused(m).into(),
        StreamError::Closed => AdapterError::Network("the receiver is gone".into()).into(),
    }
}

// --------------------------------------------------------------------------------------------- transport

/// HTTPS and WebSocket through the kernel's egress.
pub struct KernelTransport {
    ctx: Ctx,
}

impl KernelTransport {
    pub fn new(ctx: Ctx) -> KernelTransport {
        KernelTransport { ctx }
    }
}

fn field_ref(k: &dyn Keys, f: KeyField) -> SecretRef {
    SecretRef::exchange(k.account(), f.as_str())
}

/// An account's OAuth grant as the kernel takes it: the refresh token is the request's secret.
fn kernel_grant(g: &OAuth2, k: &dyn Keys) -> (SecretRef, OAuth2Grant) {
    (
        field_ref(k, g.refresh),
        OAuth2Grant {
            token_url: g.token_url.clone(),
            client_secret: g.client_secret.map(|f| field_ref(k, f)),
            client_id: None,
            scope: g.scope.clone(),
            body: if g.json {
                TokenBody::Json
            } else {
                TokenBody::Form
            },
            headers: vec![("user-agent".into(), sealpilot_exchange::USER_AGENT.into())],
        },
    )
}

#[async_trait]
impl Transport for KernelTransport {
    async fn send(
        &self,
        req: HttpRequest,
        keys: Option<&dyn Keys>,
    ) -> std::result::Result<HttpResponse, ExchangeError> {
        let method = req
            .method
            .parse()
            .map_err(|_| ExchangeError::Network("bad method".into()))?;
        let mut r = EgressRequest::new(method, req.url);
        r.headers = req.headers;
        r.body = req.body;
        if let Some(h) = req.passphrase_header {
            let k = keys.ok_or(ExchangeError::Missing("passphrase"))?;
            r = r.with_secret(
                SecretRef::exchange(k.account(), "passphrase"),
                SecretPlacement::Header(h.to_string()),
            );
        }
        if let Some(a) = req.attach {
            if r.secret.is_some() {
                return Err(ExchangeError::Missing("one attached secret per request"));
            }
            let k = keys.ok_or(ExchangeError::Missing("keys"))?;
            r = match a {
                Attach::Header { name, field } => r.with_secret(
                    field_ref(k, field),
                    SecretPlacement::Header(name.to_string()),
                ),
                Attach::OAuth2(g) => {
                    let (refresh, grant) = kernel_grant(&g, k);
                    r.with_secret(refresh, SecretPlacement::OAuth2Bearer(Box::new(grant)))
                }
            };
        }
        let res = self.ctx.http().send(r).await.map_err(kernel_err)?;
        Ok(HttpResponse {
            status: res.status,
            body: res.body.to_vec(),
        })
    }

    async fn ws(&self, url: &str) -> std::result::Result<Box<dyn WsLink>, ExchangeError> {
        let conn = self.ctx.ws().connect(url).await.map_err(kernel_err)?;
        Ok(Box::new(KernelWs(conn)))
    }

    async fn oauth2_scopes(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
    ) -> std::result::Result<Option<Vec<String>>, ExchangeError> {
        let (refresh, g) = kernel_grant(grant, keys);
        let s = self
            .ctx
            .vault()
            .oauth2_scopes(&refresh, &g)
            .await
            .map_err(kernel_err)?;
        Ok(s.scopes)
    }

    async fn oauth2_probe(
        &self,
        grant: &OAuth2,
        keys: &dyn Keys,
        scope: &str,
    ) -> std::result::Result<ScopeProbe, ExchangeError> {
        use sealpilot_kernel::ScopeProbe as K;
        let (refresh, g) = kernel_grant(grant, keys);
        Ok(
            match self
                .ctx
                .vault()
                .oauth2_probe(&refresh, &g, scope)
                .await
                .map_err(kernel_err)?
            {
                K::Granted { scopes } => ScopeProbe::Granted(scopes),
                K::Refused { error } => ScopeProbe::Refused(error),
                K::Unclear { status } => ScopeProbe::Unclear(status),
            },
        )
    }
}

struct KernelWs(WsConn);

#[async_trait]
impl WsLink for KernelWs {
    async fn send(&mut self, text: String) -> std::result::Result<(), ExchangeError> {
        self.0.send_text(text).await.map_err(kernel_err)
    }

    async fn send_login(
        &mut self,
        template: String,
        keys: &dyn Keys,
    ) -> std::result::Result<(), ExchangeError> {
        let template = template.replace(PASSPHRASE, SECRET_PLACEHOLDER);
        self.0
            .send_with_secret(
                &template,
                &SecretRef::exchange(keys.account(), "passphrase"),
            )
            .await
            .map_err(kernel_err)
    }

    async fn pong(&mut self, payload: Vec<u8>) -> std::result::Result<(), ExchangeError> {
        self.0.pong(payload).await.map_err(kernel_err)
    }

    async fn ping(&mut self, payload: Vec<u8>) -> std::result::Result<(), ExchangeError> {
        self.0.ping(payload).await.map_err(kernel_err)
    }

    async fn recv(&mut self) -> Option<std::result::Result<WsFrame, ExchangeError>> {
        Some(match self.0.recv().await? {
            Ok(WsMessage::Text(t)) => Ok(WsFrame::Text(t)),
            Ok(WsMessage::Ping(p)) => Ok(WsFrame::Ping(p)),
            Ok(WsMessage::Close) => Ok(WsFrame::Close),
            Ok(_) => Ok(WsFrame::Other),
            Err(e) => Err(kernel_err(e)),
        })
    }
}

// -------------------------------------------------------------------------------------------------- keys

/// An account's keys as the vault offers them: the public API key, and HMACs of the secret.
pub struct VaultKeys {
    ctx: Ctx,
    account: i64,
    key: String,
    /// The vault field of the secret: `secret`, or `ws_secret` for Kraken's WebSocket key.
    secret: &'static str,
}

impl VaultKeys {
    /// Reads the account's public API key (needs `secrets:sign:exchange`).
    pub async fn load(ctx: &Ctx, account: i64) -> Result<VaultKeys> {
        let key = ctx.vault().exchange_key(account).await?;
        Ok(VaultKeys {
            ctx: ctx.clone(),
            account,
            key,
            secret: "secret",
        })
    }

    /// The account's second key (Kraken's WebSocket key: `ws_key` / `ws_secret`), if it has one.
    pub async fn load_ws(ctx: &Ctx, account: i64) -> Option<VaultKeys> {
        let key = ctx.vault().exchange_ws_key(account).await.ok()?;
        Some(VaultKeys {
            ctx: ctx.clone(),
            account,
            key,
            secret: "ws_secret",
        })
    }
}

#[async_trait]
impl Keys for VaultKeys {
    fn account(&self) -> i64 {
        self.account
    }
    fn key(&self) -> &str {
        &self.key
    }
    async fn hmac_sha256(&self, msg: &[u8]) -> std::result::Result<[u8; 32], ExchangeError> {
        self.ctx
            .vault()
            .sign_hmac_sha256(&SecretRef::exchange(self.account, self.secret), msg)
            .await
            .map_err(kernel_err)
    }
    async fn hmac_sha512(&self, msg: &[u8]) -> std::result::Result<Vec<u8>, ExchangeError> {
        self.ctx
            .vault()
            .sign_hmac_sha512(&SecretRef::exchange(self.account, self.secret), msg)
            .await
            .map(|s| s.to_vec())
            .map_err(kernel_err)
    }
    async fn hmac_sha512_b64key(&self, msg: &[u8]) -> std::result::Result<Vec<u8>, ExchangeError> {
        self.ctx
            .vault()
            .sign_hmac_sha512_b64key(&SecretRef::exchange(self.account, self.secret), msg)
            .await
            .map(|s| s.to_vec())
            .map_err(kernel_err)
    }
    async fn es256(&self, msg: &[u8]) -> std::result::Result<[u8; 64], ExchangeError> {
        self.ctx
            .vault()
            .sign_es256(&SecretRef::exchange(self.account, self.secret), msg)
            .await
            .map_err(kernel_err)
    }
}

// ------------------------------------------------------------------------------------------- conversions

/// A value of one serde type as another with the same JSON shape.
pub fn convert<A: serde::Serialize, B: serde::de::DeserializeOwned>(a: &A) -> Result<B> {
    Ok(serde_json::from_value(serde_json::to_value(a)?)?)
}

fn view_of(v: sealpilot_exchange::live::AccountView) -> Result<AccountView> {
    Ok(AccountView {
        positions: v
            .positions
            .iter()
            .map(convert::<_, ExPosition>)
            .collect::<Result<_>>()?,
        stops: v
            .stops
            .iter()
            .map(convert::<_, ExStop>)
            .collect::<Result<_>>()?,
        orders: v
            .orders
            .iter()
            .map(convert::<_, ExOrder>)
            .collect::<Result<_>>()?,
    })
}

fn close_of(r: Option<sealpilot_exchange::live::CloseResult>) -> Option<CloseResult> {
    r.map(|r| CloseResult {
        pnl: r.pnl,
        liquidated: r.liquidated,
    })
}

fn dir_core(d: sealpilot_kernel::events::Dir) -> sealpilot_core::Dir {
    match d {
        sealpilot_kernel::events::Dir::Long => sealpilot_core::Dir::Long,
        sealpilot_kernel::events::Dir::Short => sealpilot_core::Dir::Short,
    }
}

/// A stream event of the library as the kernel's.
/// The stream URLs of a Kraken account at `now_ms`: the Unified WebSocket when it has a WebSocket key
/// (account kind `kraken_uws`); otherwise the Derivatives WebSocket until Kraken retires it on 1 March 2027,
/// then none (the monitor still reads positions every minute).
pub fn kraken_urls(kind: &str, now_ms: i64) -> Vec<&'static str> {
    use sealpilot_exchange::kraken;
    if kind == kraken::KIND_UWS {
        vec![kraken::KRAKEN_UWS]
    } else if now_ms < kraken::LEGACY_WS_END_MS {
        vec![kraken::KRAKEN_WS]
    } else {
        Vec::new()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn stream_event(e: Event) -> StreamEvent {
    match e {
        Event::Order(o) => StreamEvent::Order(OrderUpdate {
            ts: o.ts,
            inst: o.inst,
            side: o.side,
            status: o.status,
            kind: o.kind,
            px: o.px,
            qty: o.qty,
            filled: o.filled,
            avg: o.avg,
            reduce_only: o.reduce_only,
            pnl: o.pnl,
            liquidation: o.liquidation,
            id: o.id,
        }),
        Event::Position(p) => StreamEvent::Position(PositionUpdate {
            inst: p.inst,
            dir: p.dir.map(|d| match d {
                sealpilot_core::Dir::Long => sealpilot_kernel::events::Dir::Long,
                sealpilot_core::Dir::Short => sealpilot_kernel::events::Dir::Short,
            }),
            one_way: p.one_way,
            qty: p.qty,
            entry: p.entry,
            mark: p.mark,
            upl: p.upl,
            notional: p.notional,
            opened_ms: p.opened_ms,
        }),
        Event::AlgoChanged => StreamEvent::AlgoChanged,
        Event::NearLiquidation { inst, mark, liq } => {
            StreamEvent::NearLiquidation { inst, mark, liq }
        }
        Event::RiskLevel(level) => StreamEvent::RiskLevel { level },
        Event::AccountChanged => StreamEvent::AccountChanged,
    }
}

pub fn fills_of(fills: &[sealpilot_core::Fill]) -> Result<Vec<HistFill>> {
    fills.iter().map(convert).collect()
}

pub fn income_of(rows: &[(sealpilot_core::Income, String)]) -> Result<Vec<HistIncome>> {
    rows.iter()
        .map(|(i, tx)| {
            Ok(HistIncome {
                ts: i.ts,
                kind: convert(&i.kind)?,
                inst: i.inst.clone(),
                amount: i.amount,
                tx_id: tx.clone(),
            })
        })
        .collect()
}

pub fn trips_of(trips: &[sealpilot_core::Trip]) -> Result<Vec<Value>> {
    trips.iter().map(|t| Ok(serde_json::to_value(t)?)).collect()
}

// ----------------------------------------------------------------------------------------------- adapter

/// One exchange's adapter.
pub struct Adapter {
    ctx: Ctx,
    exchange: Exchange,
    client: Client,
    /// The e2e mock exchange answers this adapter (test builds only): no streams.
    mocked: bool,
    /// One replay of an account's Coinbase fills at a time.
    book_lock: tokio::sync::Mutex<()>,
}

impl Adapter {
    pub fn new(ctx: Ctx, exchange: Exchange) -> Adapter {
        let client = Client::with_transport(Arc::new(KernelTransport::new(ctx.clone())));
        #[cfg(feature = "e2e-mock")]
        let (client, mocked) = match e2e_mock::client(exchange) {
            Some(c) => (c, true),
            None => (client, false),
        };
        #[cfg(not(feature = "e2e-mock"))]
        let mocked = false;
        Adapter {
            ctx,
            exchange,
            client,
            mocked,
            book_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    async fn keys(&self, a: &ExchangeAccount) -> Result<VaultKeys> {
        if a.exchange != self.exchange.as_str() {
            return Err(AdapterError::Unsupported(format!(
                "a {} account on the {} adapter",
                a.exchange,
                self.exchange.as_str()
            ))
            .into());
        }
        VaultKeys::load(&self.ctx, a.id).await
    }

    fn binance(a: &ExchangeAccount) -> Result<BinanceFutures> {
        BinanceFutures::from_kind(&a.kind).ok_or_else(|| {
            AdapterError::Unsupported(format!("Binance account kind {}", a.kind)).into()
        })
    }

    fn bitget(a: &ExchangeAccount) -> Result<BitgetAccount> {
        BitgetAccount::from_kind(&a.kind).ok_or_else(|| {
            AdapterError::Unsupported(format!("Bitget account kind {}", a.kind)).into()
        })
    }

    fn urls(&self, a: &ExchangeAccount) -> Vec<&'static str> {
        use sealpilot_exchange::{bybit, coinbase, deribit, gate, hyperliquid, stream};
        match self.exchange {
            Exchange::Okx => vec![stream::OKX_PRIVATE, stream::OKX_BUSINESS],
            Exchange::Coinbase => vec![coinbase::COINBASE_WS_USER],
            Exchange::Kraken => kraken_urls(&a.kind, now_ms()),
            Exchange::Bybit => vec![bybit::BYBIT_PRIVATE],
            Exchange::Gate => vec![gate::GATE_WS],
            Exchange::Hyperliquid => vec![hyperliquid::HL_WS],
            Exchange::Binance => vec![""],
            Exchange::Bitget => match BitgetAccount::from_kind(&a.kind) {
                Some(b) => vec![b.ws_url()],
                None => Vec::new(),
            },
            Exchange::Deribit => vec![deribit::DERIBIT_WS],
            // Polled: no private stream yet.
            Exchange::Tastytrade => Vec::new(),
        }
    }
}

#[async_trait]
impl ExchangeAdapter for Adapter {
    fn exchange(&self) -> &str {
        self.exchange.as_str()
    }

    async fn check_key(&self, a: &ExchangeAccount) -> Result<KeyCheck> {
        let k = self.keys(a).await?;
        let mut c = self
            .client
            .check_key(self.exchange, &k)
            .await
            .map_err(adapter_err)?;
        if self.exchange == Exchange::Kraken {
            // The WebSocket key, if the account has one, must be read-only too.
            if let Some(ws) = VaultKeys::load_ws(&self.ctx, a.id).await {
                let w = self
                    .client
                    .kraken_ws_check(&ws)
                    .await
                    .map_err(adapter_err)?;
                c.read_only &= w.read_only;
                c.problems.extend(w.problems);
                c.account_kind = w.account_kind;
            }
        }
        Ok(KeyCheck {
            read_only: c.read_only,
            problems: c.texts(),
            issues: c
                .problems
                .iter()
                .map(|p| KeyIssue {
                    code: p.code.as_str().into(),
                    venue: p.venue.into(),
                    detail: p.detail.clone(),
                    text: p.text(),
                })
                .collect(),
            account_kind: c.account_kind,
            ip_restricted: c.ip_restricted,
        })
    }

    async fn view(&self, a: &ExchangeAccount) -> Result<AccountView> {
        let k = self.keys(a).await?;
        let ex = &self.client;
        let v = match self.exchange {
            Exchange::Okx => ex.okx_view(&k, a.id).await,
            Exchange::Bybit => ex.bybit_view(&k, a.id).await,
            Exchange::Gate => ex.gate_view(&k, a.id).await,
            Exchange::Hyperliquid => ex.hl_view(k.key(), a.id).await,
            Exchange::Binance => ex.binance_view(&k, Self::binance(a)?, a.id).await,
            Exchange::Coinbase => ex.coinbase_view(&k, a.id).await,
            Exchange::Kraken => ex.kraken_view(&k, a.id).await,
            Exchange::Bitget => ex.bitget_view(&k, Self::bitget(a)?, a.id).await,
            Exchange::Deribit => ex.deribit_view(&k, a.id).await,
            Exchange::Tastytrade => ex.tastytrade_view(&k, &a.kind, a.id).await,
        }
        .map_err(adapter_err)?;
        view_of(v)
    }

    async fn realized_since(&self, a: &ExchangeAccount, start_ms: i64, now_ms: i64) -> Result<f64> {
        let k = self.keys(a).await?;
        let ex = &self.client;
        match self.exchange {
            Exchange::Okx => ex.okx_realized_since(&k, start_ms).await,
            Exchange::Bybit => ex.bybit_realized_since(&k, start_ms, now_ms).await,
            Exchange::Gate => ex.gate_realized_since(&k, start_ms).await,
            Exchange::Hyperliquid => ex.hl_realized_since(k.key(), start_ms).await,
            Exchange::Binance => {
                ex.binance_realized_since(&k, Self::binance(a)?, start_ms, now_ms)
                    .await
            }
            Exchange::Kraken => ex.kraken_realized_since(&k, start_ms).await,
            Exchange::Coinbase | Exchange::Tastytrade => {
                let book = replay::advance(self, a, &k, now_ms).await?;
                return Ok(book.realized_since(start_ms));
            }
            Exchange::Bitget => {
                ex.bitget_realized_since(&k, Self::bitget(a)?, start_ms, now_ms)
                    .await
            }
            Exchange::Deribit => ex.deribit_realized_since(&k, start_ms, now_ms).await,
        }
        .map_err(adapter_err)
    }

    async fn close_result(
        &self,
        a: &ExchangeAccount,
        inst: &str,
        dir: sealpilot_kernel::events::Dir,
        opened_ms: i64,
        now_ms: i64,
    ) -> Result<Option<CloseResult>> {
        let k = self.keys(a).await?;
        let ex = &self.client;
        let r = match self.exchange {
            Exchange::Okx => {
                ex.okx_close_result(&k, inst, dir_core(dir), opened_ms)
                    .await
            }
            Exchange::Bybit => ex.bybit_close_result(&k, inst, opened_ms, now_ms).await,
            Exchange::Gate => {
                ex.gate_close_result(&k, inst, dir_core(dir), opened_ms)
                    .await
            }
            Exchange::Hyperliquid => ex.hl_close_result(k.key(), inst, opened_ms).await,
            Exchange::Binance => {
                ex.binance_close_result(&k, Self::binance(a)?, inst, opened_ms, now_ms)
                    .await
            }
            Exchange::Kraken => ex.kraken_close_result(&k, inst, opened_ms).await,
            Exchange::Coinbase | Exchange::Tastytrade => {
                let book = replay::advance(self, a, &k, now_ms).await?;
                Ok(book.close_result(inst, opened_ms))
            }
            Exchange::Bitget => {
                ex.bitget_close_result(&k, Self::bitget(a)?, inst, dir_core(dir), opened_ms, now_ms)
                    .await
            }
            Exchange::Deribit => {
                ex.deribit_close_result(&k, inst, dir_core(dir), opened_ms, now_ms)
                    .await
            }
        }
        .map_err(adapter_err)?;
        Ok(close_of(r))
    }

    async fn equity(&self, a: &ExchangeAccount) -> Result<Option<f64>> {
        if !matches!(
            self.exchange,
            Exchange::Okx
                | Exchange::Bitget
                | Exchange::Deribit
                | Exchange::Coinbase
                | Exchange::Kraken
                | Exchange::Tastytrade
        ) {
            return Ok(None);
        }
        let k = self.keys(a).await?;
        match self.exchange {
            Exchange::Bitget => self
                .client
                .bitget_equity(&k, Self::bitget(a)?)
                .await
                .map(Some),
            Exchange::Deribit => self.client.deribit_equity(&k).await.map(Some),
            Exchange::Coinbase => self.client.coinbase_equity(&k).await,
            Exchange::Kraken => self.client.kraken_equity(&k).await,
            Exchange::Tastytrade => self.client.tastytrade_equity(&k, &a.kind).await,
            _ => self.client.okx_equity(&k).await.map(Some),
        }
        .map_err(adapter_err)
    }

    fn streams(&self, a: &ExchangeAccount) -> usize {
        if self.mocked {
            return 0;
        }
        match self.exchange {
            Exchange::Binance if BinanceFutures::from_kind(&a.kind).is_none() => 0,
            _ => self.urls(a).len(),
        }
    }

    async fn stream(
        &self,
        a: &ExchangeAccount,
        index: usize,
        tx: mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        use sealpilot_exchange::{
            bitget, bybit, coinbase, deribit, gate, hyperliquid, kraken, stream,
        };
        let url = *self
            .urls(a)
            .get(index)
            .ok_or_else(|| AdapterError::Unsupported(format!("stream {index}")))?;
        let k = self.keys(a).await?;
        let (etx, mut erx) = mpsc::channel::<Event>(64);
        let fwd = tokio::spawn(async move {
            while let Some(e) = erx.recv().await {
                if tx.send(stream_event(e)).await.is_err() {
                    break;
                }
            }
        });
        let ex = &self.client;
        let r = match self.exchange {
            Exchange::Okx => stream::okx(ex, &k, url, &etx).await,
            Exchange::Bybit => bybit::bybit_stream(ex, url, &k, &etx).await,
            Exchange::Gate => gate::gate_stream(ex, url, &k, &etx).await,
            Exchange::Hyperliquid => hyperliquid::hl_stream(ex, url, k.key(), &etx).await,
            Exchange::Binance => stream::binance(ex, &k, Self::binance(a)?, &etx).await,
            Exchange::Coinbase => coinbase::coinbase_stream(ex, url, &k, &etx).await,
            Exchange::Kraken if url == kraken::KRAKEN_UWS => {
                match VaultKeys::load_ws(&self.ctx, a.id).await {
                    Some(ws) => kraken::kraken_uws_stream(ex, url, &ws, &etx).await,
                    None => Err(StreamError::Refused(
                        "this Kraken account has no WebSocket key".into(),
                    )),
                }
            }
            Exchange::Kraken => kraken::kraken_stream(ex, url, &k, &etx).await,
            Exchange::Bitget => bitget::bitget_stream(ex, Self::bitget(a)?, &k, &etx).await,
            Exchange::Deribit => deribit::deribit_stream(ex, &k, &etx).await,
            Exchange::Tastytrade => {
                return Err(AdapterError::Unsupported("a tastytrade stream".into()).into())
            }
        };
        drop(etx);
        let _ = fwd.await;
        r.map_err(stream_err)
    }

    async fn mark_stream(&self, insts: Vec<String>, tx: mpsc::Sender<MarkPrice>) -> Result<()> {
        use sealpilot_exchange::mark;
        if self.mocked || insts.is_empty() {
            return Err(AdapterError::Unsupported("mark_stream".into()).into());
        }
        if matches!(self.exchange, Exchange::Tastytrade) {
            return Err(AdapterError::Unsupported("mark_stream".into()).into());
        }
        let (mtx, mut mrx) = mpsc::channel::<mark::MarkTick>(128);
        let fwd = tokio::spawn(async move {
            while let Some(t) = mrx.recv().await {
                if tx
                    .send(MarkPrice {
                        inst: t.inst,
                        mark: t.mark,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        let ex = &self.client;
        let r = match self.exchange {
            Exchange::Okx => mark::okx_mark_stream(ex, &insts, &mtx).await,
            Exchange::Binance => mark::binance_mark_stream(ex, &insts, &mtx).await,
            Exchange::Bybit => mark::bybit_mark_stream(ex, &insts, &mtx).await,
            Exchange::Hyperliquid => mark::hl_mark_stream(ex, &insts, &mtx).await,
            Exchange::Bitget => mark::bitget_mark_stream(ex, &insts, &mtx).await,
            Exchange::Gate => mark::gate_mark_stream(ex, &insts, &mtx).await,
            Exchange::Deribit => mark::deribit_mark_stream(ex, &insts, &mtx).await,
            Exchange::Kraken => mark::kraken_mark_stream(ex, &insts, &mtx).await,
            Exchange::Coinbase => mark::coinbase_mark_stream(ex, &insts, &mtx).await,
            Exchange::Tastytrade => unreachable!(),
        };
        drop(mtx);
        let _ = fwd.await;
        r.map_err(stream_err)
    }

    async fn history(&self, a: &ExchangeAccount, cursor: &HistoryCursor) -> Result<HistoryBatch> {
        let k = self.keys(a).await?;
        history::history(self, a, &k, cursor).await
    }

    async fn history_file_request(
        &self,
        a: &ExchangeAccount,
        kind: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<String> {
        let v = Self::binance(a)?;
        let k = self.keys(a).await?;
        self.client
            .binance_async_request(&k, v, kind, start_ms, end_ms)
            .await
            .map_err(adapter_err)
    }

    async fn history_file(
        &self,
        a: &ExchangeAccount,
        kind: &str,
        download_id: &str,
    ) -> Result<Option<HistoryBatch>> {
        let v = Self::binance(a)?;
        let k = self.keys(a).await?;
        let Some(url) = self
            .client
            .binance_async_url(&k, v, kind, download_id)
            .await
            .map_err(adapter_err)?
        else {
            return Ok(None);
        };
        let bytes = self.client.download(&url).await.map_err(adapter_err)?;
        self.parse_history_file("download.zip", &bytes).map(Some)
    }

    async fn candles(
        &self,
        venue: &str,
        inst: &str,
        base: &str,
        from_ms: i64,
        to_ms: i64,
        now_ms: i64,
    ) -> Result<Candles> {
        let c = match self.exchange {
            Exchange::Binance => {
                self.client
                    .binance_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await
            }
            Exchange::Okx => {
                self.client
                    .okx_trade_candles(venue, inst, base, from_ms, to_ms, now_ms)
                    .await
            }
            Exchange::Coinbase if venue == "coinbase" => {
                self.client
                    .coinbase_trade_candles(inst, from_ms, to_ms, now_ms)
                    .await
            }
            Exchange::Kraken if venue == "kraken" => {
                self.client
                    .kraken_trade_candles(inst, from_ms, to_ms, now_ms)
                    .await
            }
            Exchange::Bitget => {
                self.client
                    .bitget_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await
            }
            Exchange::Deribit => {
                self.client
                    .deribit_trade_candles(inst, base, from_ms, to_ms, now_ms)
                    .await
            }
            _ => return Err(AdapterError::Unsupported("candles".into()).into()),
        }
        .map_err(adapter_err)?;
        Ok(Candles {
            source: c.source,
            inst: c.inst,
            bar_ms: c.bar_ms,
            rows: c.rows,
        })
    }

    fn parse_history_file(&self, name: &str, bytes: &[u8]) -> Result<HistoryBatch> {
        if self.exchange != Exchange::Binance {
            return Err(AdapterError::Unsupported("history file import".into()).into());
        }
        let p = sealpilot_exchange::files::parse_binance_file(name, bytes)
            .map_err(|e| AdapterError::Refused(e.to_string()))?;
        Ok(HistoryBatch {
            fills: fills_of(&p.fills)?,
            income: income_of(&p.income)?,
            trips: Vec::new(),
            source: "fills".into(),
            income_cursor: None,
        })
    }
}

// ------------------------------------------------------------------------------------------------ plugin

/// An `exchange.*` plugin: provides its adapter.
pub struct ExchangePlugin {
    manifest: &'static Manifest,
    exchange: Exchange,
}

impl Plugin for ExchangePlugin {
    fn manifest(&self) -> &'static Manifest {
        self.manifest
    }

    fn apply<'a>(&'a self, ctx: Ctx, _config: Value) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let adapter: Arc<dyn ExchangeAdapter> =
                Arc::new(Adapter::new(ctx.clone(), self.exchange));
            ctx.provide::<dyn ExchangeAdapter>(self.exchange.as_str(), adapter)
        })
    }
}

/// The plugin for `exchange`, with its manifest (`kernel::manifest!("plugin.toml")` in the plugin crate).
pub fn plugin(manifest: &'static Manifest, exchange: Exchange) -> Box<dyn Plugin> {
    Box::new(ExchangePlugin { manifest, exchange })
}

#[cfg(feature = "e2e-mock")]
pub mod e2e_mock;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_coinbase_kraken;
#[cfg(test)]
mod tests_tastytrade;
