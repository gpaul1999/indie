//! Telegram texts of 005 that need no chain access: tx messages, /status, ask buttons.

use crate::config::Token;
use crate::notify::{amount, money};
use crate::price::UsdPrice;
use crate::scan::config::{ExecutionMode, ScanChain};
use crate::wallet::Sent;
use alloy::primitives::{Address, I256, U256};

/// "WETH" → "ETH", "WBNB" → "BNB": the native coin's symbol.
pub(super) fn native_symbol(wrapped: &Token) -> String {
    wrapped
        .symbol
        .strip_prefix('W')
        .unwrap_or(&wrapped.symbol)
        .to_string()
}

/// Callback data of the ask buttons: `sell:<id>` or `hold:<id>`.
pub(super) fn parse_answer(data: &str) -> Option<(u64, bool)> {
    let (action, id) = data.split_once(':')?;
    let sell = match action {
        "sell" => true,
        "hold" => false,
        _ => return None,
    };
    Some((id.parse().ok()?, sell))
}

pub(super) fn tx_link(chain: &ScanChain, hash: &alloy::primitives::TxHash) -> String {
    match &chain.explorer {
        Some(base) => format!("{}/tx/{hash}", base.trim_end_matches('/')),
        None => hash.to_string(),
    }
}

/// The one message per transaction (FR-507).
pub(super) fn tx_message(
    step: &str,
    chain: &ScanChain,
    detail: &str,
    sent: &Result<Sent, String>,
) -> String {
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

pub(super) fn signed_money(v: I256) -> String {
    let abs = money(v.unsigned_abs());
    if v.is_negative() {
        format!("-{abs}")
    } else {
        format!("+{abs}")
    }
}

/// One `/status` line: the native coin always, then the tokens held (D11).
pub(super) fn balance_line(chain: &ScanChain, native: U256, tokens: &[(&Token, U256)]) -> String {
    let wn = &chain.wrapped_native;
    let mut parts = vec![format!(
        "{} {}",
        amount(native, wn.decimals),
        native_symbol(wn)
    )];
    for (t, b) in tokens {
        if !b.is_zero() {
            parts.push(format!("{} {}", amount(*b, t.decimals), t.symbol));
        }
    }
    format!("{}: {}", chain.name, parts.join(" · "))
}

pub(super) fn status_text(
    mode: ExecutionMode,
    paused: bool,
    address: Address,
    loss: UsdPrice,
    max_loss_usd: u64,
    open: Option<&str>,
    balances: &[String],
) -> String {
    let mode = match mode {
        ExecutionMode::Off => "tắt",
        ExecutionMode::DryRun => "dry run",
        ExecutionMode::Live => "live",
    };
    format!(
        "📊 Giao dịch tự động: {mode} · {}\nVí {address}\nLỗ 24h: {} / {max_loss_usd} USD\nĐang giao dịch: {}\nSố dư:\n{}",
        if paused {
            "đang tạm dừng"
        } else {
            "đang chạy"
        },
        money(loss),
        open.unwrap_or("không"),
        balances.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::price::one_usd;
    use crate::scan::config::ScanConfig;
    use alloy::primitives::{TxHash, U256};

    fn usd(n: u64) -> UsdPrice {
        U256::from(n) * one_usd()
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
            &["Base: 0.5000 ETH".to_string()],
        );
        assert!(text.contains("dry run · đang tạm dừng"), "{text}");
        assert!(text.contains(&Address::with_last_byte(1).to_string()));
        assert!(text.contains("Lỗ 24h: 12.00 / 50 USD"));
        assert!(text.contains("Đang giao dịch: UNI: a → b"));
        assert!(text.contains("Số dư:\nBase: 0.5000 ETH"), "{text}");
    }

    #[test]
    fn signed_money_shows_the_sign() {
        assert_eq!(signed_money(I256::try_from(usd(3)).unwrap()), "+3.00");
        assert_eq!(signed_money(-I256::try_from(usd(3)).unwrap()), "-3.00");
    }

    #[test]
    fn balance_line_shows_native_and_held_tokens() {
        let config = ScanConfig::default_config();
        let base = &config.chains["base"];
        let usdc = &base.stables[0];
        let line = balance_line(
            base,
            U256::from(5u8) * U256::from(10u8).pow(U256::from(17u8)),
            &[
                (&base.wrapped_native, U256::ZERO),
                (usdc, U256::from(12_340_000u64)),
            ],
        );
        assert_eq!(line, "Base: 0.5000 ETH · 12.34 USDC");
        assert_eq!(balance_line(base, U256::ZERO, &[]), "Base: 0.00 ETH");
    }
}
