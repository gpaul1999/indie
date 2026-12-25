//! Automatic trade execution in `watch` (specs/005-trade-execution): one trade at a time from the one
//! wallet, every transaction reported as a Telegram reply to the deviation alert. Pure math lives in
//! `plan`, the start rules (pause, cooldown, daily loss) in `gate`.

pub mod gate;
pub mod plan;

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use alloy::primitives::{Address, Bytes, I256, U256, aliases::U24};
use alloy::sol_types::SolCall;
use jiff::Timestamp;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::config::Token;
use crate::dex::{IERC20, IV3SwapRouter, IWETH9};
use crate::fees::{self, BridgeStatus, GasContext, LIFI_DIAMOND, Lifi};
use crate::notify::{self, Outgoing, Telegram, Update, amount, money};
use crate::price::UsdPrice;
use crate::profit::{self, Estimate, Trade};
use crate::scan::config::{ExecutionMode, ExecutionSettings, ScanChain, ScanConfig};
use crate::scan::deviation::{Deviation, DeviationKind};
use crate::scan::valuation::VenuePrice;
use crate::wallet::{Sent, Wallet, chain_error};
use gate::{Closed, Gate};

/// Gas assumed for an ERC-20 `approve` and a WETH `deposit`, which the 004 estimate leaves out.
const APPROVE_GAS: u64 = 60_000;
const WRAP_GAS: u64 = 50_000;
/// Swap deadline from the moment the transaction is built (FR-505).
const SWAP_DEADLINE_SECS: u64 = 120;
const BRIDGE_POLL: Duration = Duration::from_secs(15);
/// After this the bridge is left to the operator (D12).
const BRIDGE_GIVE_UP: Duration = Duration::from_secs(2 * 3_600);
const UPDATES_LONG_POLL_SECS: u64 = 20;
/// The final balance read is retried before the result is declared unknown.
const FINAL_READ_RETRIES: usize = 3;
const FINAL_READ_GAP: Duration = Duration::from_secs(5);

pub struct Executor {
    wallet: Wallet,
    lifi: Lifi,
    tx: UnboundedSender<Outgoing>,
    /// Held for the whole trade: one at a time (D8).
    busy: tokio::sync::Mutex<()>,
    gate: Mutex<Gate>,
    /// Settings of the last cycle, for `/status`.
    settings: Mutex<ExecutionSettings>,
    /// The trade in progress, for `/status`.
    open: Mutex<Option<String>>,
    /// Ask flow: question id → where the button answer goes (`true` = sell now).
    asks: Mutex<HashMap<u64, oneshot::Sender<bool>>>,
    next_ask: AtomicU64,
    /// `open_trade.json` of the config at start; removed by `/resume` once the operator has checked.
    marker: PathBuf,
}

/// How a trade ended (journal `outcome`).
#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Done,
    /// A step failed before any asset was bought; nothing is held.
    Failed(String),
    /// The asset is left in the wallet for the operator ("Giữ", bridge partial or stuck).
    Held(String),
    /// Sold back after the ask flow.
    SoldBack(String),
}

impl Outcome {
    fn name(&self) -> &'static str {
        match self {
            Outcome::Done => "done",
            Outcome::Failed(_) => "failed",
            Outcome::Held(_) => "held",
            Outcome::SoldBack(_) => "sold_back",
        }
    }
}

impl Executor {
    /// The daily-loss window and cooldowns are rebuilt from `out_dir/trades.jsonl` (FR-510).
    pub fn new(
        wallet: Wallet,
        lifi: Lifi,
        tx: UnboundedSender<Outgoing>,
        config: &ScanConfig,
    ) -> Self {
        let journal = std::fs::read_to_string(journal_path(config)).unwrap_or_default();
        let mut gate = Gate::from_journal(&journal);
        if let Ok(marker) = std::fs::read_to_string(open_trade_path(config)) {
            let _ = tx.send(plain(recover_interrupted(
                &mut gate,
                &marker,
                Timestamp::now(),
            )));
        }
        Self {
            wallet,
            lifi,
            tx,
            busy: tokio::sync::Mutex::new(()),
            gate: Mutex::new(gate),
            settings: Mutex::new(config.execution.clone()),
            open: Mutex::new(None),
            asks: Mutex::new(HashMap::new()),
            next_ask: AtomicU64::new(1),
            marker: open_trade_path(config),
        }
    }

    pub fn address(&self) -> Address {
        self.wallet.address()
    }

    /// Trade `d` if its estimate qualifies (FR-502) and the gate is open; returns when the trade is over.
    pub async fn consider(
        &self,
        config: &ScanConfig,
        d: &Deviation,
        estimate: &Estimate,
        native_usd: &BTreeMap<String, UsdPrice>,
    ) {
        let s = &config.execution;
        *self.settings.lock().unwrap() = s.clone();
        let min_profit = I256::try_from(U256::from(s.min_profit_usd) * crate::price::one_usd())
            .unwrap_or(I256::MAX);
        let qualifies = s.mode != ExecutionMode::Off
            && estimate.is_complete()
            && matches!(&estimate.result, Ok(t) if t.net_usd >= min_profit);
        let Ok(est) = &estimate.result else { return };
        if !qualifies {
            return;
        }
        let asset = d.low.asset_label.clone();
        let Ok(_busy) = self.busy.try_lock() else {
            eprintln!("execution: a trade is in progress, skipping {asset}");
            return;
        };
        let checked = self.gate.lock().unwrap().check(&asset, Timestamp::now(), s);
        match checked {
            Ok(()) => {}
            Err(Closed::DailyLoss(loss)) => {
                self.say(
                    d,
                    format!(
                        "⛔ Tạm dừng giao dịch tự động: lỗ 24h {} USD ≥ giới hạn {} USD. Gửi /resume để chạy lại.",
                        money(loss),
                        s.max_daily_loss_usd
                    ),
                    vec![],
                );
                return;
            }
            Err(Closed::Paused) => {
                eprintln!("execution: paused, skipping {asset}");
                return;
            }
            Err(Closed::Cooling(left)) => {
                eprintln!("execution: {asset} cooling down for {left}s");
                return;
            }
        }
        *self.open.lock().unwrap() = Some(format!(
            "{asset}: {} → {}",
            crate::scan::report::venue_label(&d.low),
            crate::scan::report::venue_label(&d.high)
        ));
        let mut run = Run::new(self, config, d, native_usd);
        run.go(est).await;
        *self.open.lock().unwrap() = None;
    }

