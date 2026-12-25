//! Pure trade-planning math for specs/005 (plan.md "Exact math"). Every rounding tightens a limit, never
//! loosens it. Amounts are token base units; USD values are ×10^18 (`UsdPrice`), signed ones `I256`.

use alloy::primitives::{I256, U256, U512, ruint::UintTryFrom};

use crate::price::{UsdPrice, one_usd};
use crate::scan::deviation::DeviationKind;

/// Most a bridge quote may give up below its `toAmount`, in bps.
pub const MAX_BRIDGE_SLIPPAGE_BPS: u32 = 300;

/// What the wallet can spend of the buy's input token: its balance, plus the native coin above
/// `reserve_wei` when that token is the wrapped native (D4: wrap it, keep the reserve for gas).
pub fn spendable(
    token_balance: U256,
    native_balance: U256,
    wraps_native: bool,
    reserve_wei: U256,
) -> U256 {
    if wraps_native {
        token_balance + native_balance.saturating_sub(reserve_wei)
    } else {
        token_balance
    }
}

/// Trade size in whole USD: the estimate's best size, capped by the spendable capital and `max_trade_usd`.
pub fn trade_size(best_usd: u64, capital_usd: UsdPrice, max_trade_usd: u64) -> u64 {
    let capital = u64::try_from(capital_usd / one_usd()).unwrap_or(u64::MAX);
    best_usd.min(capital).min(max_trade_usd)
}

/// Profit the swaps may give up to slippage (D5): estimated net − `min_profit_usd` − costs the estimate
/// leaves out (approvals, wrapping). `None` when nothing is left.
pub fn slippage_budget(
    net_usd: I256,
    min_profit_usd: u64,
    extra_costs: UsdPrice,
) -> Option<UsdPrice> {
    let net = UsdPrice::try_from(net_usd).ok()?;
    let floor = U256::from(min_profit_usd) * one_usd() + extra_costs;
    (net > floor).then(|| net - floor)
}

/// The buy's `amountOutMinimum`: the quote less half the budget's share of the trade value (the sell
/// keeps the other half). The amount given up is rounded down, so the limit only gets stricter.
pub fn buy_min_out(quoted_out: U256, budget: UsdPrice, in_usd: UsdPrice) -> U256 {
    if in_usd.is_zero() {
        return quoted_out;
    }
    let give_up =
        U512::from(quoted_out) * U512::from(budget) / (U512::from(in_usd) * U512::from(2u8));
    let give_up = U256::uint_try_from(give_up).unwrap_or(U256::MAX);
    quoted_out.saturating_sub(give_up)
}

/// Smallest amount of a token (`decimals`, `token_usd` per whole token) worth `required_usd`, rounded
/// up. `None` for a zero price.
pub fn min_out_for_usd(required_usd: UsdPrice, token_usd: UsdPrice, decimals: u8) -> Option<U256> {
    if token_usd.is_zero() {
        return None;
    }
    let num = U512::from(required_usd) * pow10(decimals);
    let den = U512::from(token_usd);
    U256::uint_try_from(num.div_ceil(den)).ok()
}

/// USD the final sell must bring so the trade ends at `min_profit_usd`: `changes_so_far` is the value of every
/// balance change since the start except the asset being sold (quote spent, gas, bridge fee), and
/// `remaining_gas` the sell's own cost. At least 0.
pub fn sell_required_usd(
    changes_so_far: I256,
    remaining_gas: UsdPrice,
    min_profit_usd: u64,
) -> UsdPrice {
    let need = I256::try_from(U256::from(min_profit_usd) * one_usd() + remaining_gas)
        .unwrap_or(I256::MAX)
        - changes_so_far;
    UsdPrice::try_from(need).unwrap_or(U256::ZERO)
}

/// Sell-back limit (D13): a fresh quote less at most `slippage_bps`.
pub fn sell_back_min_out(quote: U256, slippage_bps: u32) -> U256 {
    quote - quote * U256::from(slippage_bps) / U256::from(10_000u64)
}

