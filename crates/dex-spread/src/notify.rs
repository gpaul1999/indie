//! Telegram notifications for `watch` (specs/003-telegram-watch FR-303, FR-305, FR-306).
//! Outbound HTTPS only; the bot token is never written to logs or errors.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use alloy::primitives::{I256, U256};
use anyhow::{Result, anyhow, bail};
use reqwest::{Client, StatusCode, header::CONTENT_TYPE};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::cex::Market;
use crate::cex::opportunity::CexDeviation;
use crate::format::{format_price, format_spread, group_thousands};
use crate::price::{USD_DECIMALS, UsdPrice, one_usd};
use crate::profit::{
    Bridge, CexEstimate, CexRoute, Estimate, Swap, Trade, amount_to_usd, diff_bp100,
    fill_price_usd, rescale,
};
use crate::scan::config::ScanConfig;
use crate::scan::deviation::{Deviation, DeviationKind};
use crate::scan::report::{format_usd_adaptive, format_usd_whole, venue_label};
use crate::scan::valuation::VenuePrice;
use crate::spread::bps_to_bp100;

/// Identifies a deviation's alert message across the send queue, so its execution-cost follow-up
/// can reply to it on Telegram — `run_sender` remembers each sent message's id under this key.
/// The ordered pool-address pair is stable across cycles: the same deviation keeps resending
/// under the same key while it persists, so a late follow-up still replies to the latest alert.
pub fn reply_key(d: &Deviation) -> String {
    format!("{}-{}", d.low.pool, d.high.pool)
}

/// One plain-text message per deviation.
pub fn format_deviation(d: &Deviation) -> String {
    let kind = match d.kind {
        DeviationKind::CrossChain => "🔗 khác chain",
        DeviationKind::SameChain => "🏠 cùng chain",
    };
    let mut m = format!(
        "📊 {} lệch {} · {kind}\n",
        d.low.asset_label,
        format_spread(Some(d.spread_bp100))
    );
    for (icon, label, v) in [("🟢", "Rẻ", &d.low), ("🔴", "Đắt", &d.high)] {
        m += &format!(
            "{icon} {label}: {} (phí pool)\n  {} @ {} USD · TVL {} USD\n  pool {} · block {}\n",
            venue_label(v),
            v.pair,
            format_usd_adaptive(v.price_usd),
            format_usd_whole(v.tvl_usd),
            v.pool,
            v.block
        );
    }
    m
}

/// Follow-up to `format_deviation` (specs/004 FR-406): what executing it at the best trade size would
/// return, with each cost named; a part that could not be priced is said, never counted as zero.
pub fn format_estimate(d: &Deviation, e: &Estimate) -> String {
    let asset = &d.low.asset_label;
    if let Some(why) = &e.blocked {
        return format!("🚫 {asset} · bỏ qua, không giao dịch: {why}");
    }
    let t = match &e.result {
        Ok(t) => t,
        Err(reason) => return format!("⚠ {asset} · không ước tính được lợi nhuận: {reason}"),
    };
    let tried = format!(
        "đã thử {} – {} USD",
        group_thousands(&e.sizes.0.to_string()),
        group_thousands(&e.sizes.1.to_string())
    );
    let size = group_thousands(&t.size_usd.to_string());
    let mut m = if t.net_usd > I256::ZERO {
        format!("💰 {asset} · ước tính khi thực hiện: lãi nhất ở lệnh {size} USD ({tried})\n")
    } else {
        format!(
            "📉 {asset} · ước tính khi thực hiện: không có lãi ở cỡ lệnh nào ({tried}); đỡ lỗ nhất: lệnh {size} USD\n"
        )
    };
    let (low, high) = (&d.low, &d.high);
    let leg = |verb: &str, v: &VenuePrice, swap: &Swap, buy: bool, usd: UsdPrice| {
        let (tin, tout) = if buy {
            (&v.quote_token, &v.asset_token)
        } else {
            (&v.asset_token, &v.quote_token)
        };
        let asset_amount = if buy { swap.amount_out } else { swap.amount_in };
        let fill = fill_price_usd(usd, asset_amount, v.asset_token.decimals).unwrap_or_default();
        format!(
            "{verb} {}: {} {} → {} {} · giá khớp {} USD ({} so với giá báo)\n",
            venue_label(v),
            amount(swap.amount_in, tin.decimals),
            tin.symbol,
            amount(swap.amount_out, tout.decimals),
            tout.symbol,
            format_usd_adaptive(fill),
            signed_pct(diff_bp100(fill, v.price_usd).unwrap_or_default()),
        )
    };
    m += &leg("🟢 Mua", low, &t.buy, true, t.in_usd);
    match &t.bridge {
        Bridge::NotNeeded => {}
        Bridge::Quoted(q) => {
            m += &format!(
                "🌉 Cầu {} ({}): {} → {} {} · phí trả thêm {} USD\n",
                q.tool,
                duration(q.duration_secs),
                amount(t.buy.amount_out, low.asset_token.decimals),
                amount(q.to_amount, high.asset_token.decimals),
                high.asset_token.symbol,
                money(q.extra_usd),
            )
        }
        Bridge::NotAsked => m += "🌉 Cầu: không hỏi giá vì lệnh đã lỗ trước phí cầu\n",
        Bridge::Failed(reason) => {
            m += &format!("🌉 Cầu: chưa có báo giá ({reason}); kết quả dưới đây chưa trừ phí cầu\n")
        }
    }
    m += &leg("🔴 Bán", high, &t.sell, false, t.out_usd);
    let gas = |g: Option<UsdPrice>| {
        g.map_or("chưa tính được".into(), |g| {
            format!("{} USD", money(g))
        })
    };
    m += &match d.kind {
        DeviationKind::SameChain => format!(
            "⛽ Gas 2 swap trên {}: {}\n",
            low.chain_name,
            gas(t.gas_low_usd.zip(t.gas_high_usd).map(|(a, b)| a + b))
        ),
        DeviationKind::CrossChain => format!(
            "⛽ Gas: {} {} · {} {}\n",
            low.chain_name,
            gas(t.gas_low_usd),
            high.chain_name,
            gas(t.gas_high_usd)
        ),
    };
    for note in &t.notes {
        m += &format!("⚠ Chưa tính: {note}\n");
    }
    m += &net_line("", t.net_usd, t.in_usd);
    if !t.notes.is_empty() || matches!(t.bridge, Bridge::Failed(_)) {
        m += " · chưa đủ chi phí";
    }
    match &e.cex_route {
        Some(Ok(r)) => m += &route_text(d, t, r),
        Some(Err(why)) => m += &format!("\n🏦 Qua sàn: {why}"),
        None => {}
    }
    m
}

