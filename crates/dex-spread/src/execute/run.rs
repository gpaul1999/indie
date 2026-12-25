//! One trade: the checks before it (FR-503), its balances and its report (FR-507, FR-509).

use super::plan::*;
use super::text::*;
use super::*;
use crate::config::Token;
use crate::fees::{self, GasContext};
use crate::notify::{self, amount, money};
use crate::price::UsdPrice;
use crate::profit::{self, Trade};
use crate::scan::config::{ExecutionMode, ExecutionSettings, ScanChain, ScanConfig};
use crate::scan::deviation::{Deviation, DeviationKind};
use crate::scan::valuation::VenuePrice;
use crate::wallet::chain_error;
use alloy::primitives::{Address, I256, U256};
use jiff::Timestamp;
use std::collections::BTreeMap;
use std::path::Path;

/// One balance the trade can change: the native coin (`token: None`) or an ERC-20.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Holding {
    pub(super) chain: String,
    pub(super) token: Option<Address>,
    pub(super) symbol: String,
    pub(super) decimals: u8,
    pub(super) usd: UsdPrice,
    /// The traded asset: excluded when working out what the sell must bring.
    pub(super) asset: bool,
}

/// Every balance a trade of `d` touches, once each: native coin, quote token and asset on each chain.
/// Assets are valued at the low price; the wrapped native at the native price, so wrapping nets to zero.
pub(super) fn holdings(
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

/// An allowance the trade sets: `token` on chain `chain` (config key) for `spender`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Approval {
    pub(super) chain: String,
    pub(super) token: Token,
    pub(super) spender: Address,
}

/// What the checks before the first transaction settled (FR-503).
pub(super) struct Prepared {
    pub(super) trade: Trade,
    /// Profit the swaps may give up (D5), USD ×10^18.
    pub(super) budget: UsdPrice,
    /// Native coin to wrap first (D4), wei.
    pub(super) wrap: U256,
    pub(super) buy_min: U256,
    pub(super) gas_high: GasContext,
    /// Native coin price on the high chain (checked non-zero in `prepare`).
    pub(super) native_high: UsdPrice,
}

/// One trade in progress.
pub(super) struct Run<'a> {
    pub(super) ex: &'a Executor,
    pub(super) config: &'a ScanConfig,
    pub(super) d: &'a Deviation,
    pub(super) native_usd: &'a BTreeMap<String, UsdPrice>,
    pub(super) holdings: Vec<Holding>,
    pub(super) start: Vec<U256>,
    /// Every approval made, revoked at the end (and before the ask flow) if anything is left.
    pub(super) approved: Vec<Approval>,
    pub(super) steps: Vec<serde_json::Value>,
    /// A transaction got no receipt: its nonce may still be pending, so nothing more is sent.
    pub(super) halted: bool,
    /// What the operator must check by hand; non-empty → execution pauses after this trade.
    pub(super) manual: Vec<String>,
}

/// Where an unsold asset sits, for the ask flow.
pub(super) struct Position<'a> {
    /// The pool to sell back on: high after the bridge, low before or after a refund.
    pub(super) venue: &'a VenuePrice,
    pub(super) amount: U256,
}

impl<'a> Run<'a> {
    pub(super) fn new(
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

    pub(super) fn chain(&self, v: &VenuePrice) -> &'a ScanChain {
        &self.config.chains[&v.chain_key]
    }

