//! Exact decimal math for exchange data (constitution IV): decimal strings, coin multipliers, order-book
//! walks, fees. Every rounding goes the conservative way: what we receive rounds down, what we pay up.

use alloy::primitives::{U256, U512, ruint::UintTryFrom};

use crate::price::UsdPrice;

/// A non-negative decimal from an exchange, exact: value = `digits` / 10^`scale`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dec {
    pub digits: U256,
    pub scale: u32,
}

/// Largest scale accepted; real exchange numbers use < 20 decimals.
const MAX_SCALE: u32 = 60;

impl Dec {
    /// `"12"`, `"0.0000000002266"`, `"1.5e-7"`, `"2E+3"`; `None` for empty, negative or malformed text.
    pub fn parse(text: &str) -> Option<Dec> {
        let text = text.trim();
        let (mantissa, exp) = match text.find(['e', 'E']) {
            Some(i) => (&text[..i], text[i + 1..].parse::<i32>().ok()?),
            None => (text, 0),
        };
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if int.is_empty() && frac.is_empty()
            || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let digits = U256::from_str_radix(&format!("{int}{frac}"), 10).ok()?;
        let scale = i64::try_from(frac.len()).ok()? - i64::from(exp);
        if scale < 0 {
            let factor = U256::from(10u8).checked_pow(U256::from(-scale))?;
            return Some(Dec {
                digits: digits.checked_mul(factor)?,
                scale: 0,
            });
        }
        let scale = u32::try_from(scale).ok().filter(|&s| s <= MAX_SCALE)?;
        Some(Dec { digits, scale })
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_zero()
    }

    /// `value × factor`, floored (`up = false`) or ceiled.
    pub fn times(&self, factor: U256, up: bool) -> Option<U256> {
        div(
            U512::from(self.digits) * U512::from(factor),
            pow10(self.scale),
            up,
        )
    }
}

/// On-chain tokens per exchange coin unit from a numeric prefix: `1MBABYDOGE` → 10^6, `1000PEPE` →
/// 1000. Only `1M` and powers of ten ≥ 1000 count, so `1INCH` or `2Z` stay 1. A wrong guess shows as a
/// spread above `suspect_spread_bps`, which is dropped.
pub fn prefix_multiplier(coin: &str) -> U256 {
    let digits: String = coin.chars().take_while(|c| c.is_ascii_digit()).collect();
    let rest = &coin[digits.len()..];
    if digits == "1"
        && rest.starts_with('M')
        && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic())
    {
        return U256::from(1_000_000u64);
    }
    let power_of_ten =
        digits.len() >= 4 && digits.starts_with('1') && digits[1..].bytes().all(|b| b == b'0');
    if power_of_ten && rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
        U256::from_str_radix(&digits, 10).unwrap_or(U256::from(1u8))
    } else {
        U256::from(1u8)
    }
}

/// USD ×10^18 per whole token from a price per coin unit (`multiplier` tokens per coin).
pub fn token_price(coin_price: Dec, multiplier: U256, up: bool) -> Option<UsdPrice> {
    let num = U512::from(coin_price.digits) * U512::from(10u8).pow(U512::from(18u8));
    div(num, pow10(coin_price.scale) * U512::from(multiplier), up)
}

/// One order-book side, best price first: (USD price per coin unit, coin quantity).
pub type Side = Vec<(Dec, Dec)>;

/// Bids and asks of one pair.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Book {
    pub bids: Side,
    pub asks: Side,
}

/// Sell `units` token base units into `bids` (`unit` base units per coin: multiplier × 10^decimals):
/// USD ×10^18 received, floored per level. `None` if the book cannot take everything.
pub fn sell_into(bids: &Side, units: U256, unit: U256) -> Option<UsdPrice> {
    let mut left = units;
    let mut usd = U256::ZERO;
    for (price, qty) in bids {
        if left.is_zero() {
            break;
        }
        let take = left.min(qty.times(unit, false)?);
        usd = usd.checked_add(value(take, *price, unit, false)?)?;
        left -= take;
    }
    left.is_zero().then_some(usd)
}

/// Spend `usd` (USD ×10^18) on `asks`: token base units received, floored. `None` if the book runs out.
pub fn buy_from(asks: &Side, usd: UsdPrice, unit: U256) -> Option<U256> {
    let mut left = usd;
    let mut units = U256::ZERO;
    for (price, qty) in asks {
        if left.is_zero() {
            break;
        }
        let level = qty.times(unit, false)?;
        let cost = value(level, *price, unit, true)?;
        if cost <= left {
            units = units.checked_add(level)?;
            left -= cost;
        } else {
            // Units `left` buys at this price, floored.
            let num = U512::from(left) * pow10(price.scale) * U512::from(unit);
            let den = U512::from(price.digits) * pow10(18);
            units = units.checked_add(div(num, den, false)?)?;
            left = U256::ZERO;
        }
    }
    left.is_zero().then_some(units)
}