/// `✅ Lãi ròng{what}: +30.03 USD (+1.21% vốn)`.
fn net_line(what: &str, net: I256, in_usd: UsdPrice) -> String {
    let (icon, label) = if net > I256::ZERO {
        ("✅", "Lãi ròng")
    } else {
        ("📉", "Lỗ ròng")
    };
    let pct = if in_usd.is_zero() {
        U256::ZERO
    } else {
        net.unsigned_abs() * U256::from(1_000_000u64) / in_usd
    };
    let sign = if net.is_negative() { "−" } else { "+" };
    format!(
        "{icon} {label}{what}: {sign}{} USD ({sign}{} vốn)",
        money(net.unsigned_abs()),
        format_spread(Some(pct))
    )
}

/// specs/006 FR-605: the route through an exchange, after the LI.FI result.
fn route_text(d: &Deviation, t: &Trade, r: &CexRoute) -> String {
    let (low, high) = (&d.low, &d.high);
    let sym = &high.asset_token.symbol;
    let confirms = r
        .confirms
        .map_or(String::new(), |n| format!(" ({n} xác nhận)"));
    let fee = match r.fee_units {
        Some(units) => format!(
            "phí rút {} {sym} (~{} USD)",
            amount(units, high.asset_token.decimals),
            money(amount_to_usd(
                units,
                high.asset_token.decimals,
                high.price_usd
            ))
        ),
        None => "phí rút chưa rõ".into(),
    };
    let gas = r.deposit_gas_usd.map_or("chưa tính được".into(), |g| {
        format!("{} USD", money(g))
    });
    let mut m = format!(
        "\n🏦 Qua sàn {} thay cho cầu (chỉ quan sát): nạp trên {}{confirms} → rút trên {}, {fee}\n",
        r.exchange.name(),
        low.chain_name,
        high.chain_name,
    );
    m += &format!(
        "🔴 Bán {}: {} {sym} → {} {} · ⛽ nạp {gas}\n",
        venue_label(high),
        amount(r.sell.amount_in, high.asset_token.decimals),
        amount(r.sell.amount_out, high.quote_token.decimals),
        high.quote_token.symbol,
    );
    m += &net_line(" qua sàn", r.net_usd, t.in_usd);
    if r.fee_units.is_none() || r.deposit_gas_usd.is_none() || !t.notes.is_empty() {
        m += " · chưa đủ chi phí";
    }
    m
}

/// specs/006 FR-606: one message for a DEX↔CEX pair: both sides, then the estimate (observe only).
pub fn format_dex_cex(c: &CexDeviation, e: &CexEstimate, taker_bps: u32) -> String {
    let (v, m) = (&c.dex, &c.market);
    let asset = &v.asset_label;
    let ex = m.exchange().name();
    let dex = format!(
        "{} (phí pool)\n  {} @ {} USD · TVL {} USD\n  pool {} · block {}\n",
        venue_label(v),
        v.pair,
        format_usd_adaptive(v.price_usd),
        format_usd_whole(v.tvl_usd),
        v.pool,
        v.block
    );
    let volume = m
        .ticker
        .volume_usd
        .times(one_usd(), false)
        .unwrap_or_default();
    let cex = format!(
        "{ex} · {} · bid {} / ask {} USD · KL 24h {} USD\n",
        m.pair(),
        format_usd_adaptive(m.bid_usd().unwrap_or_default()),
        format_usd_adaptive(m.ask_usd().unwrap_or_default()),
        format_usd_whole(volume)
    );
    let (cheap, dear) = if c.dex_cheap {
        (&dex, &cex)
    } else {
        (&cex, &dex)
    };
    let mut msg = format!(
        "📊 {asset} lệch {} · 🏦 DEX↔sàn\n🟢 Rẻ: {cheap}🔴 Đắt: {dear}\n",
        format_spread(Some(c.spread_bp100))
    );
    if let Some(why) = &e.blocked {
        return msg + &format!("🚫 {asset} · bỏ qua, không giao dịch: {why}");
    }
    let t = match &e.result {
        Ok(t) => t,
        Err(reason) => {
            return msg + &format!("⚠ {asset} · không ước tính được lợi nhuận: {reason}");
        }
    };
    let tried = format!(
        "đã thử {} – {} USD",
        group_thousands(&e.sizes.0.to_string()),
        group_thousands(&e.sizes.1.to_string())
    );
    let size = group_thousands(&t.size_usd.to_string());
    msg += &if t.net_usd > I256::ZERO {
        format!(
            "💰 {asset} · ước tính DEX↔sàn (chỉ quan sát): lãi nhất ở lệnh {size} USD ({tried})\n"
        )
    } else {
        format!(
            "📉 {asset} · ước tính DEX↔sàn (chỉ quan sát): không có lãi ({tried}); đỡ lỗ nhất: lệnh {size} USD\n"
        )
    };
    let dec = v.asset_token.decimals;
    let fee = format_spread(Some(U256::from(taker_bps) * U256::from(100u8)));
    let sym = &v.asset_token.symbol;
    let (q, qd) = (&v.quote_token.symbol, v.quote_token.decimals);
    if c.dex_cheap {
        let confirms = m
            .net
            .confirms
            .map_or(String::new(), |n| format!(" ({n} xác nhận)"));
        msg += &format!(
            "🟢 Mua {}: {} {q} → {} {sym}\n📥 Nạp lên {ex} trên {}{confirms}\n🔴 Bán trên {ex} {}: {} {sym} → {} USD (đã trừ phí taker {fee})\n",
            venue_label(v),
            amount(t.swap.amount_in, qd),
            amount(t.swap.amount_out, dec),
            v.chain_name,
            m.pair(),
            amount(t.units, dec),
            money(t.out_usd),
        );
    } else {
        let withdraw = match t.fee_units {
            Some(units) => format!(
                "phí rút {} {sym} (~{} USD)",
                amount(units, dec),
                money(amount_to_usd(units, dec, v.price_usd))
            ),
            None => "phí rút chưa rõ".into(),
        };
        msg += &format!(
            "🟢 Mua trên {ex} {}: {} USD → {} {sym} (đã trừ phí taker {fee})\n📤 Rút về {}: {withdraw}\n🔴 Bán {}: {} {sym} → {} {q}\n",
            m.pair(),
            group_thousands(&t.size_usd.to_string()),
            amount(t.units, dec),
            v.chain_name,
            venue_label(v),
            amount(t.swap.amount_in, dec),
            amount(t.swap.amount_out, qd),
        );
    }
    let what = if c.dex_cheap { "swap + nạp" } else { "swap" };
    msg += &format!(
        "⛽ Gas {what} trên {}: {}\n",
        v.chain_name,
        t.gas_usd.map_or("chưa tính được".into(), |g| format!(
            "{} USD",
            money(g)
        ))
    );
    for note in &t.notes {
        msg += &format!("⚠ Chưa tính: {note}\n");
    }
    msg += &net_line("", t.net_usd, t.in_usd);
    if !t.notes.is_empty() {
        msg += " · chưa đủ chi phí";
    }
    msg
}

