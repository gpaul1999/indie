//! Automatic trade execution in `watch` (specs/005-trade-execution): one trade at a time from the one
//! wallet, every transaction reported as a Telegram reply to the deviation alert. Pure math lives in
//! `plan`, the start rules (pause, cooldown, daily loss) in `gate`.

pub mod gate;
pub mod plan;
mod run;
mod steps;
mod text;

use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use alloy::primitives::{Address, I256, U256};
use jiff::Timestamp;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::config::Token;
use crate::fees::Lifi;
use crate::notify::{self, Outgoing, Telegram, Update, money};
use crate::price::UsdPrice;
use crate::profit::Estimate;
use crate::scan::config::{ExecutionMode, ExecutionSettings, ScanConfig};
use crate::scan::deviation::Deviation;
use crate::wallet::{Wallet, chain_error};
use gate::{Closed, Gate};
use run::Run;
use text::*;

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
    /// Config of the last cycle, for `/status` and `/resume`.
    config: Mutex<ScanConfig>,
    /// Skip and dry-run notices: when each alert (reply key) last got one.
    noticed: Mutex<HashMap<String, Timestamp>>,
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
            config: Mutex::new(config.clone()),
            noticed: Mutex::new(HashMap::new()),
            open: Mutex::new(None),
            asks: Mutex::new(HashMap::new()),
            next_ask: AtomicU64::new(1),
            marker: open_trade_path(config),
        }
    }

    pub fn address(&self) -> Address {
        self.wallet.address()
    }

    pub fn can_sign(&self) -> bool {
        self.wallet.can_sign()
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
        *self.config.lock().unwrap() = config.clone();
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
        if s.mode == ExecutionMode::Live && !self.wallet.can_sign() {
            self.notice(
                d,
                s,
                "⏭ execution.mode = \"live\" cần WALLET_PRIVATE_KEY; ví hiện chỉ đọc nên không giao dịch."
                    .into(),
            );
            return;
        }
        let Ok(_busy) = self.busy.try_lock() else {
            eprintln!("execution: a trade is in progress, skipping {asset}");
            return;
        };
        let checked = self.gate.lock().unwrap().check(&asset, Timestamp::now(), s);
        match checked {
            Ok(()) => {}
            Err(Closed::DailyLoss(loss)) => {
                // Losses rebuilt from the journal at start; after a trade `finish` says it at once.
                let _ = self
                    .tx
                    .send(plain(daily_loss_text(loss, s.max_daily_loss_usd)));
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
                                if let Some(text) = self.on_command(&c).await {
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

    async fn on_command(&self, command: &str) -> Option<String> {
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
                let now = Timestamp::now();
                self.gate.lock().unwrap().resume(now);
                let journal = journal_path(&self.config.lock().unwrap());
                if let Err(e) = append_line(&journal, &gate::resume_line(now)) {
                    eprintln!("trades.jsonl: {e}");
                }
                Some(
                    "▶ Giao dịch tự động chạy lại (lỗ trước đó không còn tính vào giới hạn ngày)."
                        .into(),
                )
            }
            "/status" => {
                let config = self.config.lock().unwrap().clone();
                let balances = self.balance_lines(&config).await;
                let s = &config.execution;
                let gate = self.gate.lock().unwrap();
                Some(status_text(
                    s.mode,
                    gate.is_paused(),
                    self.address(),
                    gate.loss_24h(Timestamp::now()),
                    s.max_daily_loss_usd,
                    self.open.lock().unwrap().as_deref(),
                    &balances,
                ))
            }
            _ => None,
        }
    }

    /// Native coin, wrapped native and stables on every configured chain (D11).
    async fn balance_lines(&self, config: &ScanConfig) -> Vec<String> {
        let reads = config.chains.values().map(|chain| async move {
            let tokens: Vec<&Token> = std::iter::once(&chain.wrapped_native)
                .chain(&chain.stables)
                .collect();
            let addresses: Vec<Address> = tokens.iter().map(|t| t.address).collect();
            match self.wallet.balances(chain, &addresses).await {
                Ok((native, b)) => {
                    let held: Vec<(&Token, U256)> = tokens.into_iter().zip(b).collect();
                    balance_line(chain, native, &held)
                }
                Err(e) => format!("{}: lỗi đọc số dư ({})", chain.name, chain_error(&e, chain)),
            }
        });
        futures::future::join_all(reads).await
    }

    /// A skip or dry-run notice under `d`'s alert, at most once per `cooldown_secs` per alert: the alert
    /// itself repeats every cycle.
    fn notice(&self, d: &Deviation, s: &ExecutionSettings, text: String) {
        let key = notify::reply_key(d);
        let now = Timestamp::now();
        let mut noticed = self.noticed.lock().unwrap();
        if notice_due(noticed.get(&key).copied(), now, s.cooldown_secs) {
            noticed.insert(key, now);
            self.say(d, text, vec![]);
        }
    }

    fn say(&self, d: &Deviation, text: String, buttons: Vec<(String, String)>) {
        let _ = self.tx.send(Outgoing {
            cycle: None,
            text,
            reply_key: None,
            reply_to_key: Some(notify::reply_key(d)),
            buttons,
            silent: false,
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
        let mut gate = self.gate.lock().unwrap();
        gate.record(
            asset,
            now,
            net.unwrap_or_default(),
            net.is_none() || *outcome != Outcome::Done,
        );
        if let Err(e) = append_line(&journal_path(config), &line) {
            eprintln!("trades.jsonl: {e}");
        }
        let s = &config.execution;
        if let Some(loss) = gate.daily_loss_hit(now, s) {
            let _ = self
                .tx
                .send(plain(daily_loss_text(loss, s.max_daily_loss_usd)));
        }
    }
}

fn daily_loss_text(loss: UsdPrice, max_usd: u64) -> String {
    format!(
        "⛔ Tạm dừng giao dịch tự động: lỗ 24h {} USD ≥ giới hạn {max_usd} USD. Gửi /resume để chạy lại.",
        money(loss)
    )
}

/// Whether a notice last sent at `last` may be sent again at `now`.
fn notice_due(last: Option<Timestamp>, now: Timestamp, every_secs: u64) -> bool {
    last.is_none_or(|at| now.duration_since(at).as_secs() >= every_secs as i64)
}

fn plain(text: String) -> Outgoing {
    Outgoing {
        cycle: None,
        text,
        reply_key: None,
        reply_to_key: None,
        buttons: vec![],
        silent: false,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_notices_repeat_at_most_once_per_period() {
        let now: Timestamp = "2026-12-22T10:00:00Z".parse().unwrap();
        let ago = |secs: i64| now - jiff::SignedDuration::from_secs(secs);
        assert!(notice_due(None, now, 3_600));
        assert!(!notice_due(Some(ago(600)), now, 3_600));
        assert!(notice_due(Some(ago(3_600)), now, 3_600));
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
}