/// `amount × (10_000 − bps) / 10_000`, floored: what is left after a fee taken from it.
pub fn after_fee(amount: U256, bps: u32) -> U256 {
    let kept = U512::from(10_000u32.saturating_sub(bps));
    U256::uint_try_from(U512::from(amount) * kept / U512::from(10_000u32)).unwrap_or(U256::ZERO)
}

/// USD ×10^18 of `units` token base units at `price` per coin unit.
fn value(units: U256, price: Dec, unit: U256, up: bool) -> Option<U256> {
    let num = U512::from(units) * U512::from(price.digits) * pow10(18);
    div(num, pow10(price.scale) * U512::from(unit), up)
}

fn div(num: U512, den: U512, up: bool) -> Option<U256> {
    if den.is_zero() {
        return None;
    }
    let q = if up { num.div_ceil(den) } else { num / den };
    U256::uint_try_from(q).ok()
}

fn pow10(n: u32) -> U512 {
    U512::from(10u8).pow(U512::from(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Dec {
        Dec::parse(s).unwrap()
    }

    fn e(n: u32) -> U256 {
        U256::from(10u8).pow(U256::from(n))
    }

    #[test]
    fn parses_exchange_decimals() {
        assert_eq!(
            d("12"),
            Dec {
                digits: U256::from(12u8),
                scale: 0
            }
        );
        assert_eq!(
            d("0.0000000002266"),
            Dec {
                digits: U256::from(2266u32),
                scale: 13
            }
        );
        assert_eq!(
            d("1.5e-7"),
            Dec {
                digits: U256::from(15u8),
                scale: 8
            }
        );
        assert_eq!(
            d("2E+3"),
            Dec {
                digits: U256::from(2000u32),
                scale: 0
            }
        );
        assert_eq!(
            d(".5"),
            Dec {
                digits: U256::from(5u8),
                scale: 1
            }
        );
        for bad in ["", "-1", "1,5", "abc", ".", "1e", "1.2.3"] {
            assert_eq!(Dec::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn multiplier_from_prefix() {
        assert_eq!(prefix_multiplier("1MBABYDOGE"), U256::from(1_000_000u64));
        assert_eq!(prefix_multiplier("1000PEPE"), U256::from(1_000u64));
        assert_eq!(
            prefix_multiplier("1000000BABYDOGE"),
            U256::from(1_000_000u64)
        );
        for one in ["BABYDOGE", "1INCH", "2Z", "100X", "1000", "1MB"] {
            let expected = if one == "1MB" { 1_000_000u64 } else { 1 };
            assert_eq!(prefix_multiplier(one), U256::from(expected), "{one}");
        }
    }

    #[test]
    fn token_price_divides_by_multiplier() {
        // 1MBABYDOGE at 0.0002266 USD → 2.266e-10 USD per BABYDOGE = 226,600,000 ×10^-18.
        let p = token_price(d("0.0002266"), U256::from(1_000_000u64), false).unwrap();
        assert_eq!(p, U256::from(226_600_000u64));
        // 1/3 rounds down or up.
        assert_eq!(
            token_price(d("1"), U256::from(3u8), false),
            Some(U256::from(333_333_333_333_333_333u64))
        );
        assert_eq!(
            token_price(d("1"), U256::from(3u8), true),
            Some(U256::from(333_333_333_333_333_334u64))
        );
    }

    #[test]
    fn sells_down_the_bids() {
        // 18-decimal token, multiplier 1: 1 coin = 10^18 units.
        let unit = e(18);
        let bids = vec![(d("2.0"), d("1")), (d("1.5"), d("2"))];
        // 2 coins: 1 × 2.0 + 1 × 1.5 = 3.5 USD.
        assert_eq!(
            sell_into(&bids, e(18) * U256::from(2u8), unit),
            Some(e(17) * U256::from(35u8))
        );
        // More than the book holds.
        assert_eq!(sell_into(&bids, e(18) * U256::from(4u8), unit), None);
    }

    #[test]
    fn buys_up_the_asks() {
        let unit = e(18);
        let asks = vec![(d("2"), d("1")), (d("4"), d("10"))];
        // 4 USD: 1 coin for 2 USD, then 2 USD / 4 = 0.5 coin.
        assert_eq!(
            buy_from(&asks, e(18) * U256::from(4u8), unit),
            Some(e(17) * U256::from(15u8))
        );
        // 100 USD needs more than 2 + 40.
        assert_eq!(buy_from(&asks, e(18) * U256::from(100u8), unit), None);
        // With a multiplier: 1 coin = 10^6 tokens of 9 decimals.
        let unit = U256::from(1_000_000u64) * e(9);
        assert_eq!(buy_from(&asks, e(18), unit), Some(unit / U256::from(2u8)));
    }

    #[test]
    fn fee_is_taken_from_the_amount() {
        assert_eq!(after_fee(U256::from(10_000u32), 10), U256::from(9_990u32));
        assert_eq!(after_fee(U256::from(9u8), 10), U256::from(8u8));
    }
}