/// specs/006 FR-604: the asset's price on each exchange (mid of bid/ask), or nothing.
pub fn cex_line(markets: &[Market]) -> Option<String> {
    let prices: Vec<String> = markets
        .iter()
        .filter_map(|m| {
            Some(format!(
                "{} {}",
                m.exchange().name(),
                format_usd_adaptive(m.mid_usd()?)
            ))
        })
        .collect();
    (!prices.is_empty()).then(|| format!("🏦 Giá sàn: {} USD", prices.join(" · ")))
}

/// Token base units → human amount (same style as prices).
pub(crate) fn amount(value: U256, decimals: u8) -> String {
    format_usd_adaptive(rescale(value, decimals, USD_DECIMALS))
}

/// USD ×10^18 → cents; a nonzero amount under a cent shows as `<0.01`.
pub(crate) fn money(usd: UsdPrice) -> String {
    if !usd.is_zero() && usd < U256::from(5u64) * U256::from(10u64).pow(U256::from(15u8)) {
        return "<0.01".into();
    }
    format_price(usd)
}

/// Signed bp100 → `+1.01%` / `−0.49%`.
fn signed_pct(bp100: I256) -> String {
    let sign = if bp100.is_negative() { "−" } else { "+" };
    format!("{sign}{}", format_spread(Some(bp100.unsigned_abs())))
}

pub(crate) fn duration(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} giây")
    } else {
        format!("~{} phút", (secs + 30) / 60)
    }
}

/// The one message of a pair worth acting on: the deviation, its CEX prices (specs/006), then its profit
/// estimate (or why it is skipped). Trade messages reply to it.
pub fn format_opportunity(d: &Deviation, e: &Estimate) -> String {
    let cex = cex_line(&e.cex).map_or(String::new(), |l| format!("{l}\n"));
    format!("{}{cex}\n{}", format_deviation(d), format_estimate(d, e))
}

/// End of a watch cycle, sent silently so the chat shows the job is alive without a profitable pair.
pub fn format_cycle_done(
    cycle: u64,
    chains_ok: usize,
    chains: usize,
    deviations: usize,
    dex_cex: Option<usize>,
    next: jiff::Timestamp,
) -> String {
    let cex = dex_cex.map_or(String::new(), |n| format!(" · {n} cặp DEX↔sàn"));
    format!(
        "🔍 Vòng quét #{cycle} xong · {chains_ok}/{chains} chain · {deviations} cặp lệch giá{cex} · vòng sau ~{} UTC",
        next.strftime("%H:%M")
    )
}

/// Start message: chains, venues, interval and every alert threshold (FR-307).
pub fn format_startup(config: &ScanConfig) -> String {
    let s = &config.settings;
    let every = if s.watch_interval_secs.is_multiple_of(60) {
        format!("{} phút", s.watch_interval_secs / 60)
    } else {
        format!("{} giây", s.watch_interval_secs)
    };
    format!(
        "🚀 dex-spread watch đã chạy: {} chain ({}), {} venue, mỗi {every}, báo khi lệch ≥ {} và TVL ≥ {} USD hai bên; bỏ qua lệch > {} (khả năng sai mapping).",
        config.chains.len(),
        config.chains.keys().cloned().collect::<Vec<_>>().join(", "),
        config.venues.len(),
        format_spread(Some(bps_to_bp100(s.min_spread_bps))),
        group_thousands(&s.min_tvl_usd.to_string()),
        format_spread(Some(bps_to_bp100(s.suspect_spread_bps))),
    )
}

/// Wait after a 429 that carries no `retry_after`.
const DEFAULT_RETRY_AFTER_SECS: u64 = 5;

pub struct Telegram {
    client: Client,
    /// `<base>/bot<token>` — contains the token, never print it.
    api: String,
    chat_id: String,
}

/// What the user did in the chat (specs/005 FR-508, FR-510).
#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    /// An inline button was pressed: its `callback_data`, and the id to acknowledge it with.
    Button { callback_id: String, data: String },
    /// A text message starting with `/`, e.g. `/pause` (bot-name suffix removed).
    Command(String),
}

/// Updates from the configured chat only; anything else is ignored. Returns the offset for the next
/// `getUpdates` (last `update_id` + 1, or `offset` when there was none).
pub fn parse_updates(body: &serde_json::Value, chat_id: &str, offset: i64) -> (i64, Vec<Update>) {
    // Numeric chat id; a `@channel` name never matches, so nothing from it is acted on.
    let want = chat_id.trim().parse::<i64>().ok();
    let mut next = offset;
    let mut out = Vec::new();
    for u in body["result"].as_array().into_iter().flatten() {
        if let Some(id) = u["update_id"].as_i64() {
            next = next.max(id + 1);
        }
        let from_chat =
            |chat: &serde_json::Value| chat["id"].as_i64().is_some_and(|id| Some(id) == want);
        if let Some(q) = u.get("callback_query") {
            if from_chat(&q["message"]["chat"])
                && let (Some(id), Some(data)) = (q["id"].as_str(), q["data"].as_str())
            {
                out.push(Update::Button {
                    callback_id: id.to_string(),
                    data: data.to_string(),
                });
            }
        } else if let Some(m) = u.get("message")
            && from_chat(&m["chat"])
            && let Some(text) = m["text"].as_str()
            && text.starts_with('/')
        {
            let command = text.split_whitespace().next().unwrap_or("");
            let command = command.split('@').next().unwrap_or("");
            out.push(Update::Command(command.to_string()));
        }
    }
    (next, out)
}

impl Telegram {
    pub fn new(client: Client, base_url: &str, token: &str, chat_id: &str) -> Self {
        Self {
            client,
            api: format!("{base_url}/bot{token}"),
            chat_id: chat_id.to_string(),
        }
    }

