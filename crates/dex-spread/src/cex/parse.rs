//! JSON shapes shared by the five exchanges: numbers as strings or numbers, flags as bools, "0"/"1" or
//! 0/1, pairs split on a separator or by quote suffix, order-book sides as `[[price, qty, …], …]`.

use serde_json::Value;

use super::book::{Dec, Side};

/// Quote currencies kept, taken as 1 USD (like the scan's stables, research §1).
pub const QUOTES: [&str; 2] = ["USDT", "USDC"];

/// A decimal given as a string or a JSON number; `None` if missing, empty or malformed.
pub fn dec(v: &Value) -> Option<Dec> {
    match v {
        Value::String(s) => Dec::parse(s),
        Value::Number(n) => Dec::parse(&n.to_string()),
        _ => None,
    }
}

/// A flag given as `true`, `"true"`, `1` or `"1"`; anything else is false.
pub fn flag(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64() == Some(1),
        Value::String(s) => s == "1" || s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

pub fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

pub fn uint(v: &Value) -> Option<u32> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// `"BTC-USDT"` with `sep = Some('-')`, or `"BTCUSDT"` with `None` (split by quote suffix) → base, quote;
/// only USDT and USDC pairs.
pub fn split_pair(symbol: &str, sep: Option<char>) -> Option<(String, String)> {
    let (base, quote) = match sep {
        Some(c) => symbol.split_once(c)?,
        None => {
            let quote = QUOTES.iter().find(|q| symbol.ends_with(*q))?;
            (&symbol[..symbol.len() - quote.len()], *quote)
        }
    };
    (!base.is_empty() && QUOTES.contains(&quote)).then(|| (base.to_string(), quote.to_string()))
}

/// `[[price, qty, …], …]`, best first; levels that do not parse are skipped.
pub fn side(v: &Value) -> Side {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|level| Some((dec(level.get(0)?)?, dec(level.get(1)?)?)))
        .filter(|(p, q)| !p.is_zero() && !q.is_zero())
        .collect()
}
