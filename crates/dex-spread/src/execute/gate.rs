//! Whether a new trade may start (specs/005 D8–D11, FR-510): pause switch, per-asset cooldown after a
//! failed or abandoned trade, and the realized loss of the last 24 h, rebuilt from `trades.jsonl` on start.

use std::collections::HashMap;

use alloy::primitives::{I256, U256};
use jiff::{SignedDuration, Timestamp};

use crate::price::UsdPrice;
use crate::scan::config::ExecutionSettings;

const DAY: SignedDuration = SignedDuration::from_hours(24);

/// Why no trade starts now.
#[derive(Debug, Clone, PartialEq)]
pub enum Closed {
    /// `/pause`, or the daily-loss limit was hit earlier.
    Paused,
    /// The daily-loss limit is hit now: pause and say so once.
    DailyLoss(UsdPrice),
    /// The asset failed recently; seconds left.
    Cooling(i64),
}

#[derive(Debug, Default)]
pub struct Gate {
    paused: bool,
    /// Asset → when its last failed or abandoned trade ended.
    failed_at: HashMap<String, Timestamp>,
    /// End time and realized net of every finished trade.
    results: Vec<(Timestamp, I256)>,
    /// Losses before this (the last `/resume`) no longer count.
    counted_from: Option<Timestamp>,
}

impl Gate {
    /// Rebuild from `trades.jsonl` (FR-510): trades and `/resume` lines; unreadable lines are skipped.
    /// Starts unpaused.
    pub fn from_journal(text: &str) -> Self {
        let mut gate = Self::default();
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if let Some(at) = v["resumed_at"]
                .as_str()
                .and_then(|t| t.parse::<Timestamp>().ok())
            {
                gate.counted_from = Some(at);
                continue;
            }
            let at = v["finished_at"]
                .as_str()
                .and_then(|t| t.parse::<Timestamp>().ok());
            let net = v["realized_net_e18"]
                .as_str()
                .and_then(|n| n.parse::<I256>().ok());
            let (Some(at), Some(net)) = (at, net) else {
                continue;
            };
            let asset = v["asset"].as_str().unwrap_or_default();
            gate.record(asset, at, net, v["outcome"].as_str() != Some("done"));
        }
        gate
    }

    pub fn check(
        &mut self,
        asset: &str,
        now: Timestamp,
        s: &ExecutionSettings,
    ) -> Result<(), Closed> {
        if self.paused {
            return Err(Closed::Paused);
        }
        let loss = self.loss_24h(now);
        if loss >= U256::from(s.max_daily_loss_usd) * crate::price::one_usd() {
            self.paused = true;
            return Err(Closed::DailyLoss(loss));
        }
        if let Some(&at) = self.failed_at.get(asset) {
            let left = s.cooldown_secs as i64 - now.duration_since(at).as_secs();
            if left > 0 {
                return Err(Closed::Cooling(left));
            }
        }
        Ok(())
    }

    /// A finished trade; `failed` (failed, held or sold back) starts the asset's cooldown.
    pub fn record(&mut self, asset: &str, at: Timestamp, net: I256, failed: bool) {
        self.results.push((at, net));
        if failed {
            self.failed_at.insert(asset.to_string(), at);
        }
    }

    /// Sum of losses (negative realized nets, gains not netted) in the 24 h before `now`.
    pub fn loss_24h(&self, now: Timestamp) -> UsdPrice {
        self.results
            .iter()
            .filter(|(at, net)| {
                now.duration_since(*at) < DAY
                    && self.counted_from.is_none_or(|from| *at >= from)
                    && net.is_negative()
            })
            .fold(U256::ZERO, |sum, (_, net)| sum + net.unsigned_abs())
    }

    /// After a trade: if the 24 h loss has now reached the limit, pause and return it (said once).
    pub fn daily_loss_hit(&mut self, now: Timestamp, s: &ExecutionSettings) -> Option<UsdPrice> {
        let loss = self.loss_24h(now);
        if self.paused || loss < U256::from(s.max_daily_loss_usd) * crate::price::one_usd() {
            return None;
        }
        self.paused = true;
        Some(loss)
    }

    pub fn pause(&mut self) {
        self.paused = true;
    }

    /// Unpause; losses so far stop counting toward the daily limit.
    pub fn resume(&mut self, now: Timestamp) {
        self.paused = false;
        self.counted_from = Some(now);
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }
}