    /// Wait up to `timeout_secs` for updates after `offset` (long polling); returns the next offset and
    /// the updates from the configured chat.
    pub async fn updates(&self, offset: i64, timeout_secs: u64) -> Result<(i64, Vec<Update>)> {
        let body = self
            .call(
                "getUpdates",
                serde_json::json!({
                    "offset": offset,
                    "timeout": timeout_secs,
                    "allowed_updates": ["message", "callback_query"],
                }),
            )
            .await?;
        Ok(parse_updates(&body, &self.chat_id, offset))
    }

    /// Acknowledge a button press (stops the button's spinner in the app).
    pub async fn answer_button(&self, callback_id: &str) -> Result<()> {
        self.call(
            "answerCallbackQuery",
            serde_json::json!({ "callback_query_id": callback_id }),
        )
        .await
        .map(drop)
    }

    /// POST one Bot API method; errors carry Telegram's description, never the token.
    async fn call(&self, method: &str, body: serde_json::Value) -> Result<serde_json::Value> {
        let response = self
            .client
            .post(format!("{}/{method}", self.api))
            .header(CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| anyhow!("telegram: {}", e.without_url()))?;
        let status = response.status();
        let reply: serde_json::Value = response
            .text()
            .await
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        if !status.is_success() {
            bail!(
                "telegram: HTTP {status}: {}",
                reply["description"].as_str().unwrap_or("no description")
            );
        }
        Ok(reply)
    }

    /// Send `text`, optionally as a reply to `reply_to_message_id`; on HTTP 429 wait `retry_after`
    /// and try again, at most 3 attempts. Returns the sent message's id (so a later message can
    /// reply to it). `allow_sending_without_reply` sends it as a normal message instead of failing
    /// outright if the replied-to message is gone (deleted, or too old for Telegram to find).
    /// `buttons` (label, callback data) become one row of inline buttons.
    pub async fn send(
        &self,
        text: &str,
        reply_to_message_id: Option<i64>,
        buttons: &[(String, String)],
        silent: bool,
    ) -> Result<i64> {
        let mut json = serde_json::json!({
            "chat_id": self.chat_id,
            "text": text,
            "disable_web_page_preview": true,
        });
        if silent {
            json["disable_notification"] = true.into();
        }
        if let Some(id) = reply_to_message_id {
            json["reply_to_message_id"] = id.into();
            json["allow_sending_without_reply"] = true.into();
        }
        if !buttons.is_empty() {
            let row: Vec<_> = buttons
                .iter()
                .map(|(text, data)| serde_json::json!({ "text": text, "callback_data": data }))
                .collect();
            json["reply_markup"] = serde_json::json!({ "inline_keyboard": [row] });
        }
        let url = format!("{}/sendMessage", self.api);
        let body = json.to_string();
        for attempt in 1..=3 {
            // `without_url()`: reqwest errors otherwise include the URL, which holds the token.
            let response = self
                .client
                .post(&url)
                .header(CONTENT_TYPE, "application/json")
                .body(body.clone())
                .send()
                .await
                .map_err(|e| anyhow!("telegram: {}", e.without_url()))?;
            let status = response.status();
            let reply: serde_json::Value = response
                .text()
                .await
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or_default();
            if status.is_success() {
                return reply["result"]["message_id"]
                    .as_i64()
                    .ok_or_else(|| anyhow!("telegram: no message_id in response"));
            }
            if status == StatusCode::TOO_MANY_REQUESTS && attempt < 3 {
                let wait = reply["parameters"]["retry_after"]
                    .as_u64()
                    .unwrap_or(DEFAULT_RETRY_AFTER_SECS);
                tokio::time::sleep(Duration::from_secs(wait)).await;
                continue;
            }
            bail!(
                "telegram: HTTP {status}: {}",
                reply["description"].as_str().unwrap_or("no description")
            );
        }
        unreachable!("the last attempt returns")
    }
}

/// A queued message. Deviation messages carry their scan cycle; `None` (start, warnings) is never
/// dropped. `reply_key`/`reply_to_key` link a deviation's execution-cost follow-up back to its own
/// alert as a Telegram reply (see `reply_key`): `run_sender` remembers each sent message's id under
/// `reply_key`, and looks it up for a later message's `reply_to_key`.
pub struct Outgoing {
    pub cycle: Option<u64>,
    pub text: String,
    pub reply_key: Option<String>,
    pub reply_to_key: Option<String>,
    /// Inline buttons (label, callback data); empty for a plain message.
    pub buttons: Vec<(String, String)>,
    /// Delivered without a sound or vibration (the per-cycle "still running" line).
    pub silent: bool,
}

/// Send queued messages `gap` apart until the channel closes. A deviation message from a cycle older than
/// `current` is dropped, because the newer cycle resends every pair that still deviates. Dropped messages
/// are reported in one notice before the next message, so the backlog can never grow from cycle to cycle.
pub async fn run_sender(
    telegram: Telegram,
    mut rx: UnboundedReceiver<Outgoing>,
    current: Arc<AtomicU64>,
    gap: Duration,
) {
    let mut dropped = 0u64;
    // Growth is bounded by the number of distinct deviating pool pairs ever seen, not by time.
    let mut message_ids: HashMap<String, i64> = HashMap::new();
    while let Some(msg) = rx.recv().await {
        if msg
            .cycle
            .is_some_and(|c| c < current.load(Ordering::Relaxed))
        {
            dropped += 1;
            continue;
        }
        if dropped > 0 {
            let notice = format!(
                "⚠ dex-spread: bỏ qua {dropped} tin của vòng quét trước vì gửi không kịp (Telegram ~1 tin/giây). \
                 Vòng mới gửi lại các cặp còn lệch; tăng min_spread_bps hoặc min_tvl_usd để bớt tin."
            );
            send_logged(&telegram, &notice, None, &[], false, gap).await;
            dropped = 0;
        }
        let reply_to = msg
            .reply_to_key
            .as_deref()
            .and_then(|k| message_ids.get(k).copied());
        if let Some(id) = send_logged(
            &telegram,
            &msg.text,
            reply_to,
            &msg.buttons,
            msg.silent,
            gap,
        )
        .await
            && let Some(key) = msg.reply_key
        {
            message_ids.insert(key, id);
        }
    }
}

/// Telegram errors are logged, never fatal (FR-306); then wait `gap` (per-chat rate limit).
/// Returns the sent message's id, or `None` if the send failed.
async fn send_logged(
    telegram: &Telegram,
    text: &str,
    reply_to: Option<i64>,
    buttons: &[(String, String)],
    silent: bool,
    gap: Duration,
) -> Option<i64> {
    let sent = telegram.send(text, reply_to, buttons, silent).await;
    if let Err(e) = &sent {
        eprintln!("{e:#}");
    }
    tokio::time::sleep(gap).await;
    sent.ok()
}