/// Bridge `slippage` (bps): half of the remaining budget's share of the value bridged, at most
/// `MAX_BRIDGE_SLIPPAGE_BPS`. `None` when less than 1 bp is left.
pub fn bridge_slippage_bps(budget: UsdPrice, value_usd: UsdPrice) -> Option<u32> {
    if value_usd.is_zero() {
        return None;
    }
    let bps =
        U512::from(budget) * U512::from(10_000u64) / (U512::from(value_usd) * U512::from(2u8));
    let bps = u32::try_from(bps.min(U512::from(MAX_BRIDGE_SLIPPAGE_BPS))).ok()?;
    (bps >= 1).then_some(bps)
}

/// One holding's balance before and after a trade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub before: U256,
    pub after: U256,
    pub decimals: u8,
    /// USD ×10^18 per whole token.
    pub usd: UsdPrice,
}

/// USD value of all balance changes (gas, L2 fees and bridge fees included, as they leave the native
/// balance): the realized net of a trade. Gains round down, losses up: never better than it was.
pub fn value_of_changes(changes: &[Change]) -> I256 {
    changes.iter().fold(I256::ZERO, |sum, c| {
        let product = U512::from(c.before.abs_diff(c.after)) * U512::from(c.usd);
        let magnitude = if c.after >= c.before {
            product / pow10(c.decimals)
        } else {
            product.div_ceil(pow10(c.decimals))
        };
        let magnitude = I256::try_from(U256::uint_try_from(magnitude).unwrap_or(U256::MAX))
            .unwrap_or(I256::MAX);
        if c.after >= c.before {
            sum + magnitude
        } else {
            sum - magnitude
        }
    })
}

fn pow10(n: u8) -> U512 {
    U512::from(10u8).pow(U512::from(n))
}

/// Approve transactions (their amounts) that take an allowance from `current` to exactly `wanted`
/// (FR-504): nothing if it is already there, a reset to 0 before any other non-zero amount.
pub fn approval_steps(current: U256, wanted: U256) -> Vec<U256> {
    match (current == wanted, current.is_zero(), wanted.is_zero()) {
        (true, _, _) => vec![],
        (false, true, _) => vec![wanted],
        (false, false, true) => vec![U256::ZERO],
        (false, false, false) => vec![U256::ZERO, wanted],
    }
}

/// USD gas each part of a trade costs, to check the wallet can pay it on each chain (FR-503).
#[derive(Debug, Clone, Copy)]
pub struct GasNeeds {
    pub buy: UsdPrice,
    pub sell: UsdPrice,
    /// Approvals and wrapping on the low chain.
    pub approvals_low: UsdPrice,
    /// The sell's approval on the high chain (cross-chain only).
    pub approve_high: UsdPrice,
    /// The bridge's own cost, paid on the low chain (cross-chain only).
    pub bridge: UsdPrice,
}