/// The `trades.jsonl` line of a `/resume`, so a restart keeps not counting the earlier losses.
pub fn resume_line(now: Timestamp) -> String {
    serde_json::json!({ "resumed_at": now.to_string() }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::one_usd;

    fn usd(n: i64) -> I256 {
        I256::try_from(one_usd()).unwrap() * I256::try_from(n).unwrap()
    }

    fn t(secs: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + secs).unwrap()
    }

    fn settings() -> ExecutionSettings {
        ExecutionSettings {
            max_daily_loss_usd: 50,
            cooldown_secs: 3_600,
            ..Default::default()
        }
    }

    #[test]
    fn failed_asset_cools_down_others_do_not() {
        let mut g = Gate::default();
        g.record("UNI", t(0), usd(-1), true);
        g.record("ARB", t(0), usd(5), false);
        assert_eq!(
            g.check("UNI", t(600), &settings()),
            Err(Closed::Cooling(3_000))
        );
        assert_eq!(g.check("ARB", t(600), &settings()), Ok(()));
        assert_eq!(g.check("UNI", t(3_600), &settings()), Ok(()));
    }

    #[test]
    fn daily_loss_pauses_until_resume_and_old_losses_expire() {
        let mut g = Gate::default();
        g.record("A", t(0), usd(-30), false);
        g.record("B", t(100), usd(40), false);
        g.record("C", t(200), usd(-20), false);
        // Gains do not offset losses: 30 + 20 = 50 ≥ 50.
        assert_eq!(g.loss_24h(t(300)), usd(50).unsigned_abs());
        assert_eq!(
            g.check("X", t(300), &settings()),
            Err(Closed::DailyLoss(usd(50).unsigned_abs()))
        );
        assert_eq!(g.check("X", t(301), &settings()), Err(Closed::Paused));
        g.resume(t(400));
        assert_eq!(g.check("X", t(401), &settings()), Ok(()));
        // Without the resume, the 24 h window alone frees it.
        let mut g = Gate::default();
        g.record("A", t(0), usd(-60), false);
        assert_eq!(g.loss_24h(t(86_400)), U256::ZERO);
        assert_eq!(g.check("X", t(86_400), &settings()), Ok(()));
    }

    #[test]
    fn pause_and_resume() {
        let mut g = Gate::default();
        g.pause();
        assert!(g.is_paused());
        assert_eq!(g.check("X", t(0), &settings()), Err(Closed::Paused));
        g.resume(t(1));
        assert_eq!(g.check("X", t(2), &settings()), Ok(()));
    }

    #[test]
    fn journal_rebuilds_losses_and_cooldowns() {
        let text = format!(
            "{}\nnot json\n{}\n{}\n",
            serde_json::json!({ "finished_at": t(0).to_string(), "asset": "UNI",
                "outcome": "sold_back", "realized_net_e18": usd(-45).to_string() }),
            serde_json::json!({ "finished_at": t(10).to_string(), "asset": "ARB",
                "outcome": "done", "realized_net_e18": usd(3).to_string() }),
            serde_json::json!({ "finished_at": t(20).to_string(), "asset": "OP",
                "outcome": "done", "realized_net_e18": usd(-6).to_string() }),
        );
        let mut g = Gate::from_journal(&text);
        assert!(!g.is_paused());
        assert_eq!(g.loss_24h(t(30)), usd(51).unsigned_abs());
        assert_eq!(
            g.check("UNI", t(30), &settings()),
            Err(Closed::DailyLoss(usd(51).unsigned_abs()))
        );
        let mut g = Gate::from_journal(&text);
        g.resume(t(25));
        assert_eq!(
            g.check("UNI", t(30), &settings()),
            Err(Closed::Cooling(3_570))
        );
        assert_eq!(g.check("ARB", t(30), &settings()), Ok(()));
    }

    #[test]
    fn reaching_the_daily_loss_pauses_and_says_so_once() {
        let mut g = Gate::default();
        let s = settings();
        g.record("A", t(0), -usd(30), true);
        assert_eq!(g.daily_loss_hit(t(1), &s), None);
        g.record("B", t(2), -usd(25), true);
        assert_eq!(g.daily_loss_hit(t(3), &s), Some(usd(55).unsigned_abs()));
        assert!(g.is_paused());
        assert_eq!(g.daily_loss_hit(t(4), &s), None);
    }

    #[test]
    fn resume_survives_a_restart() {
        let trade = serde_json::json!({ "finished_at": t(0).to_string(), "asset": "UNI",
            "realized_net_e18": (-usd(60)).to_string(), "outcome": "sold_back" });
        let text = format!("{trade}\n{}\n", resume_line(t(10)));
        let g = Gate::from_journal(&text);
        assert_eq!(g.loss_24h(t(20)), U256::ZERO);
        assert!(!g.is_paused());
        // Without the resume line the loss still counts.
        assert_eq!(
            Gate::from_journal(&trade.to_string()).loss_24h(t(20)),
            usd(60).unsigned_abs()
        );
    }
}