#[cfg(test)]
mod tests {
    use alloy::primitives::{Address, U256};

    use super::*;
    use crate::fees::BridgeQuote;
    use crate::profit::{Trade, value_trade, with_bridge};
    use crate::scan::valuation::VenuePrice;
    use crate::scan::valuation::test_token;
    use crate::test_http::{client, mock};

    fn e(n: u8) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    /// One side of a deviation; pool address = `n`, block = `n` × 10.
    fn side(
        chain: &str,
        dex: &str,
        fee: u32,
        pair: &str,
        price_cents: u64,
        tvl: u64,
        n: u8,
    ) -> VenuePrice {
        VenuePrice {
            asset: 0,
            asset_label: "UNI".into(),
            venue: 0,
            chain_key: chain.to_lowercase(),
            chain_name: chain.into(),
            dex: dex.into(),
            fee,
            pair: pair.into(),
            pool: Address::with_last_byte(n),
            price_usd: U256::from(price_cents) * e(16),
            tvl_usd: U256::from(tvl) * e(18),
            block: u64::from(n) * 10,
            asset_token: crate::scan::valuation::test_token("X", 18),
            quote_token: crate::scan::valuation::test_token("USDC", 6),
            quote_usd: crate::price::one_usd(),
        }
    }

    fn deviation() -> Deviation {
        Deviation {
            low: side("Base", "Uniswap v3", 3000, "UNI/WETH", 594, 238_800, 1),
            high: side(
                "Ethereum",
                "PancakeSwap v3",
                2500,
                "UNI/USDC",
                612,
                612_000,
                2,
            ),
            kind: DeviationKind::CrossChain,
            spread_bp100: U256::from(30_303u64),
        }
    }

    #[test]
    fn message_has_asset_spread_and_both_sides() {
        let m = format_deviation(&deviation());
        let first = m.lines().next().unwrap();
        assert_eq!(first, "📊 UNI lệch 3.03% · 🔗 khác chain");
        for part in [
            "🟢 Rẻ: Base · Uniswap v3 · 0.3% (phí pool)",
            "UNI/WETH @ 5.94 USD · TVL 238,800 USD",
            &format!("pool {} · block 10", Address::with_last_byte(1)),
            "🔴 Đắt: Ethereum · PancakeSwap v3 · 0.25% (phí pool)",
            "UNI/USDC @ 6.12 USD · TVL 612,000 USD",
            &format!("pool {} · block 20", Address::with_last_byte(2)),
        ] {
            assert!(m.contains(part), "missing {part:?} in\n{m}");
        }
    }

    fn usd(whole: u64) -> U256 {
        U256::from(whole) * e(18)
    }

    /// UNI bought on Base with WETH (at 2,475 USD), sold on Ethereum for USDC.
    fn uni_deviation() -> Deviation {
        let mut d = deviation();
        for v in [&mut d.low, &mut d.high] {
            v.asset_token = test_token("UNI", 18);
        }
        d.low.quote_token = test_token("WETH", 18);
        d.low.quote_usd = usd(2_475);
        d.high.quote_token = test_token("USDC", 6);
        d
    }

    fn cents(c: u64) -> U256 {
        U256::from(c) * e(16)
    }

    fn swap(amount_in: U256, amount_out: U256) -> Swap {
        Swap {
            amount_in,
            amount_out,
            pool_gas: 0,
        }
    }

    fn estimate(t: Trade) -> Estimate {
        Estimate {
            sizes: (100, 100_000),
            result: Ok(t),
            blocked: None,
            cex: vec![],
            cex_route: None,
        }
    }

    /// 1 WETH → 412.5 UNI (fill 6.00), bridge to 412 UNI (+0.62 USD), → 2,509.08 USDC (fill 6.09);
    /// gas 0.03 + 3.40 → net 2,509.08 − 2,475 − 0.03 − 3.40 − 0.62 = 30.03.
    fn cross_chain_trade(d: &Deviation) -> Trade {
        let buy = swap(e(18), U256::from(4_125u64) * e(17));
        let pre = swap(U256::from(4_125u64) * e(17), U256::from(2_520_000_000u64));
        let t = value_trade(
            2_475,
            buy,
            pre,
            &d.low,
            &d.high,
            Some(cents(3)),
            Some(cents(340)),
        );
        let q = BridgeQuote {
            to_amount: U256::from(412u64) * e(18),
            extra_usd: cents(62),
            tool: "Across".into(),
            duration_secs: 62,
        };
        let sell = swap(q.to_amount, U256::from(2_509_080_000u64));
        with_bridge(t, q, sell, &d.high)
    }

    #[test]
    fn estimate_message_cross_chain() {
        let d = uni_deviation();
        let m = format_estimate(&d, &estimate(cross_chain_trade(&d)));
        assert_eq!(
            m,
            "💰 UNI · ước tính khi thực hiện: lãi nhất ở lệnh 2,475 USD (đã thử 100 – 100,000 USD)\n\
             🟢 Mua Base · Uniswap v3 · 0.3%: 1.00 WETH → 412.50 UNI · giá khớp 6.00 USD (+1.01% so với giá báo)\n\
             🌉 Cầu Across (~1 phút): 412.50 → 412.00 UNI · phí trả thêm 0.62 USD\n\
             🔴 Bán Ethereum · PancakeSwap v3 · 0.25%: 412.00 UNI → 2,509.08 USDC · giá khớp 6.09 USD (−0.49% so với giá báo)\n\
             ⛽ Gas: Base 0.03 USD · Ethereum 3.40 USD\n\
             ✅ Lãi ròng: +30.03 USD (+1.21% vốn)"
        );
    }

    #[test]
    fn estimate_message_same_chain_loss_with_missing_gas() {
        let mut d = uni_deviation();
        d.kind = DeviationKind::SameChain;
        d.high.chain_name = "Base".into();
        d.low.quote_token = test_token("USDC", 6);
        d.low.quote_usd = usd(1);
        // 100 USDC → 16 UNI (fill 6.25, +5.22 %), 16 UNI → 97.92 USDC (fill 6.12, +0.00 %).
        let buy = swap(U256::from(100_000_000u64), U256::from(16u8) * e(18));
        let sell = swap(U256::from(16u8) * e(18), U256::from(97_920_000u64));
        let mut t = value_trade(100, buy, sell, &d.low, &d.high, None, None);
        t.notes = vec!["gas Base: chưa có giá WETH".into()];
        let m = format_estimate(&d, &estimate(t));
        assert_eq!(
            m,
            "📉 UNI · ước tính khi thực hiện: không có lãi ở cỡ lệnh nào (đã thử 100 – 100,000 USD); đỡ lỗ nhất: lệnh 100 USD\n\
             🟢 Mua Base · Uniswap v3 · 0.3%: 100.00 USDC → 16.00 UNI · giá khớp 6.25 USD (+5.22% so với giá báo)\n\
             🔴 Bán Base · PancakeSwap v3 · 0.25%: 16.00 UNI → 97.92 USDC · giá khớp 6.12 USD (+0.00% so với giá báo)\n\
             ⛽ Gas 2 swap trên Base: chưa tính được\n\
             ⚠ Chưa tính: gas Base: chưa có giá WETH\n\
             📉 Lỗ ròng: −2.08 USD (−2.08% vốn) · chưa đủ chi phí"
        );
    }