    /// Button presses and `/pause` `/resume` `/status` from the configured chat (FR-508, FR-510).
    pub async fn run_updates(self: Arc<Self>, telegram: Telegram) {
        // Skip what was sent while the service was down: an old "/resume" must not act now.
        let mut offset = match telegram.updates(-1, 0).await {
            Ok((next, _)) => next.max(0),
            Err(_) => 0,
        };
        loop {
            match telegram.updates(offset, UPDATES_LONG_POLL_SECS).await {
                Ok((next, updates)) => {
                    offset = next;
                    for u in updates {
                        match u {
                            Update::Button { callback_id, data } => {
                                let _ = telegram.answer_button(&callback_id).await;
                                self.on_button(&data);
                            }
                            Update::Command(c) => {
                                if let Some(text) = self.on_command(&c) {
                                    let _ = self.tx.send(plain(text));
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("telegram updates: {e:#}");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    fn on_button(&self, data: &str) {
        if let Some((id, sell)) = parse_answer(data)
            && let Some(answer) = self.asks.lock().unwrap().remove(&id)
        {
            let _ = answer.send(sell);
        }
    }

    fn on_command(&self, command: &str) -> Option<String> {
        match command {
            "/pause" => {
                self.gate.lock().unwrap().pause();
                Some("⏸ Đã tạm dừng giao dịch tự động. Gửi /resume để chạy lại.".into())
            }
            "/resume" => {
                // Not during a trade: its marker must survive until it ends.
                if self.busy.try_lock().is_ok() {
                    let _ = std::fs::remove_file(&self.marker);
                }
                self.gate.lock().unwrap().resume(Timestamp::now());
                Some(
                    "▶ Giao dịch tự động chạy lại (lỗ trước đó không còn tính vào giới hạn ngày)."
                        .into(),
                )
            }
            "/status" => {
                let s = self.settings.lock().unwrap().clone();
                let gate = self.gate.lock().unwrap();
                Some(status_text(
                    s.mode,
                    gate.is_paused(),
                    self.address(),
                    gate.loss_24h(Timestamp::now()),
                    s.max_daily_loss_usd,
                    self.open.lock().unwrap().as_deref(),
                ))
            }
            _ => None,
        }
    }

    fn say(&self, d: &Deviation, text: String, buttons: Vec<(String, String)>) {
        let _ = self.tx.send(Outgoing {
            cycle: None,
            text,
            reply_key: None,
            reply_to_key: Some(notify::reply_key(d)),
            buttons,
        });
    }

    /// Record a finished trade; `net: None` (balances unreadable) still starts the cooldown.
    fn finish(
        &self,
        config: &ScanConfig,
        asset: &str,
        net: Option<I256>,
        outcome: &Outcome,
        line: String,
    ) {
        let now = Timestamp::now();
        self.gate.lock().unwrap().record(
            asset,
            now,
            net.unwrap_or_default(),
            net.is_none() || *outcome != Outcome::Done,
        );
        if let Err(e) = append_line(&journal_path(config), &line) {
            eprintln!("trades.jsonl: {e}");
        }
    }
}

fn plain(text: String) -> Outgoing {
    Outgoing {
        cycle: None,
        text,
        reply_key: None,
        reply_to_key: None,
        buttons: vec![],
    }
}

fn journal_path(config: &ScanConfig) -> PathBuf {
    config.settings.out_dir.join("trades.jsonl")
}

fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")
}

/// One balance the trade can change: the native coin (`token: None`) or an ERC-20.
#[derive(Debug, Clone, PartialEq)]
struct Holding {
    chain: String,
    token: Option<Address>,
    symbol: String,
    decimals: u8,
    usd: UsdPrice,
    /// The traded asset: excluded when working out what the sell must bring.
    asset: bool,
}

/// Every balance a trade of `d` touches, once each: native coin, quote token and asset on each chain.
/// Assets are valued at the low price; the wrapped native at the native price, so wrapping nets to zero.
fn holdings(
    d: &Deviation,
    config: &ScanConfig,
    native_usd: &BTreeMap<String, UsdPrice>,
) -> Vec<Holding> {
    let mut out: Vec<Holding> = Vec::new();
    for v in [&d.low, &d.high] {
        let chain = &config.chains[&v.chain_key];
        let native = native_usd.get(&v.chain_key).copied().unwrap_or_default();
        let wn = &chain.wrapped_native;
        let token_usd = |t: &Token, other: UsdPrice| {
            if t.address == wn.address {
                native
            } else {
                other
            }
        };
        let candidates = [
            (None, native_symbol(wn), wn.decimals, native, false),
            (
                Some(v.quote_token.address),
                v.quote_token.symbol.clone(),
                v.quote_token.decimals,
                token_usd(&v.quote_token, v.quote_usd),
                false,
            ),
            (
                Some(v.asset_token.address),
                v.asset_token.symbol.clone(),
                v.asset_token.decimals,
                token_usd(&v.asset_token, d.low.price_usd),
                true,
            ),
        ];
        for (token, symbol, decimals, usd, asset) in candidates {
            if !out
                .iter()
                .any(|h| h.chain == v.chain_key && h.token == token)
            {
                out.push(Holding {
                    chain: v.chain_key.clone(),
                    token,
                    symbol,
                    decimals,
                    usd,
                    asset,
                });
            }
        }
    }
    out
}

/// "WETH" → "ETH", "WBNB" → "BNB": the native coin's symbol.
fn native_symbol(wrapped: &Token) -> String {
    wrapped
        .symbol
        .strip_prefix('W')
        .unwrap_or(&wrapped.symbol)
        .to_string()
}

/// Callback data of the ask buttons: `sell:<id>` or `hold:<id>`.
fn parse_answer(data: &str) -> Option<(u64, bool)> {
    let (action, id) = data.split_once(':')?;
    let sell = match action {
        "sell" => true,
        "hold" => false,
        _ => return None,
    };
    Some((id.parse().ok()?, sell))
}

fn tx_link(chain: &ScanChain, hash: &alloy::primitives::TxHash) -> String {
    match &chain.explorer {
        Some(base) => format!("{}/tx/{hash}", base.trim_end_matches('/')),
        None => hash.to_string(),
    }
}

/// The one message per transaction (FR-507).
fn tx_message(step: &str, chain: &ScanChain, detail: &str, sent: &Result<Sent, String>) -> String {
    match sent {
        Ok(Sent::Success(h)) => format!(
            "✅ {step} · {}: {detail}\n{}",
            chain.name,
            tx_link(chain, h)
        ),
        Ok(Sent::Reverted(h)) => format!(
            "❌ {step} · {}: bị revert ({detail})\n{}",
            chain.name,
            tx_link(chain, h)
        ),
        Ok(Sent::NoReceipt(h)) => format!(
            "⏳ {step} · {}: chưa có receipt sau 5 phút ({detail})\n{}",
            chain.name,
            tx_link(chain, h)
        ),
        Err(e) => format!("❌ {step} · {}: không gửi được ({detail}): {e}", chain.name),
    }
}

fn signed_money(v: I256) -> String {
    let abs = money(v.unsigned_abs());
    if v.is_negative() {
        format!("-{abs}")
    } else {
        format!("+{abs}")
    }
}

fn status_text(
    mode: ExecutionMode,
    paused: bool,
    address: Address,
    loss: UsdPrice,
    max_loss_usd: u64,
    open: Option<&str>,
) -> String {
    let mode = match mode {
        ExecutionMode::Off => "tắt",
        ExecutionMode::DryRun => "dry run",
        ExecutionMode::Live => "live",
    };
    format!(
        "📊 Giao dịch tự động: {mode} · {}\nVí {address}\nLỗ 24h: {} / {max_loss_usd} USD\nĐang giao dịch: {}",
        if paused {
            "đang tạm dừng"
        } else {
            "đang chạy"
        },
        money(loss),
        open.unwrap_or("không")
    )
}

/// What the checks before the first transaction settled (FR-503).
struct Prepared {
    trade: Trade,
    /// Profit the swaps may give up (D5), USD ×10^18.
    budget: UsdPrice,
    /// Native coin to wrap first (D4), wei.
    wrap: U256,
    buy_min: U256,
    gas_high: GasContext,
    /// Native coin price on the high chain (checked non-zero in `prepare`).
    native_high: UsdPrice,
}

/// One trade in progress.
struct Run<'a> {
    ex: &'a Executor,
    config: &'a ScanConfig,
    d: &'a Deviation,
    native_usd: &'a BTreeMap<String, UsdPrice>,
    holdings: Vec<Holding>,
    start: Vec<U256>,
    /// (chain key, token, spender) of every approval made, revoked at the end if anything is left.
    approved: Vec<(String, Address, Address)>,
    steps: Vec<serde_json::Value>,
    /// A transaction got no receipt: its nonce may still be pending, so nothing more is sent.
    halted: bool,
    /// What the operator must check by hand; non-empty → execution pauses after this trade.
    manual: Vec<String>,
}

/// Where an unsold asset sits, for the ask flow.
struct Position<'a> {
    /// The pool to sell back on: high after the bridge, low before or after a refund.
    venue: &'a VenuePrice,
    amount: U256,
}

impl<'a> Run<'a> {
    fn new(
        ex: &'a Executor,
        config: &'a ScanConfig,
        d: &'a Deviation,
        native_usd: &'a BTreeMap<String, UsdPrice>,
    ) -> Self {
        Self {
            ex,
            config,
            d,
            native_usd,
            holdings: holdings(d, config, native_usd),
            start: Vec::new(),
            approved: Vec::new(),
            steps: Vec::new(),
            halted: false,
            manual: Vec::new(),
        }
    }

    fn chain(&self, v: &VenuePrice) -> &'a ScanChain {
        &self.config.chains[&v.chain_key]
    }

    fn settings(&self) -> &'a ExecutionSettings {
        &self.config.execution
    }

    fn say(&self, text: String) {
        self.ex.say(self.d, text, vec![]);
    }

    async fn go(&mut self, est: &Trade) {
        let p = match self.prepare(est).await {
            Ok(p) => p,
            Err(reason) => {
                self.say(format!(
                    "⏭ Không giao dịch {}: {reason}",
                    self.d.low.asset_label
                ));
                return;
            }
        };
        if self.settings().mode != ExecutionMode::Live {
            self.say(self.dry_run_text(&p));
            return;
        }
        self.start = match self.read().await {
            Ok(b) => b,
            Err(e) => {
                self.say(format!("⏭ Không giao dịch: đọc số dư lỗi: {e}"));
                return;
            }
        };
        let marker = open_trade_path(self.config);
        if let Err(e) = self.write_marker(&marker) {
            self.say(format!(
                "⏭ Không giao dịch: không ghi được {}: {e}",
                marker.display()
            ));
            return;
        }
        let outcome = self.execute(&p).await;
        self.revoke_leftovers().await;
        self.report(&p, &outcome).await;
        if self.manual.is_empty() {
            let _ = std::fs::remove_file(&marker);
        } else {
            // Kept, so a restart also stays paused until the operator has looked.
            self.ex.gate.lock().unwrap().pause();
            self.say(format!(
                "⛔ Giao dịch tự động đã tạm dừng. Hãy kiểm tra thủ công:\n• {}\nRồi gửi /resume.",
                self.manual.join("\n• ")
            ));
        }
    }

    /// `open_trade.json`: what a restart must report if this trade never finishes (FR-504, FR-510).
    fn write_marker(&self, path: &Path) -> std::io::Result<()> {
        let (low, high) = (&self.d.low, &self.d.high);
        let mut check = vec![
            format!(
                "allowance {} → router {} ({})",
                low.quote_token.symbol, low.dex, low.chain_name
            ),
            format!(
                "allowance {} → router {} ({})",
                high.asset_token.symbol, high.dex, high.chain_name
            ),
            format!(
                "số dư {} trên {} và {}",
                low.asset_token.symbol, low.chain_name, high.chain_name
            ),
        ];
        if self.d.kind == DeviationKind::CrossChain {
            check.push(format!(
                "allowance {} → LI.FI ({}), bridge đang chạy",
                low.asset_token.symbol, low.chain_name
            ));
        }
        let marker = serde_json::json!({
            "asset": low.asset_label,
            "started_at": Timestamp::now().to_string(),
            "check": check,
        });
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, marker.to_string())
    }

    /// The trade must stop sending: `reason` goes to the operator.
    fn halt(&mut self, reason: String) {
        self.halted = true;
        self.manual.push(reason);
    }

    async fn prepare(&mut self, est: &Trade) -> Result<Prepared, String> {
        let (d, s) = (self.d, self.settings());
        let (low, high) = (&d.low, &d.high);
        let (low_chain, high_chain) = (self.chain(low), self.chain(high));
        router(self.config, low)?;
        router(self.config, high)?;
        let native_low = self.native_price(low)?;
        let native_high = self.native_price(high)?;
        let wallet = &self.ex.wallet;

        // Capital (D4): the low pool's quote token as held, plus native above the reserve if it wraps.
        let (native_bal, quote_bal) = wallet
            .balances(low_chain, &[low.quote_token.address])
            .await
            .map_err(|e| {
                format!(
                    "đọc số dư {}: {}",
                    low_chain.name,
                    chain_error(&e, low_chain)
                )
            })?;
        let quote_bal = quote_bal[0];
        let wn = &low_chain.wrapped_native;
        let wraps = low.quote_token.address == wn.address;
        let reserve = profit::usd_to_amount(s.gas_reserve_usd, native_low, wn.decimals)
            .ok_or("giá native bằng 0")?;
        let capital = plan::spendable(quote_bal, native_bal, wraps, reserve);
        let capital_usd = profit::amount_to_usd(capital, low.quote_token.decimals, low.quote_usd);
        let size = plan::trade_size(est.size_usd, capital_usd, s.max_trade_usd);
        let smallest = self.config.settings.trade_sizes_usd[0];
        if size < smallest {
            return Err(format!(
                "vốn {} {} (~{} USD) trên {} dưới mức nhỏ nhất {smallest} USD",
                amount(capital, low.quote_token.decimals),
                low.quote_token.symbol,
                money(capital_usd),
                low_chain.name
            ));
        }

        // Both legs (and the bridge) again at the size that will be traded (FR-503).
        let mut sized = self.config.clone();
        sized.settings.trade_sizes_usd = vec![size];
        let ctx = profit::Context::new(sized, self.ex.lifi.clone());
        let fresh = profit::estimate(&ctx, d, self.native_usd).await;
        let trade = match (&fresh.result, fresh.is_complete()) {
            (Ok(t), true) => t.clone(),
            (Ok(t), false) => {
                return Err(format!(
                    "ước tính lại ở {size} USD thiếu chi phí: {}",
                    t.notes.join("; ")
                ));
            }
            (Err(e), _) => return Err(format!("ước tính lại ở {size} USD lỗi: {e}")),
        };

        let gas = |chain: &'a ScanChain| async move {
            fees::gas_context(chain)
                .await
                .map_err(|e| format!("giá gas {}: {}", chain.name, chain_error(&e, chain)))
        };
        let (gas_low, gas_high) = tokio::join!(gas(low_chain), gas(high_chain));
        let (gas_low, gas_high) = (gas_low?, gas_high?);
        let approve_low = fees::tx_gas_usd(APPROVE_GAS, &gas_low, native_low, wn.decimals)
            .ok_or("phí approve tràn số")?;
        let wrap = if wraps && trade.buy.amount_in > quote_bal {
            trade.buy.amount_in - quote_bal
        } else {
            U256::ZERO
        };
        let wrap_usd = if wrap.is_zero() {
            U256::ZERO
        } else {
            fees::tx_gas_usd(WRAP_GAS, &gas_low, native_low, wn.decimals)
                .ok_or("phí wrap tràn số")?
        };
        // Buy approval, plus the sell (same chain) or bridge (cross-chain) approval on the low chain.
        let hn = &high_chain.wrapped_native;
        let cross = d.kind == DeviationKind::CrossChain;
        let approve_high = if cross {
            fees::tx_gas_usd(APPROVE_GAS, &gas_high, native_high, hn.decimals)
                .ok_or("phí approve tràn số")?
        } else {
            U256::ZERO
        };
        let extra = approve_low * U256::from(2u8) + wrap_usd + approve_high;
        let needs = GasNeeds {
            buy: trade.gas_low_usd.ok_or("chưa tính được gas mua")?,
            sell: trade.gas_high_usd.ok_or("chưa tính được gas bán")?,
            approvals_low: approve_low * U256::from(2u8) + wrap_usd,
            approve_high,
            bridge: match &trade.bridge {
                profit::Bridge::Quoted(q) => q.extra_usd,
                _ => U256::ZERO,
            },
        };
        let (need_low, need_high) = needs.split(d.kind);
        let have_low =
            profit::amount_to_usd(native_bal.saturating_sub(wrap), wn.decimals, native_low);
        let mut checks = vec![(low_chain, wn, have_low, need_low)];
        if cross {
            let (native_high_bal, _) = wallet.balances(high_chain, &[]).await.map_err(|e| {
                format!(
                    "đọc số dư {}: {}",
                    high_chain.name,
                    chain_error(&e, high_chain)
                )
            })?;
            let have_high = profit::amount_to_usd(native_high_bal, hn.decimals, native_high);
            checks.push((high_chain, hn, have_high, need_high));
        }
        for (chain, native, have, need) in checks {
            if have < need {
                return Err(format!(
                    "không đủ {} trả gas trên {} (có ~{} USD, cần ~{} USD)",
                    native_symbol(native),
                    chain.name,
                    money(have),
                    money(need)
                ));
            }
        }
        let budget = plan::slippage_budget(trade.net_usd, s.min_profit_usd, extra).ok_or_else(|| {
            format!(
                "lãi ước tính {} USD ở {size} USD không còn đủ sau phí approve/wrap ({} USD) và mức lãi tối thiểu {} USD",
                signed_money(trade.net_usd),
                money(extra),
                s.min_profit_usd
            )
        })?;

        // Transfer probe on both pools (D6): a taxed or blocked token is never bought.
        for (v, amount) in [(low, trade.buy.amount_out), (high, trade.sell.amount_in)] {
            let chain = self.chain(v);
            let probe = crate::probe::probe(chain, v.pool, v.asset_token.address, amount)
                .await
                .map_err(|e| {
                    format!(
                        "kiểm tra chuyển token trên {}: {}",
                        chain.name,
                        chain_error(&e, chain)
                    )
                })?;
            probe
                .verdict()
                .map_err(|e| format!("{} trên {}: {e}", v.asset_token.symbol, chain.name))?;
        }

        let buy_min = plan::buy_min_out(trade.buy.amount_out, budget, trade.in_usd);
        Ok(Prepared {
            trade,
            budget,
            wrap,
            buy_min,
            gas_high,
            native_high,
        })
    }

    /// USD price of `v`'s quote token as the holdings value it (wrapped native at the native price).
    fn quote_price(&self, v: &VenuePrice) -> UsdPrice {
        let h = self
            .holdings
            .iter()
            .find(|h| h.chain == v.chain_key && h.token == Some(v.quote_token.address));
        h.map_or(v.quote_usd, |h| h.usd)
    }

    /// USD gas of the sell on the high chain (swap + its approval). Overflow counts as unpayable
    /// (`U256::MAX`), so a minimum is never loosened.
    fn sell_gas_usd(&self, p: &Prepared, pool_gas: u64) -> UsdPrice {
        let dec = self.chain(&self.d.high).wrapped_native.decimals;
        let swap = fees::swap_gas_usd(pool_gas, &p.gas_high, p.native_high, dec);
        let approve = fees::tx_gas_usd(APPROVE_GAS, &p.gas_high, p.native_high, dec);
        match (swap, approve) {
            (Some(a), Some(b)) => a.saturating_add(b),
            _ => U256::MAX,
        }
    }

    fn native_price(&self, v: &VenuePrice) -> Result<UsdPrice, String> {
        self.native_usd
            .get(&v.chain_key)
            .copied()
            .filter(|p| !p.is_zero())
            .ok_or_else(|| format!("chưa có giá native trên {}", v.chain_name))
    }

    fn dry_run_text(&self, p: &Prepared) -> String {
        let (d, t) = (self.d, &p.trade);
        let (low, high) = (&d.low, &d.high);
        let mut lines = vec![format!(
            "🧪 Dry run: sẽ giao dịch {} USD {} (lãi ước tính {} USD, dư cho trượt giá {} USD)",
            t.size_usd,
            low.asset_label,
            signed_money(t.net_usd),
            money(p.budget)
        )];
        if !p.wrap.is_zero() {
            lines.push(format!(
                "• Wrap {} {} trên {}",
                amount(p.wrap, low.quote_token.decimals),
                native_symbol(&self.chain(low).wrapped_native),
                low.chain_name
            ));
        }
        lines.push(format!(
            "• Approve {} {} cho router {} rồi mua: → ≥ {} {} ({})",
            amount(t.buy.amount_in, low.quote_token.decimals),
            low.quote_token.symbol,
            low.dex,
            amount(p.buy_min, low.asset_token.decimals),
            low.asset_token.symbol,
            crate::scan::report::venue_label(low)
        ));
        if let profit::Bridge::Quoted(q) = &t.bridge {
            lines.push(format!(
                "• Approve {} cho LI.FI rồi bridge qua {} sang {} (~{})",
                low.asset_token.symbol,
                q.tool,
                high.chain_name,
                notify::duration(q.duration_secs)
            ));
        }
        lines.push(format!(
            "• Approve rồi bán {} → {} ({}), mức tối thiểu tính lúc bán để giữ lãi ≥ {} USD",
            high.asset_token.symbol,
            high.quote_token.symbol,
            crate::scan::report::venue_label(high),
            self.settings().min_profit_usd
        ));
        lines.join("\n")
    }

    /// Current balance of every holding, in `holdings` order.
    async fn read(&self) -> Result<Vec<U256>, String> {
        let mut out = vec![U256::ZERO; self.holdings.len()];
        let mut chains: Vec<&str> = self.holdings.iter().map(|h| h.chain.as_str()).collect();
        chains.dedup();
        for key in chains {
            let chain = &self.config.chains[key];
            let idx: Vec<usize> = (0..self.holdings.len())
                .filter(|&i| self.holdings[i].chain == key)
                .collect();
            let tokens: Vec<Address> = idx.iter().filter_map(|&i| self.holdings[i].token).collect();
            let (native, balances) = self
                .ex
                .wallet
                .balances(chain, &tokens)
                .await
                .map_err(|e| chain_error(&e, chain))?;
            let mut balances = balances.into_iter();
            for i in idx {
                out[i] = match self.holdings[i].token {
                    None => native,
                    Some(_) => balances.next().unwrap_or_default(),
                };
            }
        }
        Ok(out)
    }

    /// Value of every balance change since the start; `with_asset: false` leaves the asset out.
    async fn changes(&self, with_asset: bool) -> Result<I256, String> {
        let now = self.read().await?;
        Ok(plan::value_of_changes(&self.change_list(&now, with_asset)))
    }

    fn change_list(&self, now: &[U256], with_asset: bool) -> Vec<plan::Change> {
        self.holdings
            .iter()
            .zip(&self.start)
            .zip(now)
            .filter(|((h, _), _)| with_asset || !h.asset)
            .map(|((h, &before), &after)| plan::Change {
                before,
                after,
                decimals: h.decimals,
                usd: h.usd,
            })
            .collect()
    }

    /// What this trade gained of `token` on `chain` since its start, at most `cap` (see `gained`).
    async fn gained_since_start(
        &self,
        chain: &ScanChain,
        token: Address,
        cap: U256,
    ) -> Result<U256, String> {
        let key = chain_key(self.config, chain);
        let i = self
            .holdings
            .iter()
            .position(|h| h.chain == key && h.token == Some(token))
            .expect("the asset is a holding of the trade");
        Ok(gained(
            self.start[i],
            self.balance_of(chain, token).await?,
            cap,
        ))
    }

    async fn balance_of(&self, chain: &ScanChain, token: Address) -> Result<U256, String> {
        let (_, b) = self
            .ex
            .wallet
            .balances(chain, &[token])
            .await
            .map_err(|e| chain_error(&e, chain))?;
        Ok(b[0])
    }

    async fn execute(&mut self, p: &Prepared) -> Outcome {
        let (d, t) = (self.d, &p.trade);
        let low = &d.low;
        let low_chain = self.chain(low);

        if !p.wrap.is_zero() {
            let wn = &low_chain.wrapped_native;
            let detail = format!("{} {}", amount(p.wrap, wn.decimals), native_symbol(wn));
            let data = IWETH9::depositCall {}.abi_encode().into();
            if let Err(e) = self
                .send("Wrap", low_chain, wn.address, data, p.wrap, &detail)
                .await
            {
                return Outcome::Failed(e);
            }
        }

        let router_low = router(self.config, low).expect("checked in prepare");
        if let Err(e) = self
            .approve(low_chain, &low.quote_token, router_low, t.buy.amount_in)
            .await
        {
            return Outcome::Failed(e);
        }
        let bought = match self
            .swap("Mua", low, true, t.buy.amount_in, p.buy_min)
            .await
        {
            Ok(r) => r,
            Err(e) => return Outcome::Failed(e),
        };

        if d.kind == DeviationKind::SameChain {
            return self.sell(p, bought).await;
        }
        match self.bridge(p, bought).await {
            Ok(arrived) => self.sell(p, arrived).await,
            Err(outcome) => outcome,
        }
    }

    /// Approve exactly `amount` (FR-504): a different non-zero allowance is set to 0 first.
    async fn approve(
        &mut self,
        chain: &ScanChain,
        token: &Token,
        spender: Address,
        amount_wanted: U256,
    ) -> Result<(), String> {
        let key = (chain_key(self.config, chain), token.address, spender);
        if !self.approved.contains(&key) {
            self.approved.push(key);
        }
        let current = self
            .ex
            .wallet
            .allowance(chain, token.address, spender)
            .await
            .map_err(|e| chain_error(&e, chain))?;
        for value in approval_steps(current, amount_wanted) {
            let step = if value.is_zero() {
                "Approve về 0"
            } else {
                "Approve"
            };
            self.approve_tx(step, chain, token, spender, value).await?;
        }
        Ok(())
    }

    async fn approve_tx(
        &mut self,
        step: &str,
        chain: &ScanChain,
        token: &Token,
        spender: Address,
        value: U256,
    ) -> Result<(), String> {
        let detail = format!(
            "{} {} cho {}",
            amount(value, token.decimals),
            token.symbol,
            spender_name(self.config, chain, spender)
        );
        let data = IERC20::approveCall {
            spender,
            amount: value,
        }
        .abi_encode()
        .into();
        self.send(step, chain, token.address, data, U256::ZERO, &detail)
            .await
            .map(drop)
    }

    /// Leftover allowances after the trade go back to 0 (FR-504, SC-501).
    /// Also run before the ask flow waits, so no allowance stays live while it waits.
    async fn revoke_leftovers(&mut self) {
        for (key, token, spender) in self.approved.clone() {
            let chain = &self.config.chains[&key];
            let h = self
                .holdings
                .iter()
                .find(|h| h.chain == key && h.token == Some(token))
                .expect("approvals are only made for tokens of the trade");
            let t = Token {
                symbol: h.symbol.clone(),
                address: token,
                decimals: h.decimals,
            };
            let what = format!(
                "allowance {} → {} ({})",
                t.symbol,
                spender_name(self.config, chain, spender),
                chain.name
            );
            let left = match self.ex.wallet.allowance(chain, token, spender).await {
                Ok(left) => left,
                Err(_) => {
                    self.manual.push(format!("{what}: không đọc được"));
                    continue;
                }
            };
            if left.is_zero() {
                continue;
            }
            // Halted: a revoke would be one more transaction behind the one without a receipt.
            if self.halted {
                self.manual
                    .push(format!("{what}: còn {}", amount(left, t.decimals)));
                continue;
            }
            if self
                .approve_tx("Thu hồi approve", chain, &t, spender, U256::ZERO)
                .await
                .is_err()
            {
                self.manual
                    .push(format!("{what}: thu hồi không thành công"));
            }
        }
        self.approved.clear();
    }

    /// Sign and send one transaction, report it, record it. `Err` unless it succeeded on-chain.
    async fn send(
        &mut self,
        step: &str,
        chain: &ScanChain,
        to: Address,
        data: Bytes,
        value: U256,
        detail: &str,
    ) -> Result<alloy::primitives::TxHash, String> {
        if self.halted {
            return Err(format!(
                "{step}: không gửi vì giao dịch trước chưa có receipt"
            ));
        }
        let sent = self
            .ex
            .wallet
            .send(chain, to, data, value)
            .await
            .map_err(|e| chain_error(&e, chain));
        self.say(tx_message(step, chain, detail, &sent));
        self.record(step, chain, &sent);
        match sent {
            Ok(Sent::Success(h)) => Ok(h),
            Ok(Sent::Reverted(_)) => Err(format!("{step} bị revert")),
            Ok(Sent::NoReceipt(_)) => Err(format!("{step} chưa có receipt")),
            Err(e) => Err(format!("{step}: {e}")),
        }
    }

    /// Journal the step; a transaction without a receipt halts the trade (it may still be mined, and the
    /// next one could reuse its nonce).
    fn record(&mut self, step: &str, chain: &ScanChain, sent: &Result<Sent, String>) {
        if let Ok(Sent::NoReceipt(h)) = sent {
            self.halt(format!("{step} trên {}: {}", chain.name, tx_link(chain, h)));
        }
        let (tx, status) = match sent {
            Ok(Sent::Success(h)) => (Some(h.to_string()), "success".to_string()),
            Ok(Sent::Reverted(h)) => (Some(h.to_string()), "reverted".into()),
            Ok(Sent::NoReceipt(h)) => (Some(h.to_string()), "no_receipt".into()),
            Err(e) => (None, format!("not_sent: {e}")),
        };
        self.steps.push(serde_json::json!({
            "step": step, "chain": chain.name, "tx": tx, "status": status,
        }));
    }

    /// One router swap (FR-505): `multicall(deadline, [exactInputSingle])`, recipient the wallet. Returns
    /// what arrived, measured as the balance change of the output token.
    async fn swap(
        &mut self,
        step: &str,
        v: &VenuePrice,
        buy: bool,
        amount_in: U256,
        min_out: U256,
    ) -> Result<U256, String> {
        let chain = self.chain(v);
        let router = router(self.config, v)?;
        if self.halted {
            return Err(format!(
                "{step}: không gửi vì giao dịch trước chưa có receipt"
            ));
        }
        let (token_in, token_out) = if buy {
            (&v.quote_token, &v.asset_token)
        } else {
            (&v.asset_token, &v.quote_token)
        };
        let before = self.balance_of(chain, token_out.address).await?;
        let swap = IV3SwapRouter::exactInputSingleCall {
            params: IV3SwapRouter::ExactInputSingleParams {
                tokenIn: token_in.address,
                tokenOut: token_out.address,
                fee: U24::from(v.fee),
                recipient: self.ex.wallet.address(),
                amountIn: amount_in,
                amountOutMinimum: min_out,
                sqrtPriceLimitX96: Default::default(),
            },
        };
        let deadline = Timestamp::now().as_second().unsigned_abs() + SWAP_DEADLINE_SECS;
        let data = IV3SwapRouter::multicallCall {
            deadline: U256::from(deadline),
            data: vec![swap.abi_encode().into()],
        }
        .abi_encode()
        .into();
        let detail = format!(
            "{} {} → ≥ {} {} ({})",
            amount(amount_in, token_in.decimals),
            token_in.symbol,
            amount(min_out, token_out.decimals),
            token_out.symbol,
            crate::scan::report::venue_label(v)
        );
        let sent = self
            .ex
            .wallet
            .send(chain, router, data, U256::ZERO)
            .await
            .map_err(|e| chain_error(&e, chain));
        let got = match &sent {
            Ok(Sent::Success(_)) => self
                .balance_of(chain, token_out.address)
                .await
                .map(|after| after.saturating_sub(before))
                .unwrap_or_default(),
            _ => U256::ZERO,
        };
        let detail = if got.is_zero() {
            detail
        } else {
            format!(
                "{} {} → {} {} ({})",
                amount(amount_in, token_in.decimals),
                token_in.symbol,
                amount(got, token_out.decimals),
                token_out.symbol,
                crate::scan::report::venue_label(v)
            )
        };
        self.say(tx_message(step, chain, &detail, &sent));
        self.record(step, chain, &sent);
        match sent {
            Ok(Sent::Success(_)) => Ok(got),
            Ok(Sent::Reverted(_)) => {
                Err(format!("{step} bị revert (giá đã chạy quá mức tối thiểu?)"))
            }
            Ok(Sent::NoReceipt(_)) => Err(format!("{step} chưa có receipt")),
            Err(e) => Err(format!("{step}: {e}")),
        }
    }

    /// Sell `amount` of the asset on the high pool, at a minimum that keeps `min_profit_usd` after
    /// everything spent so far (D5). Anything short of that goes to the ask flow.
    async fn sell(&mut self, p: &Prepared, amount_in: U256) -> Outcome {
        let high = &self.d.high;
        let chain = self.chain(high);
        let position = Position {
            venue: high,
            amount: amount_in,
        };
        let quote = match profit::quote_swap(self.config, high, false, amount_in).await {
            Ok(Some(q)) => q,
            Ok(None) => {
                return self
                    .ask(position, "pool bán không nhận được lượng này".into())
                    .await;
            }
            Err(e) => return self.ask(position, format!("báo giá bán lỗi: {e}")).await,
        };
        let sell_gas = self.sell_gas_usd(p, quote.pool_gas);
        let so_far = match self.changes(false).await {
            Ok(c) => c,
            Err(e) => return self.ask(position, format!("đọc số dư lỗi: {e}")).await,
        };
        let required = plan::sell_required_usd(so_far, sell_gas, self.settings().min_profit_usd);
        let min_out =
            plan::min_out_for_usd(required, self.quote_price(high), high.quote_token.decimals)
                .unwrap_or(U256::MAX)
                .max(U256::from(1u8));
        if quote.amount_out < min_out {
            return self
                .ask(
                    position,
                    format!(
                        "giá bán đã chạy: báo giá {} {}, cần ≥ {} {} để giữ lãi {} USD",
                        amount(quote.amount_out, high.quote_token.decimals),
                        high.quote_token.symbol,
                        amount(min_out, high.quote_token.decimals),
                        high.quote_token.symbol,
                        self.settings().min_profit_usd
                    ),
                )
                .await;
        }
        let router = router(self.config, high).expect("checked in prepare");
        if let Err(e) = self
            .approve(chain, &high.asset_token, router, amount_in)
            .await
        {
            return self.ask(position, e).await;
        }
        match self.swap("Bán", high, false, amount_in, min_out).await {
            Ok(_) => Outcome::Done,
            Err(e) => self.ask(position, e).await,
        }
    }

    /// Bridge what was bought to the high chain through LI.FI (FR-506). `Ok`: what arrived there.
    async fn bridge(&mut self, p: &Prepared, bought: U256) -> Result<U256, Outcome> {
        let (low, high) = (&self.d.low, &self.d.high);
        let (low_chain, high_chain) = (self.chain(low), self.chain(high));
        let at_low = |amount| Position { venue: low, amount };
        let value_usd = profit::amount_to_usd(bought, low.asset_token.decimals, low.price_usd);
        let Some(slippage) = plan::bridge_slippage_bps(p.budget / U256::from(2u8), value_usd)
        else {
            return Err(self
                .ask(
                    at_low(bought),
                    "không còn biên lợi nhuận cho trượt giá bridge".into(),
                )
                .await);
        };
        let quote = self
            .ex
            .lifi
            .quote_tx(
                (low_chain.chain_id, low.asset_token.address),
                (high_chain.chain_id, high.asset_token.address),
                bought,
                self.ex.wallet.address(),
                slippage,
            )
            .await;
        let bt = match quote {
            Ok(bt) => bt,
            Err(e) => return Err(self.ask(at_low(bought), format!("LI.FI: {e:#}")).await),
        };
        // Still worth it with the real bridge quote: sell what arrives, after the bridge's own cost.
        let sell = profit::quote_swap(self.config, high, false, bt.quote.to_amount).await;
        let so_far = self.changes(false).await;
        let worth = match (sell, so_far) {
            (Ok(Some(q)), Ok(so_far)) => {
                let gas = self.sell_gas_usd(p, q.pool_gas);
                let after_bridge = so_far - I256::try_from(bt.quote.extra_usd).unwrap_or(I256::MAX);
                let required =
                    plan::sell_required_usd(after_bridge, gas, self.settings().min_profit_usd);
                let out_usd = profit::amount_to_usd(
                    q.amount_out,
                    high.quote_token.decimals,
                    self.quote_price(high),
                );
                out_usd >= required
            }
            _ => false,
        };
        if !worth {
            return Err(self
                .ask(
                    at_low(bought),
                    format!("bridge qua {} rồi bán không còn lãi", bt.quote.tool),
                )
                .await);
        }
        if let Err(e) = self
            .approve(low_chain, &low.asset_token, LIFI_DIAMOND, bought)
            .await
        {
            return Err(self.ask(at_low(bought), e).await);
        }
        let detail = format!(
            "{} {} → ~{} {} trên {} qua {}",
            amount(bought, low.asset_token.decimals),
            low.asset_token.symbol,
            amount(bt.quote.to_amount, high.asset_token.decimals),
            high.asset_token.symbol,
            high_chain.name,
            bt.quote.tool
        );
        let hash = match self
            .send(
                "Bridge",
                low_chain,
                bt.to,
                bt.data.clone(),
                bt.value,
                &detail,
            )
            .await
        {
            Ok(h) => h,
            Err(e) => return Err(self.ask(at_low(bought), e).await),
        };

        let started = Instant::now();
        let mut warned = false;
        loop {
            tokio::time::sleep(BRIDGE_POLL).await;
            match self
                .ex
                .lifi
                .status(hash, low_chain.chain_id, high_chain.chain_id)
                .await
            {
                Ok(BridgeStatus::Done { amount: got, token })
                    if token == high.asset_token.address =>
                {
                    // What this trade really gained there caps what LI.FI reports.
                    let got = match self.gained_since_start(high_chain, token, got).await {
                        Ok(g) => g,
                        Err(e) => {
                            let why = format!(
                                "bridge xong nhưng không đọc được số dư {}: {e}",
                                high_chain.name
                            );
                            self.manual.push(why.clone());
                            return Err(Outcome::Held(why));
                        }
                    };
                    self.say(format!(
                        "✅ Bridge xong: nhận {} {} trên {}",
                        amount(got, high.asset_token.decimals),
                        high.asset_token.symbol,
                        high_chain.name
                    ));
                    return Ok(got);
                }
                Ok(
                    BridgeStatus::Done { amount: got, token }
                    | BridgeStatus::Partial { amount: got, token },
                ) => {
                    let why = format!(
                        "bridge giao token khác ({} đơn vị của {token}) trên {}; bot không tự bán token này",
                        got, high_chain.name
                    );
                    self.manual.push(why.clone());
                    return Err(Outcome::Held(why));
                }
                Ok(BridgeStatus::Refunded) | Ok(BridgeStatus::Failed(_)) => {
                    let held = self
                        .gained_since_start(low_chain, low.asset_token.address, bought)
                        .await
                        .unwrap_or_default();
                    if held.is_zero() {
                        let why = "bridge thất bại, chưa thấy token hoàn về".to_string();
                        self.manual.push(format!("{why} ({})", low_chain.name));
                        return Err(Outcome::Held(why));
                    }
                    return Err(self
                        .ask(at_low(held), "bridge thất bại, token đã hoàn về".into())
                        .await);
                }
                Ok(BridgeStatus::Pending) | Err(_) => {}
            }
            let waited = started.elapsed();
            if !warned && waited >= Duration::from_secs(self.settings().bridge_timeout_secs) {
                warned = true;
                self.say(format!(
                    "⏳ Bridge đã {} chưa xong; vẫn đang theo dõi.",
                    notify::duration(waited.as_secs())
                ));
            }
            if waited >= BRIDGE_GIVE_UP {
                let why = format!("bridge quá 2 giờ chưa xong: {}", tx_link(low_chain, &hash));
                self.manual.push(why.clone());
                return Err(Outcome::Held(why));
            }
        }
    }

    /// Ask flow (FR-508, D13): "Bán ngay" / "Giữ"; no answer within `ask_timeout_secs` sells back.
    async fn ask(&mut self, pos: Position<'_>, reason: String) -> Outcome {
        if self.halted {
            return Outcome::Held(reason);
        }
        // No allowance stays live while the question waits (FR-504).
        self.revoke_leftovers().await;
        let s = self.settings();
        let id = self.ex.next_ask.fetch_add(1, Ordering::Relaxed);
        let (answer_tx, answer_rx) = oneshot::channel();
        self.ex.asks.lock().unwrap().insert(id, answer_tx);
        let v = pos.venue;
        self.ex.say(
            self.d,
            format!(
                "⚠ {reason}\nĐang giữ {} {} trên {}. Bán ngay hay giữ? Không trả lời trong {} → tự bán lại ở {} (trượt giá tối đa {}).",
                amount(pos.amount, v.asset_token.decimals),
                v.asset_token.symbol,
                v.chain_name,
                notify::duration(s.ask_timeout_secs),
                crate::scan::report::venue_label(v),
                crate::format::format_spread(Some(U256::from(s.sell_back_slippage_bps) * U256::from(100u8)))
            ),
            vec![
                ("Bán ngay".into(), format!("sell:{id}")),
                ("Giữ".into(), format!("hold:{id}")),
            ],
        );
        let sell = tokio::time::timeout(Duration::from_secs(s.ask_timeout_secs), answer_rx)
            .await
            .map_or(true, |a| a.unwrap_or(true));
        self.ex.asks.lock().unwrap().remove(&id);
        if !sell {
            self.say(format!(
                "✋ Giữ nguyên {} trên {}; bot không bán, bạn tự xử lý.",
                v.asset_token.symbol, v.chain_name
            ));
            return Outcome::Held(reason);
        }
        self.sell_back(pos, reason).await
    }

    /// Sell the asset where it is, accepting at most `sell_back_slippage_bps` below a fresh quote.
    async fn sell_back(&mut self, pos: Position<'_>, reason: String) -> Outcome {
        let v = pos.venue;
        let chain = self.chain(v);
        let held = self
            .balance_of(chain, v.asset_token.address)
            .await
            .unwrap_or_default();
        let amount_in = pos.amount.min(held);
        let give_up = |run: &Self, why: String| {
            run.say(format!(
                "⚠ Không bán lại được: {why}. Token vẫn trong ví, hãy xử lý thủ công."
            ));
            Outcome::Held(format!("{reason}; {why}"))
        };
        if amount_in.is_zero() {
            return give_up(self, "không còn token trong ví".into());
        }
        let quote = match profit::quote_swap(self.config, v, false, amount_in).await {
            Ok(Some(q)) => q,
            Ok(None) => return give_up(self, "pool không nhận được lượng này".into()),
            Err(e) => return give_up(self, format!("báo giá lỗi: {e}")),
        };
        let min_out =
            plan::sell_back_min_out(quote.amount_out, self.settings().sell_back_slippage_bps);
        let Ok(router) = router(self.config, v) else {
            return give_up(self, "venue chưa có router".into());
        };
        if let Err(e) = self.approve(chain, &v.asset_token, router, amount_in).await {
            return give_up(self, e);
        }
        match self.swap("Bán lại", v, false, amount_in, min_out).await {
            Ok(_) => Outcome::SoldBack(reason),
            Err(e) => give_up(self, e),
        }
    }

    /// Final message and journal line: realized net from balance changes next to the estimate (FR-507, FR-509).
    async fn report(&mut self, p: &Prepared, outcome: &Outcome) {
        let mut now = self.read().await;
        for _ in 0..FINAL_READ_RETRIES {
            if now.is_ok() {
                break;
            }
            tokio::time::sleep(FINAL_READ_GAP).await;
            now = self.read().await;
        }
        let (net, changes) = match &now {
            Ok(now) => (
                Some(plan::value_of_changes(&self.change_list(now, true))),
                self.holdings
                    .iter()
                    .zip(&self.start)
                    .zip(now)
                    .filter(|((_, b), a)| b != a)
                    .map(|((h, b), a)| {
                        serde_json::json!({
                            "chain": h.chain, "token": h.symbol, "decimals": h.decimals,
                            "usd_e18": h.usd.to_string(),
                            "before": b.to_string(), "after": a.to_string(),
                        })
                    })
                    .collect(),
            ),
            Err(e) => {
                // Unknown result: never counted as zero; the operator checks before trading resumes.
                self.manual
                    .push(format!("lãi/lỗ thực tế: không đọc được số dư ({e})"));
                (None, Vec::new())
            }
        };
        let (icon, what) = match outcome {
            Outcome::Done => ("🏁", "hoàn tất".to_string()),
            Outcome::Failed(r) => ("🛑", format!("dừng: {r}")),
            Outcome::Held(r) => ("✋", format!("đang giữ token: {r}")),
            Outcome::SoldBack(r) => ("↩", format!("đã bán lại: {r}")),
        };
        let net_text = match net {
            Some(net) => format!("{} USD", signed_money(net)),
            None => "không đọc được số dư".to_string(),
        };
        self.say(format!(
            "{icon} {} {}: lãi thực tế {net_text} (ước tính {} USD ở {} USD)",
            self.d.low.asset_label,
            what,
            signed_money(p.trade.net_usd),
            p.trade.size_usd
        ));
        let reason = match outcome {
            Outcome::Done => None,
            Outcome::Failed(r) | Outcome::Held(r) | Outcome::SoldBack(r) => Some(r.clone()),
        };
        let side = |v: &VenuePrice| serde_json::json!({ "chain": v.chain_key, "dex": v.dex, "pool": v.pool.to_string() });
        let line = serde_json::json!({
            "finished_at": Timestamp::now().to_string(),
            "asset": self.d.low.asset_label,
            "kind": match self.d.kind { DeviationKind::SameChain => "same_chain", DeviationKind::CrossChain => "cross_chain" },
            "low": side(&self.d.low),
            "high": side(&self.d.high),
            "size_usd": p.trade.size_usd,
            "estimate_net_e18": p.trade.net_usd.to_string(),
            "realized_net_e18": net.map(|n| n.to_string()),
            "realized_net_usd": net.map(signed_money),
            "outcome": outcome.name(),
            "reason": reason,
            "steps": self.steps,
            "changes": changes,
        });
        self.ex.finish(
            self.config,
            &self.d.low.asset_label,
            net,
            outcome,
            line.to_string(),
        );
    }
}

/// Approve transactions (their amounts) that take an allowance from `current` to exactly `wanted`
/// (FR-504): nothing if it is already there, a reset to 0 before any other non-zero amount.
fn approval_steps(current: U256, wanted: U256) -> Vec<U256> {
    match (current == wanted, current.is_zero(), wanted.is_zero()) {
        (true, _, _) => vec![],
        (false, true, _) => vec![wanted],
        (false, false, true) => vec![U256::ZERO],
        (false, false, false) => vec![U256::ZERO, wanted],
    }
}

/// USD gas each part of a trade costs, to check the wallet can pay it on each chain (FR-503).
#[derive(Debug, Clone, Copy)]
struct GasNeeds {
    buy: UsdPrice,
    sell: UsdPrice,
    /// Approvals and wrapping on the low chain.
    approvals_low: UsdPrice,
    /// The sell's approval on the high chain (cross-chain only).
    approve_high: UsdPrice,
    /// The bridge's own cost, paid on the low chain (cross-chain only).
    bridge: UsdPrice,
}

impl GasNeeds {
    /// (needed on the low chain, needed on the high chain); same chain: everything on the one chain.
    fn split(&self, kind: DeviationKind) -> (UsdPrice, UsdPrice) {
        match kind {
            DeviationKind::SameChain => (self.buy + self.sell + self.approvals_low, U256::ZERO),
            DeviationKind::CrossChain => (
                self.buy + self.approvals_low + self.bridge,
                self.sell + self.approve_high,
            ),
        }
    }
}

/// What this trade got back of a token: the balance above its start, at most `cap` (what it put in).
/// Tokens the wallet held before the trade are never counted.
fn gained(start: U256, now: U256, cap: U256) -> U256 {
    now.saturating_sub(start).min(cap)
}

fn open_trade_path(config: &ScanConfig) -> PathBuf {
    config.settings.out_dir.join("open_trade.json")
}

/// After a restart that found `open_trade.json` (a live trade never finished): pause, cool the asset down
/// and return the notice listing what to check by hand.
fn recover_interrupted(gate: &mut Gate, marker: &str, now: Timestamp) -> String {
    gate.pause();
    let v: serde_json::Value = serde_json::from_str(marker).unwrap_or_default();
    let asset = v["asset"].as_str().unwrap_or("?");
    if v["asset"].is_string() {
        gate.record(asset, now, I256::ZERO, true);
    }
    let check: Vec<&str> = v["check"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str())
        .collect();
    format!(
        "⛔ Giao dịch {asset} bắt đầu lúc {} chưa kết thúc (bot bị dừng/khởi động lại giữa chừng). \
         Giao dịch tự động đang tạm dừng. Hãy kiểm tra ví thủ công:\n• {}\nRồi gửi /resume.",
        v["started_at"].as_str().unwrap_or("?"),
        if check.is_empty() {
            "số dư và allowance".to_string()
        } else {
            check.join("\n• ")
        }
    )
}

/// The venue's router from config; execution needs one on both venues.
fn router(config: &ScanConfig, v: &VenuePrice) -> Result<Address, String> {
    config.venues[v.venue].router.ok_or_else(|| {
        format!(
            "{} trên {} chưa có router trong config",
            v.dex, v.chain_name
        )
    })
}

fn chain_key(config: &ScanConfig, chain: &ScanChain) -> String {
    config
        .chains
        .iter()
        .find(|(_, c)| c.chain_id == chain.chain_id)
        .map(|(k, _)| k.clone())
        .unwrap_or_default()
}

fn spender_name(config: &ScanConfig, chain: &ScanChain, spender: Address) -> String {
    if spender == LIFI_DIAMOND {
        return "LI.FI".into();
    }
    let key = chain_key(config, chain);
    config
        .venues
        .iter()
        .find(|v| v.chain == key && v.router == Some(spender))
        .map_or_else(|| spender.to_string(), |v| format!("router {}", v.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::one_usd;
    use alloy::primitives::TxHash;

    fn usd(n: u64) -> UsdPrice {
        U256::from(n) * one_usd()
    }

    #[test]
    fn approval_steps_are_exact_and_reset_first() {
        let (z, five, nine) = (U256::ZERO, U256::from(5u8), U256::from(9u8));
        assert_eq!(approval_steps(five, five), Vec::<U256>::new());
        assert_eq!(approval_steps(z, five), [five]);
        assert_eq!(approval_steps(nine, five), [z, five]);
        // Revoking: only the reset.
        assert_eq!(approval_steps(nine, z), [z]);
        assert_eq!(approval_steps(z, z), Vec::<U256>::new());
    }

    #[test]
    fn gas_needs_cover_every_leg_on_its_chain() {
        let g = GasNeeds {
            buy: usd(3),
            sell: usd(4),
            approvals_low: usd(2),
            approve_high: usd(1),
            bridge: usd(5),
        };
        // Same chain: buy, sell and approvals all paid on the one chain.
        assert_eq!(g.split(DeviationKind::SameChain), (usd(9), U256::ZERO));
        // Cross-chain: buy + approvals + bridge on the low chain, sell + its approval on the high chain.
        assert_eq!(g.split(DeviationKind::CrossChain), (usd(10), usd(5)));
    }

    #[test]
    fn refund_counts_only_what_came_back_since_the_start() {
        let (start, bought) = (U256::from(100u8), U256::from(10u8));
        // The wallet already held 100: bridged away, nothing back yet → nothing to sell back.
        assert_eq!(gained(start, U256::from(100u8), bought), U256::ZERO);
        assert_eq!(gained(start, U256::from(107u8), bought), U256::from(7u8));
        // Never more than this trade bought.
        assert_eq!(gained(start, U256::from(150u8), bought), bought);
        assert_eq!(gained(start, U256::from(90u8), bought), U256::ZERO);
    }

    #[test]
    fn an_interrupted_trade_pauses_and_cools_its_asset() {
        let marker = serde_json::json!({
            "asset": "UNI", "started_at": "2026-12-22T10:00:00Z",
            "check": ["allowance UNI → router PancakeSwap v3 (Ethereum)"],
        })
        .to_string();
        let mut gate = Gate::default();
        let now: Timestamp = "2026-12-22T10:05:00Z".parse().unwrap();
        let notice = recover_interrupted(&mut gate, &marker, now);
        assert!(gate.is_paused());
        let s = ExecutionSettings::default();
        gate.resume(now);
        assert!(matches!(
            gate.check("UNI", now, &s),
            Err(Closed::Cooling(_))
        ));
        assert!(
            notice.contains("UNI") && notice.contains("2026-12-22T10:00:00Z"),
            "{notice}"
        );
        assert!(
            notice.contains("allowance UNI → router PancakeSwap v3 (Ethereum)"),
            "{notice}"
        );
        assert!(notice.contains("/resume"), "{notice}");
        // An unreadable marker still pauses.
        let mut gate = Gate::default();
        recover_interrupted(&mut gate, "garbage", now);
        assert!(gate.is_paused());
    }

    #[test]
    fn answers_are_parsed_strictly() {
        assert_eq!(parse_answer("sell:12"), Some((12, true)));
        assert_eq!(parse_answer("hold:3"), Some((3, false)));
        for bad in ["sell", "buy:1", "sell:x", "hold:-1", ""] {
            assert_eq!(parse_answer(bad), None, "{bad}");
        }
    }

    #[test]
    fn tx_messages_link_the_explorer_and_say_what_failed() {
        let config = ScanConfig::default_config();
        let base = &config.chains["base"];
        let h = TxHash::with_last_byte(0xab);
        let ok = tx_message("Mua", base, "10 USDC → 0.003 WETH", &Ok(Sent::Success(h)));
        assert!(
            ok.starts_with("✅ Mua · Base: 10 USDC → 0.003 WETH\nhttps://basescan.org/tx/0x"),
            "{ok}"
        );
        assert!(ok.ends_with("ab"));
        let rev = tx_message("Bán", base, "x", &Ok(Sent::Reverted(h)));
        assert!(rev.starts_with("❌ Bán · Base: bị revert"), "{rev}");
        let none = tx_message("Bán", base, "x", &Err("simulation failed: STF".into()));
        assert_eq!(
            none,
            "❌ Bán · Base: không gửi được (x): simulation failed: STF"
        );
        let mut no_explorer = base.clone();
        no_explorer.explorer = None;
        assert!(
            tx_message("Wrap", &no_explorer, "x", &Ok(Sent::NoReceipt(h)))
                .ends_with(&h.to_string())
        );
    }

    #[test]
    fn status_shows_address_and_state_never_secrets() {
        let text = status_text(
            ExecutionMode::DryRun,
            true,
            Address::with_last_byte(1),
            usd(12),
            50,
            Some("UNI: a → b"),
        );
        assert!(text.contains("dry run · đang tạm dừng"), "{text}");
        assert!(text.contains(&Address::with_last_byte(1).to_string()));
        assert!(text.contains("Lỗ 24h: 12.00 / 50 USD"));
        assert!(text.contains("Đang giao dịch: UNI: a → b"));
    }

    #[test]
    fn signed_money_shows_the_sign() {
        assert_eq!(signed_money(I256::try_from(usd(3)).unwrap()), "+3.00");
        assert_eq!(signed_money(-I256::try_from(usd(3)).unwrap()), "-3.00");
    }

    #[test]
    fn holdings_cover_each_balance_once() {
        let config = ScanConfig::default_config();
        let base = &config.chains["base"];
        let weth = base.wrapped_native.clone();
        let usdc = base.stables[0].clone();
        let asset = Token {
            symbol: "UNI".into(),
            address: Address::with_last_byte(9),
            decimals: 18,
        };
        let venue = |quote: &Token, venue: usize, price: u64| VenuePrice {
            asset: 0,
            asset_label: "UNI".into(),
            venue,
            chain_key: "base".into(),
            chain_name: "Base".into(),
            dex: "x".into(),
            fee: 3_000,
            pair: "UNI/x".into(),
            pool: Address::with_last_byte(venue as u8),
            price_usd: usd(price),
            tvl_usd: usd(1),
            block: 1,
            asset_token: asset.clone(),
            quote_token: quote.clone(),
            quote_usd: if quote.address == weth.address {
                usd(2_990)
            } else {
                usd(1)
            },
        };
        let d = Deviation {
            low: venue(&weth, 0, 10),
            high: venue(&usdc, 1, 11),
            kind: DeviationKind::SameChain,
            spread_bp100: U256::ZERO,
        };
        let native = BTreeMap::from([("base".to_string(), usd(3_000))]);
        let h = holdings(&d, &config, &native);
        let names: Vec<_> = h.iter().map(|h| h.symbol.as_str()).collect();
        assert_eq!(names, ["ETH", "WETH", "UNI", "USDC"]);
        // The wrapped native is valued like the native coin, the asset at the low price.
        assert_eq!(h[1].usd, usd(3_000));
        assert_eq!(h[2].usd, usd(10));
        assert!(h[2].asset && !h[3].asset);
    }
}
