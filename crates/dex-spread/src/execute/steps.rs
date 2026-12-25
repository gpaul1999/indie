//! The transactions of a trade: wrap, approvals, swaps, bridge, ask flow and sell-back (FR-504 – FR-508).

use super::plan::*;
use super::run::*;
use super::text::*;
use super::*;
use crate::config::Token;
use crate::dex::{IERC20, IV3SwapRouter, IWETH9};
use crate::fees::BridgeStatus;
use crate::notify::{self, amount};
use crate::profit::{self};
use crate::scan::config::ScanChain;
use crate::scan::deviation::DeviationKind;
use crate::scan::valuation::VenuePrice;
use crate::wallet::{Sent, chain_error};
use alloy::primitives::{Address, Bytes, I256, TxHash, U256, aliases::U24};
use alloy::sol_types::SolCall;
use jiff::Timestamp;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

impl Run<'_> {
    pub(super) async fn execute(&mut self, p: &Prepared) -> Outcome {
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
            .approve(
                &low.chain_key,
                &low.quote_token,
                router_low,
                t.buy.amount_in,
            )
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

    /// Approve exactly `amount_wanted` of `token` on chain `chain_key` (FR-504): a different non-zero
    /// allowance is set to 0 first.
    pub(super) async fn approve(
        &mut self,
        chain_key: &str,
        token: &Token,
        spender: Address,
        amount_wanted: U256,
    ) -> Result<(), String> {
        let a = Approval {
            chain: chain_key.to_string(),
            token: token.clone(),
            spender,
        };
        if !self.approved.contains(&a) {
            self.approved.push(a.clone());
        }
        let chain = &self.config.chains[chain_key];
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
            self.approve_tx(step, &a, value).await?;
        }
        Ok(())
    }

    pub(super) async fn approve_tx(
        &mut self,
        step: &str,
        a: &Approval,
        value: U256,
    ) -> Result<(), String> {
        let chain = &self.config.chains[&a.chain];
        let detail = format!(
            "{} {} cho {}",
            amount(value, a.token.decimals),
            a.token.symbol,
            spender_name(self.config, &a.chain, a.spender)
        );
        let data = IERC20::approveCall {
            spender: a.spender,
            amount: value,
        }
        .abi_encode()
        .into();
        self.send(step, chain, a.token.address, data, U256::ZERO, &detail)
            .await
            .map(drop)
    }

    /// Leftover allowances after the trade go back to 0 (FR-504, SC-501).
    /// Also run before the ask flow waits, so no allowance stays live while it waits.
    pub(super) async fn revoke_leftovers(&mut self) {
        for a in self.approved.clone() {
            let chain = &self.config.chains[&a.chain];
            let what = format!(
                "allowance {} → {} ({})",
                a.token.symbol,
                spender_name(self.config, &a.chain, a.spender),
                chain.name
            );
            let left = match self
                .ex
                .wallet
                .allowance(chain, a.token.address, a.spender)
                .await
            {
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
                    .push(format!("{what}: còn {}", amount(left, a.token.decimals)));
                continue;
            }
            if self
                .approve_tx("Thu hồi approve", &a, U256::ZERO)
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
    pub(super) async fn send(
        &mut self,
        step: &str,
        chain: &ScanChain,
        to: Address,
        data: Bytes,
        value: U256,
        detail: &str,
    ) -> Result<TxHash, String> {
        self.may_send(step)?;
        let sent = self
            .ex
            .wallet
            .send(chain, to, data, value)
            .await
            .map_err(|e| chain_error(&e, chain));
        self.settle(step, chain, detail, sent, "")
    }

    /// Nothing more is sent once a transaction went without receipt.
    fn may_send(&self, step: &str) -> Result<(), String> {
        if self.halted {
            return Err(format!(
                "{step}: không gửi vì giao dịch trước chưa có receipt"
            ));
        }
        Ok(())
    }

    /// Report the transaction (FR-507) and journal it. `Err` unless it succeeded on-chain; a revert's
    /// error ends with `revert_hint`.
    fn settle(
        &mut self,
        step: &str,
        chain: &ScanChain,
        detail: &str,
        sent: Result<Sent, String>,
        revert_hint: &str,
    ) -> Result<TxHash, String> {
        self.say(tx_message(step, chain, detail, &sent));
        self.record(step, chain, &sent);
        match sent {
            Ok(Sent::Success(h)) => Ok(h),
            Ok(Sent::Reverted(_)) => Err(format!("{step} bị revert{revert_hint}")),
            Ok(Sent::NoReceipt(_)) => Err(format!("{step} chưa có receipt")),
            Err(e) => Err(format!("{step}: {e}")),
        }
    }

    /// Journal the step; a transaction without a receipt halts the trade (it may still be mined, and the
    /// next one could reuse its nonce).
    pub(super) fn record(&mut self, step: &str, chain: &ScanChain, sent: &Result<Sent, String>) {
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
    pub(super) async fn swap(
        &mut self,
        step: &str,
        v: &VenuePrice,
        buy: bool,
        amount_in: U256,
        min_out: U256,
    ) -> Result<U256, String> {
        let chain = self.chain(v);
        let router = router(self.config, v)?;
        self.may_send(step)?;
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
        self.settle(
            step,
            chain,
            &detail,
            sent,
            " (giá đã chạy quá mức tối thiểu?)",
        )
        .map(|_| got)
    }

    /// Sell `amount` of the asset on the high pool, at a minimum that keeps `min_profit_usd` after
    /// everything spent so far (D5). Anything short of that goes to the ask flow.
    pub(super) async fn sell(&mut self, p: &Prepared, amount_in: U256) -> Outcome {
        let high = &self.d.high;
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
            .approve(&high.chain_key, &high.asset_token, router, amount_in)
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
    pub(super) async fn bridge(&mut self, p: &Prepared, bought: U256) -> Result<U256, Outcome> {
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
                self.settings().lifi_diamond,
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
            .approve(
                &low.chain_key,
                &low.asset_token,
                self.settings().lifi_diamond,
                bought,
            )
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
                    let got = match self.gained_since_start(&high.chain_key, token, got).await {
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
                        .gained_since_start(&low.chain_key, low.asset_token.address, bought)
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
    pub(super) async fn ask(&mut self, pos: Position<'_>, reason: String) -> Outcome {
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
    pub(super) async fn sell_back(&mut self, pos: Position<'_>, reason: String) -> Outcome {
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
        if let Err(e) = self
            .approve(&v.chain_key, &v.asset_token, router, amount_in)
            .await
        {
            return give_up(self, e);
        }
        match self.swap("Bán lại", v, false, amount_in, min_out).await {
            Ok(_) => Outcome::SoldBack(reason),
            Err(e) => give_up(self, e),
        }
    }
}