    #[test]
    fn estimate_message_names_missing_bridge_and_errors() {
        let d = uni_deviation();
        let mut t = cross_chain_trade(&d);
        t.bridge = Bridge::Failed("li.quest: HTTP 404: No route".into());
        let m = format_estimate(&d, &estimate(t.clone()));
        assert!(
            m.contains("\n🌉 Cầu: chưa có báo giá (li.quest: HTTP 404: No route); kết quả dưới đây chưa trừ phí cầu\n"),
            "{m}"
        );
        assert!(m.ends_with(" · chưa đủ chi phí"), "{m}");
        t.bridge = Bridge::NotAsked;
        let m = format_estimate(&d, &estimate(t));
        assert!(
            m.contains("\n🌉 Cầu: không hỏi giá vì lệnh đã lỗ trước phí cầu\n"),
            "{m}"
        );
        let err = Estimate {
            sizes: (100, 100_000),
            result: Err("Uniswap v3 trên Base chưa có quoter trong config".into()),
            blocked: None,
            cex: vec![],
            cex_route: None,
        };
        assert_eq!(
            format_estimate(&d, &err),
            "⚠ UNI · không ước tính được lợi nhuận: Uniswap v3 trên Base chưa có quoter trong config"
        );
        let mut blocked = estimate(cross_chain_trade(&d));
        blocked.blocked = Some("UNI trên Base: token bị hụt 10.00% khi chuyển ra từ pool".into());
        assert_eq!(
            format_estimate(&d, &blocked),
            "🚫 UNI · bỏ qua, không giao dịch: UNI trên Base: token bị hụt 10.00% khi chuyển ra từ pool"
        );
    }

    #[test]
    fn money_shows_cents_and_flags_dust() {
        assert_eq!(money(cents(340)), "3.40");
        assert_eq!(money(U256::from(1u8)), "<0.01");
        assert_eq!(money(U256::ZERO), "0.00");
        assert_eq!(duration(45), "45 giây");
        assert_eq!(duration(62), "~1 phút");
        assert_eq!(duration(600), "~10 phút");
    }

