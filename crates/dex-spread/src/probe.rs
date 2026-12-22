//! Transfer probe against taxed and honeypot tokens (specs/005 D6, research R3). A token that takes a fee
//! on transfer, or blocks transfers into the pool, quotes normally in QuoterV2 but would lose money or
//! get stuck. `contracts/TransferProbe.sol` flash-borrows the token from the pool and returns it, inside one
//! `eth_call` with its code placed at a throw-away address: read-only, nothing is sent.

use alloy::primitives::{Address, Bytes, U256, address};
use alloy::providers::{Provider, ProviderBuilder};
use alloy::rpc::types::TransactionRequest;
use alloy::rpc::types::state::StateOverridesBuilder;
use alloy::sol_types::SolCall;
use anyhow::{Context, Result};

use crate::dex::ITransferProbe;
use crate::format::format_spread;
use crate::scan::config::ScanChain;

/// Where the probe's code is placed for the call; no contract lives there on any chain.
const PROBE_ADDRESS: Address = address!("0x7e57000000000000000000000000000000000001");
const PROBE_CODE: &str = include_str!("../contracts/TransferProbe.bin-runtime");

/// Token amounts (base units) of one probe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    pub borrowed: U256,
    /// What arrived from the pool.
    pub received: U256,
    /// What the pool got back when all of `received` was sent to it.
    pub returned: U256,
}

impl Probe {
    /// Both transfers arrive whole, within 0.01 % (rounding of rebasing tokens); otherwise why not.
    pub fn verdict(&self) -> Result<(), String> {
        if short(self.received, self.borrowed) {
            return Err(format!(
                "token bị hụt {} khi chuyển ra từ pool (thuế chuyển hoặc honeypot)",
                loss(self.received, self.borrowed)
            ));
        }
        if short(self.returned, self.received) {
            return Err(format!(
                "token bị hụt {} khi chuyển vào pool (thuế bán hoặc bị chặn bán)",
                loss(self.returned, self.received)
            ));
        }
        Ok(())
    }
}

/// `got` is more than 0.01 % below `sent` (or `sent` is 0).
fn short(got: U256, sent: U256) -> bool {
    sent.is_zero() || got < sent - sent / U256::from(10_000u64)
}

/// Shortfall as a percentage, e.g. `5.00%`.
fn loss(got: U256, sent: U256) -> String {
    if sent.is_zero() {
        return format_spread(Some(U256::from(1_000_000u64)));
    }
    format_spread(Some(
        sent.saturating_sub(got) * U256::from(1_000_000u64) / sent,
    ))
}

/// Flash-borrow `amount` of `token` from `pool` and send it back, all simulated at the latest block.
pub async fn probe(
    chain: &ScanChain,
    pool: Address,
    token: Address,
    amount: U256,
) -> Result<Probe> {
    let rpc =
        ProviderBuilder::new().connect_http(chain.rpc_url.parse().context("invalid rpc_url")?);
    let code: Bytes = PROBE_CODE.trim().parse().context("probe bytecode")?;
    let call = ITransferProbe::probeCall {
        pool,
        token,
        amount,
    };
    let tx = TransactionRequest::default()
        .to(PROBE_ADDRESS)
        .input(call.abi_encode().into());
    let overrides = StateOverridesBuilder::default()
        .with_code(PROBE_ADDRESS, code)
        .build();
    let out = rpc
        .call(tx)
        .overrides(overrides)
        .await
        .context("transfer probe (eth_call with code override)")?;
    let r = ITransferProbe::probeCall::abi_decode_returns(&out).context("transfer probe result")?;
    Ok(Probe {
        borrowed: r.borrowed,
        received: r.received,
        returned: r.returned,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(borrowed: u64, received: u64, returned: u64) -> Probe {
        Probe {
            borrowed: U256::from(borrowed),
            received: U256::from(received),
            returned: U256::from(returned),
        }
    }

    #[test]
    fn whole_transfers_pass_within_a_hundredth_of_a_percent() {
        assert_eq!(probe(1_000_000, 1_000_000, 1_000_000).verdict(), Ok(()));
        assert_eq!(probe(1_000_000, 999_900, 999_801).verdict(), Ok(()));
    }

    #[test]
    fn taxed_or_blocked_transfers_fail_with_the_shortfall() {
        assert_eq!(
            probe(1_000_000, 950_000, 950_000).verdict(),
            Err("token bị hụt 5.00% khi chuyển ra từ pool (thuế chuyển hoặc honeypot)".into())
        );
        assert_eq!(
            probe(1_000_000, 1_000_000, 900_000).verdict(),
            Err("token bị hụt 10.00% khi chuyển vào pool (thuế bán hoặc bị chặn bán)".into())
        );
        // A blocked transfer back returns 0.
        assert_eq!(
            probe(1_000_000, 1_000_000, 0).verdict(),
            Err("token bị hụt 100.00% khi chuyển vào pool (thuế bán hoặc bị chặn bán)".into())
        );
        assert!(probe(0, 0, 0).verdict().is_err());
    }

    #[test]
    fn bytecode_is_valid_hex() {
        let code: Bytes = PROBE_CODE.trim().parse().unwrap();
        assert!(code.len() > 500);
    }
}