    pub(super) fn settings(&self) -> &'a ExecutionSettings {
        &self.config.execution
    }

    pub(super) fn say(&self, text: String) {
        self.ex.say(self.d, text, vec![]);
    }

    /// A skip or dry-run message: not repeated for the same alert every cycle.
    fn notice(&self, text: String) {
        self.ex.notice(self.d, self.settings(), text);
    }

    pub(super) async fn go(&mut self, est: &Trade) {
        let p = match self.prepare(est).await {
            Ok(p) => p,
            Err(reason) => {
                self.notice(format!(
                    "⏭ Không giao dịch {}: {reason}",
                    self.d.low.asset_label
                ));
                return;
            }
        };
        if self.settings().mode != ExecutionMode::Live {
            self.notice(self.dry_run_text(&p));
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
    pub(super) fn write_marker(&self, path: &Path) -> std::io::Result<()> {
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
    pub(super) fn halt(&mut self, reason: String) {
        self.halted = true;
        self.manual.push(reason);
    }

    pub(super) async fn prepare(&mut self, est: &Trade) -> Result<Prepared, String> {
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
    pub(super) fn quote_price(&self, v: &VenuePrice) -> UsdPrice {
        let h = self
            .holdings
            .iter()
            .find(|h| h.chain == v.chain_key && h.token == Some(v.quote_token.address));
        h.map_or(v.quote_usd, |h| h.usd)
    }

    /// USD gas of the sell on the high chain (swap + its approval). Overflow counts as unpayable
    /// (`U256::MAX`), so a minimum is never loosened.
    pub(super) fn sell_gas_usd(&self, p: &Prepared, pool_gas: u64) -> UsdPrice {
        let dec = self.chain(&self.d.high).wrapped_native.decimals;
        let swap = fees::swap_gas_usd(pool_gas, &p.gas_high, p.native_high, dec);
        let approve = fees::tx_gas_usd(APPROVE_GAS, &p.gas_high, p.native_high, dec);
        match (swap, approve) {
            (Some(a), Some(b)) => a.saturating_add(b),
            _ => U256::MAX,
        }
    }

    pub(super) fn native_price(&self, v: &VenuePrice) -> Result<UsdPrice, String> {
        self.native_usd
            .get(&v.chain_key)
            .copied()
            .filter(|p| !p.is_zero())
            .ok_or_else(|| format!("chưa có giá native trên {}", v.chain_name))
    }

    pub(super) fn dry_run_text(&self, p: &Prepared) -> String {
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
    pub(super) async fn read(&self) -> Result<Vec<U256>, String> {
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
    pub(super) async fn changes(&self, with_asset: bool) -> Result<I256, String> {
        let now = self.read().await?;
        Ok(plan::value_of_changes(&self.change_list(&now, with_asset)))
    }

    pub(super) fn change_list(&self, now: &[U256], with_asset: bool) -> Vec<plan::Change> {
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

    /// What this trade gained of `token` on chain `key` since its start, at most `cap` (see `gained`).
    pub(super) async fn gained_since_start(
        &self,
        key: &str,
        token: Address,
        cap: U256,
    ) -> Result<U256, String> {
        let i = self
            .holdings
            .iter()
            .position(|h| h.chain == key && h.token == Some(token))
            .expect("the asset is a holding of the trade");
        let now = self.balance_of(&self.config.chains[key], token).await?;
        Ok(gained(self.start[i], now, cap))
    }

    pub(super) async fn balance_of(
        &self,
        chain: &ScanChain,
        token: Address,
    ) -> Result<U256, String> {
        let (_, b) = self
            .ex
            .wallet
            .balances(chain, &[token])
            .await
            .map_err(|e| chain_error(&e, chain))?;
        Ok(b[0])
    }

    /// Final message and journal line: realized net from balance changes next to the estimate (FR-507, FR-509).
    pub(super) async fn report(&mut self, p: &Prepared, outcome: &Outcome) {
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
        let mut line = deviation_json(self.d);
        line["size_usd"] = p.trade.size_usd.into();
        line["estimate_net_e18"] = p.trade.net_usd.to_string().into();
        line["realized_net_e18"] = net.map(|n| n.to_string()).into();
        line["realized_net_usd"] = net.map(signed_money).into();
        line["outcome"] = outcome.name().into();
        line["reason"] = reason.into();
        line["steps"] = self.steps.clone().into();
        line["changes"] = changes.into();
        self.ex.finish(
            self.config,
            &self.d.low.asset_label,
            net,
            outcome,
            line.to_string(),
        );
    }
}

/// The deviation part of a `trades.jsonl` line (FR-509): when, what, both venues with their prices.
pub(super) fn deviation_json(d: &Deviation) -> serde_json::Value {
    let side = |v: &VenuePrice| {
        serde_json::json!({
            "chain": v.chain_key, "dex": v.dex, "pool": v.pool.to_string(),
            "quote": v.quote_token.symbol, "price_usd_e18": v.price_usd.to_string(),
        })
    };
    serde_json::json!({
        "finished_at": Timestamp::now().to_string(),
        "asset": d.low.asset_label,
        "kind": match d.kind { DeviationKind::SameChain => "same_chain", DeviationKind::CrossChain => "cross_chain" },
        "spread_bp100": d.spread_bp100.to_string(),
        "low": side(&d.low),
        "high": side(&d.high),
    })
}

/// The venue's router from config; execution needs one on both venues.
pub(super) fn router(config: &ScanConfig, v: &VenuePrice) -> Result<Address, String> {
    config.venues[v.venue].router.ok_or_else(|| {
        format!(
            "{} trên {} chưa có router trong config",
            v.dex, v.chain_name
        )
    })
}

pub(super) fn spender_name(config: &ScanConfig, chain_key: &str, spender: Address) -> String {
    if spender == config.execution.lifi_diamond {
        return "LI.FI".into();
    }
    config
        .venues
        .iter()
        .find(|v| v.chain == chain_key && v.router == Some(spender))
        .map_or_else(|| spender.to_string(), |v| format!("router {}", v.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::one_usd;

    fn usd(n: u64) -> UsdPrice {
        U256::from(n) * one_usd()
    }

    fn uni_deviation(config: &ScanConfig) -> Deviation {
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
        Deviation {
            low: venue(&weth, 0, 10),
            high: venue(&usdc, 1, 11),
            kind: DeviationKind::SameChain,
            spread_bp100: U256::ZERO,
        }
    }

    #[test]
    fn journal_keeps_the_deviation_prices_and_spread() {
        let config = ScanConfig::default_config();
        let mut d = uni_deviation(&config);
        d.spread_bp100 = U256::from(100_000u32);
        let j = deviation_json(&d);
        assert_eq!(j["spread_bp100"], "100000");
        assert_eq!(j["low"]["price_usd_e18"], usd(10).to_string());
        assert_eq!(j["high"]["price_usd_e18"], usd(11).to_string());
        assert_eq!(j["low"]["quote"], "WETH");
        assert_eq!(j["high"]["quote"], "USDC");
        assert_eq!(j["low"]["chain"], "base");
    }

    #[test]
    fn holdings_cover_each_balance_once() {
        let config = ScanConfig::default_config();
        let d = uni_deviation(&config);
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