    #[tokio::test]
    async fn sends_json_to_bot_endpoint() {
        let (base, server) = mock(vec![(200, r#"{"ok":true,"result":{"message_id":1}}"#)]).await;
        let id = Telegram::new(client(), &base, "123:SECRET", "42")
            .send("hello", None, &[], false)
            .await
            .unwrap();
        assert_eq!(id, 1);
        let req = &server.await.unwrap()[0];
        assert!(req.starts_with("POST /bot123:SECRET/sendMessage "), "{req}");
        let body: serde_json::Value =
            serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["chat_id"], "42");
        assert_eq!(body["text"], "hello");
        assert!(body.get("reply_to_message_id").is_none());
        assert!(body.get("disable_notification").is_none());
    }

    #[tokio::test]
    async fn silent_message_asks_telegram_not_to_notify() {
        let (base, server) = mock(vec![(200, r#"{"ok":true,"result":{"message_id":3}}"#)]).await;
        Telegram::new(client(), &base, "t", "1")
            .send("x", None, &[], true)
            .await
            .unwrap();
        let req = &server.await.unwrap()[0];
        let body: serde_json::Value =
            serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["disable_notification"], true);
    }

    #[test]
    fn opportunity_is_the_deviation_then_its_estimate() {
        let d = uni_deviation();
        let e = estimate(cross_chain_trade(&d));
        assert_eq!(
            format_opportunity(&d, &e),
            format!("{}\n{}", format_deviation(&d), format_estimate(&d, &e))
        );
    }

    fn market(ex: crate::cex::Exchange, bid: &str, ask: &str) -> Market {
        use crate::cex::book::Dec;
        Market {
            ticker: crate::cex::Ticker {
                coin: "UNI".into(),
                quote: "USDT".into(),
                bid: Dec::parse(bid).unwrap(),
                ask: Dec::parse(ask).unwrap(),
                volume_usd: Dec::parse("1000000").unwrap(),
            },
            net: crate::cex::Network {
                exchange: ex,
                coin: "UNI".into(),
                chain_key: "base".into(),
                address: Address::ZERO,
                deposit: true,
                withdraw: true,
                fee: None,
                confirms: Some(12),
                multiplier: U256::from(1u8),
            },
        }
    }

    #[test]
    fn cex_price_line_in_the_opportunity() {
        use crate::cex::Exchange;
        assert_eq!(cex_line(&[]), None);
        let markets = vec![
            market(Exchange::Kucoin, "6.00", "6.02"),
            market(Exchange::Gate, "6.1", "6.1"),
        ];
        assert_eq!(
            cex_line(&markets).unwrap(),
            "🏦 Giá sàn: KuCoin 6.01 · Gate 6.10 USD"
        );
        let d = uni_deviation();
        let mut e = estimate(cross_chain_trade(&d));
        e.cex = markets;
        assert_eq!(
            format_opportunity(&d, &e),
            format!(
                "{}🏦 Giá sàn: KuCoin 6.01 · Gate 6.10 USD\n\n{}",
                format_deviation(&d),
                format_estimate(&d, &e)
            )
        );
    }

    #[test]
    fn cex_route_follows_the_lifi_result() {
        use crate::cex::Exchange;
        let d = uni_deviation();
        let mut t = cross_chain_trade(&d);
        t.bridge = Bridge::Failed("li.quest: HTTP 400: Token … is invalid or in deny list.".into());
        let mut est = estimate(t.clone());
        // 412.5 UNI bought; 0.5 UNI fee; 412 UNI sold for 2,509.08 USDC.
        let route = CexRoute {
            exchange: Exchange::Kucoin,
            coin: "UNI".into(),
            confirms: Some(12),
            fee_units: Some(U256::from(5u8) * e(17)),
            deposit_gas_usd: Some(cents(1)),
            sell: swap(U256::from(412u64) * e(18), U256::from(2_509_080_000u64)),
            out_usd: cents(250_908),
            net_usd: I256::try_from(cents(3_064)).unwrap(),
        };
        est.cex_route = Some(Ok(route.clone()));
        let m = format_estimate(&d, &est);
        assert!(
            m.ends_with(&format!(
                " · chưa đủ chi phí\n🏦 Qua sàn KuCoin thay cho cầu (chỉ quan sát): nạp trên Base (12 xác nhận) → rút trên Ethereum, phí rút 0.5000 UNI (~{} USD)\n🔴 Bán Ethereum · PancakeSwap v3 · 0.25%: 412.00 UNI → 2,509.08 USDC · ⛽ nạp 0.01 USD\n✅ Lãi ròng qua sàn: +30.64 USD (+{} vốn)",
                money(amount_to_usd(U256::from(5u8) * e(17), 18, d.high.price_usd)),
                format_spread(Some(U256::from(3_064u64) * U256::from(1_000_000u64) / U256::from(247_500u64)))
            )),
            "{m}"
        );
        est.cex_route = Some(Ok(CexRoute {
            fee_units: None,
            ..route
        }));
        assert!(format_estimate(&d, &est).contains("phí rút chưa rõ"));
        assert!(format_estimate(&d, &est).ends_with(" · chưa đủ chi phí"));
        est.cex_route = Some(Err(
            "không sàn nào đang mở nạp trên Base và rút trên Ethereum".into(),
        ));
        assert!(
            format_estimate(&d, &est).ends_with(
                "\n🏦 Qua sàn: không sàn nào đang mở nạp trên Base và rút trên Ethereum"
            )
        );
    }

    #[test]
    fn dex_cex_message_both_directions() {
        use crate::cex::Exchange;
        use crate::profit::CexTrade;
        let d = uni_deviation();
        let mut m = market(Exchange::Kucoin, "6.10", "6.12");
        m.net.chain_key = "base".into();
        let c = CexDeviation {
            dex: d.low.clone(),
            market: m,
            dex_cheap: true,
            spread_bp100: U256::from(26_936u64),
        };
        let t = CexTrade {
            size_usd: 2_475,
            swap: swap(e(18), U256::from(4_125u64) * e(17)),
            units: U256::from(4_125u64) * e(17),
            fee_units: None,
            in_usd: cents(247_500),
            out_usd: cents(251_371),
            gas_usd: Some(cents(4)),
            net_usd: I256::try_from(cents(3_867)).unwrap(),
            notes: vec![],
        };
        let est = CexEstimate {
            sizes: (100, 100_000),
            result: Ok(t.clone()),
            blocked: None,
        };
        let msg = format_dex_cex(&c, &est, 10);
        assert_eq!(
            msg,
            format!(
                "📊 UNI lệch 2.69% · 🏦 DEX↔sàn\n🟢 Rẻ: Base · Uniswap v3 · 0.3% (phí pool)\n  UNI/WETH @ 5.94 USD · TVL 238,800 USD\n  pool {} · block 10\n🔴 Đắt: KuCoin · UNI-USDT · bid 6.10 / ask 6.12 USD · KL 24h 1,000,000 USD\n\n💰 UNI · ước tính DEX↔sàn (chỉ quan sát): lãi nhất ở lệnh 2,475 USD (đã thử 100 – 100,000 USD)\n🟢 Mua Base · Uniswap v3 · 0.3%: 1.00 WETH → 412.50 UNI\n📥 Nạp lên KuCoin trên Base (12 xác nhận)\n🔴 Bán trên KuCoin UNI-USDT: 412.50 UNI → 2,513.71 USD (đã trừ phí taker 0.10%)\n⛽ Gas swap + nạp trên Base: 0.04 USD\n✅ Lãi ròng: +38.67 USD (+1.56% vốn)",
                d.low.pool
            )
        );
        let c = CexDeviation {
            dex_cheap: false,
            dex: d.high.clone(),
            ..c
        };
        let est = CexEstimate {
            result: Ok(CexTrade {
                notes: vec!["phí rút KuCoin chưa rõ".into()],
                ..t
            }),
            ..est
        };
        let msg = format_dex_cex(&c, &est, 10);
        assert!(msg.contains("🟢 Rẻ: KuCoin · UNI-USDT"), "{msg}");
        assert!(msg.contains("\n🔴 Đắt: Ethereum · PancakeSwap v3"), "{msg}");
        assert!(msg.contains("🟢 Mua trên KuCoin UNI-USDT: 2,475 USD → 412.50 UNI (đã trừ phí taker 0.10%)\n📤 Rút về Ethereum: phí rút chưa rõ\n"), "{msg}");
        assert!(msg.ends_with(" · chưa đủ chi phí"), "{msg}");
        let blocked = CexEstimate {
            blocked: Some("UNI trên Ethereum: token bị hụt 5.00% khi chuyển ra từ pool".into()),
            ..est
        };
        assert!(format_dex_cex(&c, &blocked, 10).ends_with("\n\n🚫 UNI · bỏ qua, không giao dịch: UNI trên Ethereum: token bị hụt 5.00% khi chuyển ra từ pool"));
    }

    #[test]
    fn cycle_line_says_the_job_is_alive() {
        let next: jiff::Timestamp = "2026-12-25T10:30:41Z".parse().unwrap();
        assert_eq!(
            format_cycle_done(12, 7, 7, 85, None, next),
            "🔍 Vòng quét #12 xong · 7/7 chain · 85 cặp lệch giá · vòng sau ~10:30 UTC"
        );
        assert_eq!(
            format_cycle_done(12, 7, 7, 85, Some(3), next),
            "🔍 Vòng quét #12 xong · 7/7 chain · 85 cặp lệch giá · 3 cặp DEX↔sàn · vòng sau ~10:30 UTC"
        );
    }

    #[tokio::test]
    async fn send_includes_reply_to_message_id_when_set() {
        let (base, server) = mock(vec![(200, r#"{"ok":true,"result":{"message_id":2}}"#)]).await;
        let id = Telegram::new(client(), &base, "t", "1")
            .send("x", Some(7), &[], false)
            .await
            .unwrap();
        assert_eq!(id, 2);
        let req = &server.await.unwrap()[0];
        let body: serde_json::Value =
            serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["reply_to_message_id"], 7);
        assert_eq!(body["allow_sending_without_reply"], true);
    }

    #[tokio::test]
    async fn retries_after_429() {
        let (base, server) = mock(vec![
            (429, r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 1","parameters":{"retry_after":1}}"#),
            (200, r#"{"ok":true,"result":{"message_id":1}}"#),
        ])
        .await;
        let started = std::time::Instant::now();
        Telegram::new(client(), &base, "t", "1")
            .send("x", None, &[], false)
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(server.await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn errors_never_contain_the_token() {
        let (base, _server) = mock(vec![(
            400,
            r#"{"ok":false,"error_code":400,"description":"Bad Request: chat not found"}"#,
        )])
        .await;
        let err = Telegram::new(client(), &base, "123:SECRET", "1")
            .send("x", None, &[], false)
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("chat not found"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
        // Connection failure: reqwest errors carry the URL unless stripped.
        let err = Telegram::new(client(), "http://127.0.0.1:9", "123:SECRET", "1")
            .send("x", None, &[], false)
            .await
            .unwrap_err();
        assert!(!format!("{err:#}").contains("SECRET"), "{err:#}");
    }

    #[tokio::test]
    async fn sender_drops_stale_cycles_and_reports_it() {
        let ok = r#"{"ok":true,"result":{"message_id":1}}"#;
        let (base, server) = mock(vec![(200, ok), (200, ok), (200, ok)]).await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let msg = |cycle, text: &str| Outgoing {
            cycle,
            text: text.into(),
            reply_key: None,
            reply_to_key: None,
            buttons: vec![],
            silent: false,
        };
        tx.send(msg(Some(0), "old 1")).unwrap();
        tx.send(msg(Some(0), "old 2")).unwrap();
        tx.send(msg(None, "start")).unwrap();
        tx.send(msg(Some(1), "new")).unwrap();
        drop(tx);
        // Cycle 1 has already started when the sender gets to the queue.
        let current = Arc::new(AtomicU64::new(1));
        run_sender(
            Telegram::new(client(), &base, "t", "1"),
            rx,
            current,
            Duration::ZERO,
        )
        .await;
        let texts: Vec<String> = server
            .await
            .unwrap()
            .iter()
            .map(|req| {
                let body: serde_json::Value =
                    serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
                body["text"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert!(texts[0].contains("bỏ qua 2 tin"), "{texts:?}");
        assert_eq!(texts[1..], ["start", "new"]);
    }

    #[tokio::test]
    async fn sender_replies_a_follow_up_to_its_alerts_message_id() {
        let (base, server) = mock(vec![
            (200, r#"{"ok":true,"result":{"message_id":55}}"#),
            (200, r#"{"ok":true,"result":{"message_id":56}}"#),
        ])
        .await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(Outgoing {
            cycle: Some(1),
            text: "alert".into(),
            reply_key: Some("UNI".into()),
            reply_to_key: None,
            buttons: vec![],
            silent: false,
        })
        .unwrap();
        tx.send(Outgoing {
            cycle: Some(1),
            text: "follow-up".into(),
            reply_key: None,
            reply_to_key: Some("UNI".into()),
            buttons: vec![("Bán ngay".into(), "sell:1".into())],
            silent: false,
        })
        .unwrap();
        drop(tx);
        run_sender(
            Telegram::new(client(), &base, "t", "1"),
            rx,
            Arc::new(AtomicU64::new(1)),
            Duration::ZERO,
        )
        .await;
        let reqs = server.await.unwrap();
        let body = |i: usize| -> serde_json::Value {
            serde_json::from_str(reqs[i].split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        assert!(body(0).get("reply_to_message_id").is_none());
        assert!(body(0).get("reply_markup").is_none());
        assert_eq!(body(1)["reply_to_message_id"], 55);
        assert_eq!(
            body(1)["reply_markup"],
            serde_json::json!({ "inline_keyboard": [[{ "text": "Bán ngay", "callback_data": "sell:1" }]] })
        );
    }

    #[test]
    fn updates_only_from_the_configured_chat() {
        let body = serde_json::json!({ "ok": true, "result": [
            { "update_id": 10, "message": { "chat": { "id": 42 }, "text": "/pause" } },
            { "update_id": 11, "message": { "chat": { "id": 7 }, "text": "/resume" } },
            { "update_id": 12, "message": { "chat": { "id": 42 }, "text": "hello" } },
            { "update_id": 13, "message": { "chat": { "id": 42 }, "text": "/status@dex_bot now" } },
            { "update_id": 14, "callback_query": { "id": "cb1", "data": "sell:3",
                "message": { "chat": { "id": 42 } } } },
            { "update_id": 15, "callback_query": { "id": "cb2", "data": "hold:3",
                "message": { "chat": { "id": 7 } } } }
        ]});
        let (next, ups) = parse_updates(&body, "42", 5);
        assert_eq!(next, 16);
        assert_eq!(
            ups,
            [
                Update::Command("/pause".into()),
                Update::Command("/status".into()),
                Update::Button {
                    callback_id: "cb1".into(),
                    data: "sell:3".into()
                },
            ]
        );
        let (next, ups) = parse_updates(&serde_json::json!({ "ok": true, "result": [] }), "42", 5);
        assert_eq!((next, ups.len()), (5, 0));
    }

    #[tokio::test]
    async fn get_updates_long_polls_the_bot_endpoint() {
        let (base, server) = mock(vec![(
            200,
            r#"{"ok":true,"result":[{"update_id":3,"message":{"chat":{"id":-100},"text":"/resume"}}]}"#,
        )])
        .await;
        let (next, ups) = Telegram::new(client(), &base, "123:SECRET", "-100")
            .updates(0, 20)
            .await
            .unwrap();
        assert_eq!((next, ups), (4, vec![Update::Command("/resume".into())]));
        let req = &server.await.unwrap()[0];
        assert!(req.starts_with("POST /bot123:SECRET/getUpdates "), "{req}");
        let body: serde_json::Value =
            serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(
            (body["offset"].clone(), body["timeout"].clone()),
            (0.into(), 20.into())
        );
    }

    #[test]
    fn startup_message_lists_interval_and_thresholds() {
        let mut c = ScanConfig::default_config();
        let m = format_startup(&c);
        for part in [
            "7 chain (arbitrum, avalanche, base, bnb, ethereum, optimism, polygon)",
            "11 venue",
            "mỗi 10 phút",
            "lệch ≥ 3.00%",
            "TVL ≥ 50,000 USD hai bên",
            "bỏ qua lệch > 50.00%",
        ] {
            assert!(m.contains(part), "missing {part:?} in {m}");
        }
        c.settings.watch_interval_secs = 90;
        assert!(format_startup(&c).contains("mỗi 90 giây"));
        c.settings.watch_interval_secs = 3_600;
        assert!(format_startup(&c).contains("mỗi 60 phút"));
    }
}