impl GasNeeds {
    /// (needed on the low chain, needed on the high chain); same chain: everything on the one chain.
    pub fn split(&self, kind: DeviationKind) -> (UsdPrice, UsdPrice) {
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
pub fn gained(start: U256, now: U256, cap: U256) -> U256 {
    now.saturating_sub(start).min(cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usd(whole: u64) -> UsdPrice {
        U256::from(whole) * one_usd()
    }

    fn e(n: u8) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    #[test]
    fn spendable_adds_native_above_the_reserve_only_for_wrapped_native() {
        let (bal, native, reserve) = (U256::from(5u8), U256::from(100u8), U256::from(30u8));
        assert_eq!(spendable(bal, native, true, reserve), U256::from(75u8));
        assert_eq!(spendable(bal, native, false, reserve), bal);
        assert_eq!(spendable(bal, U256::from(10u8), true, reserve), bal);
    }

    #[test]
    fn trade_size_is_capped_by_capital_and_max() {
        assert_eq!(trade_size(500, usd(1_000), 1_000), 500);
        assert_eq!(
            trade_size(500, usd(321) + one_usd() / U256::from(2u8), 1_000),
            321
        );
        assert_eq!(trade_size(1_000, usd(5_000), 200), 200);
    }

    #[test]
    fn budget_is_what_remains_above_min_profit_and_extra_costs() {
        let net = I256::try_from(usd(10)).unwrap();
        assert_eq!(slippage_budget(net, 1, usd(2)), Some(usd(7)));
        assert_eq!(slippage_budget(net, 8, usd(2)), None);
        assert_eq!(slippage_budget(-net, 1, U256::ZERO), None);
    }

    #[test]
    fn buy_min_out_gives_up_half_the_budget_rounded_tight() {
        // 7 USD budget, half = 3.5 USD of a 1,000 USD trade = 0.35 % of 1,000,001 units → 3,500.0035 → 3,500.
        assert_eq!(
            buy_min_out(U256::from(1_000_001u64), usd(7), usd(1_000)),
            U256::from(996_501u64)
        );
        assert_eq!(
            buy_min_out(U256::from(100u8), usd(7), U256::ZERO),
            U256::from(100u8)
        );
        // A budget larger than the trade never goes below zero.
        assert_eq!(
            buy_min_out(U256::from(100u8), usd(10_000), usd(1)),
            U256::ZERO
        );
    }

    #[test]
    fn min_out_for_usd_rounds_up() {
        // 1,010.5 USD of USDC (6 decimals) at exactly 1 USD.
        assert_eq!(
            min_out_for_usd(usd(1_010) + one_usd() / U256::from(2u8), usd(1), 6),
            Some(U256::from(1_010_500_000u64))
        );
        // 3,000.000000000000000001 USD of WETH at 3,000 USD → just over 1 WETH.
        assert_eq!(
            min_out_for_usd(usd(3_000) + U256::from(1u8), usd(3_000), 18),
            Some(e(18) + U256::from(1u8))
        );
        assert_eq!(min_out_for_usd(usd(1), U256::ZERO, 6), None);
    }

    #[test]
    fn sell_must_cover_what_was_spent_plus_gas_and_min_profit() {
        let spent = -I256::try_from(usd(1_003)).unwrap();
        assert_eq!(sell_required_usd(spent, usd(2), 1), usd(1_006));
        // Already ahead by more than needed (e.g. a refund): nothing more required.
        assert_eq!(
            sell_required_usd(I256::try_from(usd(50)).unwrap(), usd(2), 1),
            U256::ZERO
        );
    }

    #[test]
    fn sell_back_accepts_at_most_the_slippage_below_a_quote() {
        assert_eq!(
            sell_back_min_out(U256::from(10_000u64), 100),
            U256::from(9_900u64)
        );
        assert_eq!(
            sell_back_min_out(U256::from(199u64), 100),
            U256::from(198u64)
        );
    }

    #[test]
    fn bridge_slippage_is_half_the_budget_share_capped() {
        // 4 USD budget on 1,000 USD bridged: half = 0.2 % = 20 bps.
        assert_eq!(bridge_slippage_bps(usd(4), usd(1_000)), Some(20));
        assert_eq!(
            bridge_slippage_bps(usd(400), usd(1_000)),
            Some(MAX_BRIDGE_SLIPPAGE_BPS)
        );
        // Under 1 bp of room: no bridge quote can keep the floor.
        assert_eq!(
            bridge_slippage_bps(usd(1) / U256::from(10u8), usd(1_000)),
            None
        );
        assert_eq!(bridge_slippage_bps(usd(1), U256::ZERO), None);
    }

    #[test]
    fn value_of_changes_is_signed_and_exact() {
        let changes = [
            // Spent 1,000 USDC.
            Change {
                before: U256::from(5_000u64) * e(6),
                after: U256::from(4_000u64) * e(6),
                decimals: 6,
                usd: usd(1),
            },
            // Got 0.34 WETH at 3,000.
            Change {
                before: U256::ZERO,
                after: U256::from(34u64) * e(16),
                decimals: 18,
                usd: usd(3_000),
            },
            // Gas: 0.001 ETH at 3,000.
            Change {
                before: e(18),
                after: e(18) - e(15),
                decimals: 18,
                usd: usd(3_000),
            },
        ];
        // −1,000 + 1,020 − 3 = +17.
        assert_eq!(value_of_changes(&changes), I256::try_from(usd(17)).unwrap());
        assert_eq!(
            value_of_changes(&changes[..1]),
            -I256::try_from(usd(1_000)).unwrap()
        );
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
    fn losses_round_up_gains_round_down() {
        // 1 base unit of an 18-decimals token at 1×10^-18 USD: worth less than the smallest USD unit.
        let c = |before: u8, after: u8| Change {
            before: U256::from(before),
            after: U256::from(after),
            decimals: 18,
            usd: U256::from(1u8),
        };
        assert_eq!(value_of_changes(&[c(1, 0)]), I256::MINUS_ONE);
        assert_eq!(value_of_changes(&[c(0, 1)]), I256::ZERO);
    }
}
