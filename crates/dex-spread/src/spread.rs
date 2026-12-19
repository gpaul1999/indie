//! Price observations and per-asset spread summary (data-model.md "Runtime entities").

use std::time::Instant;

use alloy::primitives::U256;

use crate::price::UsdPrice;

#[derive(Debug, Clone, PartialEq)]
pub enum Observation {
    Pending,
    Fresh { price: UsdPrice, at: Instant },
    Unavailable { reason: String },
    NoPool,
}

#[derive(Debug, PartialEq)]
pub struct SpreadSummary {
    /// (index into the input slice, price) of the cheapest fresh observation.
    pub min: Option<(usize, UsdPrice)>,
    /// (index into the input slice, price) of the most expensive fresh observation.
    pub max: Option<(usize, UsdPrice)>,
    /// `(max − min) · 10^6 / min` = percent × 10^4; `None` with fewer than 2 fresh prices.
    pub spread_bp100: Option<U256>,
}

/// `(hi − lo) · 10^6 / lo` = percent × 10^4 (bp100); `None` when `lo` is zero.
pub fn spread_bp100(lo: UsdPrice, hi: UsdPrice) -> Option<U256> {
    (!lo.is_zero()).then(|| (hi - lo) * U256::from(1_000_000u64) / lo)
}

/// Basis points (config unit, 1 bps = 0.01 %) → bp100 (result unit, percent × 10^4).
pub fn bps_to_bp100(bps: u32) -> U256 {
    U256::from(bps) * U256::from(100u8)
}

/// Summarize one asset's observations, given in config (venue) order. Only `Fresh` counts.
pub fn summarize(observations: &[&Observation]) -> SpreadSummary {
    let mut min: Option<(usize, UsdPrice)> = None;
    let mut max: Option<(usize, UsdPrice)> = None;
    let mut fresh = 0;
    for (i, obs) in observations.iter().enumerate() {
        let Observation::Fresh { price, .. } = obs else {
            continue;
        };
        fresh += 1;
        // Strict comparisons keep the first venue on ties.
        if min.is_none_or(|(_, m)| *price < m) {
            min = Some((i, *price));
        }
        if max.is_none_or(|(_, m)| *price > m) {
            max = Some((i, *price));
        }
    }
    let spread_bp100 = match (min, max) {
        (Some((_, lo)), Some((_, hi))) if fresh >= 2 => spread_bp100(lo, hi),
        _ => None,
    };
    SpreadSummary {
        min,
        max,
        spread_bp100,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(dollars: u64, cents: u64) -> UsdPrice {
        U256::from(dollars * 100 + cents) * U256::from(10u64).pow(U256::from(16u8))
    }

    fn fresh(p: UsdPrice) -> Observation {
        Observation::Fresh {
            price: p,
            at: Instant::now(),
        }
    }

    #[test]
    fn spread_of_3000_and_3015_is_half_percent() {
        let a = fresh(usd(3000, 0));
        let b = fresh(usd(3015, 0));
        let s = summarize(&[&a, &b]);
        assert_eq!(s.min, Some((0, usd(3000, 0))));
        assert_eq!(s.max, Some((1, usd(3015, 0))));
        assert_eq!(s.spread_bp100, Some(U256::from(5000u64)));
    }

    #[test]
    fn ties_resolve_to_first_in_config_order() {
        let a = fresh(usd(3000, 0));
        let b = fresh(usd(3000, 0));
        let s = summarize(&[&a, &b]);
        assert_eq!(s.min.unwrap().0, 0);
        assert_eq!(s.max.unwrap().0, 0);
        assert_eq!(s.spread_bp100, Some(U256::ZERO));
    }

    #[test]
    fn only_fresh_observations_count() {
        let a = Observation::Unavailable {
            reason: "timeout".into(),
        };
        let b = fresh(usd(3010, 0));
        let c = Observation::NoPool;
        let d = fresh(usd(2990, 0));
        let e = Observation::Pending;
        let s = summarize(&[&a, &b, &c, &d, &e]);
        assert_eq!(s.min, Some((3, usd(2990, 0))));
        assert_eq!(s.max, Some((1, usd(3010, 0))));
    }

    #[test]
    fn fewer_than_two_fresh_means_no_spread() {
        let a = fresh(usd(3000, 0));
        let b = Observation::NoPool;
        let s = summarize(&[&a, &b]);
        assert_eq!(s.min, Some((0, usd(3000, 0))));
        assert_eq!(s.spread_bp100, None);
        let none = summarize(&[&b]);
        assert_eq!(
            none,
            SpreadSummary {
                min: None,
                max: None,
                spread_bp100: None
            }
        );
    }

    #[test]
    fn spread_and_bps_units() {
        assert_eq!(
            spread_bp100(usd(1, 0), usd(1, 1)),
            Some(U256::from(10_000u64))
        );
        assert_eq!(spread_bp100(usd(2, 0), usd(2, 0)), Some(U256::ZERO));
        assert_eq!(spread_bp100(U256::ZERO, usd(1, 0)), None);
        assert_eq!(bps_to_bp100(50), U256::from(5_000u64));
        assert_eq!(bps_to_bp100(0), U256::ZERO);
    }
}
