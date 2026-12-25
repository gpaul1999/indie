//! The single hot wallet of `watch` execution (specs/005, Constitution VI "Guarded Execution").
//! The private key never leaves `Wallet`: `Debug` prints only the address and errors never echo the key.

use std::fmt;
use std::time::{Duration, Instant};

use alloy::eips::eip2718::Encodable2718;
use alloy::network::{EthereumWallet, TransactionBuilder};
use alloy::primitives::{Address, Bytes, TxHash, U256};
use alloy::providers::{Provider, ProviderBuilder, SendableTx};
use alloy::rpc::types::TransactionRequest;
use alloy::signers::local::PrivateKeySigner;
use anyhow::{Context, Result, anyhow, bail};

use crate::dex::IERC20;
use crate::scan::config::ScanChain;

/// How long to wait for a broadcast transaction's receipt (swaps carry a 120 s deadline).
const RECEIPT_TIMEOUT: Duration = Duration::from_secs(300);
const RECEIPT_POLL: Duration = Duration::from_secs(2);

pub struct Wallet {
    address: Address,
    /// `None`: watch-only (`WALLET_ADDRESS`, enough for `dry_run`); `send` refuses.
    signer: Option<PrivateKeySigner>,
}

impl fmt::Debug for Wallet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Wallet({})", self.address())
    }
}

/// What became of a broadcast transaction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sent {
    Success(TxHash),
    Reverted(TxHash),
    /// No receipt within `RECEIPT_TIMEOUT` (e.g. a private-RPC transaction that was never included).
    NoReceipt(TxHash),
}

impl Wallet {
    /// From the value of `WALLET_PRIVATE_KEY` (hex, with or without `0x`).
    pub fn from_key(key: &str) -> Result<Self> {
        key.trim()
            .parse::<PrivateKeySigner>()
            .map(|signer| Self {
                address: signer.address(),
                signer: Some(signer),
            })
            .map_err(|_| anyhow!("WALLET_PRIVATE_KEY is not a valid hex private key"))
    }

    /// From the value of `WALLET_ADDRESS`: balances can be read, nothing can be signed.
    pub fn watch_only(address: &str) -> Result<Self> {
        let address = address
            .trim()
            .parse::<Address>()
            .map_err(|_| anyhow!("WALLET_ADDRESS is not a valid address"))?;
        Ok(Self {
            address,
            signer: None,
        })
    }

    pub fn address(&self) -> Address {
        self.address
    }

    pub fn can_sign(&self) -> bool {
        self.signer.is_some()
    }

    /// Native coin balance and the balance of each of `tokens` on `chain`, at the latest block.
    pub async fn balances(
        &self,
        chain: &ScanChain,
        tokens: &[Address],
    ) -> Result<(U256, Vec<U256>)> {
        let rpc =
            ProviderBuilder::new().connect_http(chain.rpc_url.parse().context("invalid rpc_url")?);
        let native = rpc
            .get_balance(self.address())
            .await
            .context("eth_getBalance")?;
        let mut out = Vec::with_capacity(tokens.len());
        for &token in tokens {
            let balance = IERC20::new(token, &rpc)
                .balanceOf(self.address())
                .call()
                .await
                .context("balanceOf")?;
            out.push(balance);
        }
        Ok((native, out))
    }

    pub async fn allowance(
        &self,
        chain: &ScanChain,
        token: Address,
        spender: Address,
    ) -> Result<U256> {
        let rpc =
            ProviderBuilder::new().connect_http(chain.rpc_url.parse().context("invalid rpc_url")?);
        IERC20::new(token, &rpc)
            .allowance(self.address(), spender)
            .call()
            .await
            .context("allowance")
    }

    /// Simulate (`eth_estimateGas` while filling nonce, gas and fees), sign, broadcast (through
    /// `send_rpc_url` when the chain sets one) and wait for the receipt. `Err` = nothing was broadcast.
    pub async fn send(
        &self,
        chain: &ScanChain,
        to: Address,
        input: Bytes,
        value: U256,
    ) -> Result<Sent> {
        let Some(signer) = &self.signer else {
            bail!("watch-only wallet (no WALLET_PRIVATE_KEY): cannot sign");
        };
        let rpc = ProviderBuilder::new()
            .wallet(EthereumWallet::from(signer.clone()))
            .connect_http(chain.rpc_url.parse().context("invalid rpc_url")?);
        let tx = TransactionRequest::default()
            .with_from(self.address())
            .with_to(to)
            .with_input(input)
            .with_value(value);
        let SendableTx::Envelope(envelope) = rpc.fill(tx).await.context("simulation failed")?
        else {
            bail!("transaction was not signed");
        };
        let raw = envelope.encoded_2718();
        let hash = match &chain.send_rpc_url {
            Some(url) => {
                let send = ProviderBuilder::new()
                    .connect_http(url.parse().context("invalid send_rpc_url")?);
                *send
                    .send_raw_transaction(&raw)
                    .await
                    .context("send")?
                    .tx_hash()
            }
            None => *rpc
                .send_raw_transaction(&raw)
                .await
                .context("send")?
                .tx_hash(),
        };
        let started = Instant::now();
        while started.elapsed() < RECEIPT_TIMEOUT {
            if let Ok(Some(receipt)) = rpc.get_transaction_receipt(hash).await {
                return Ok(if receipt.status() {
                    Sent::Success(hash)
                } else {
                    Sent::Reverted(hash)
                });
            }
            tokio::time::sleep(RECEIPT_POLL).await;
        }
        Ok(Sent::NoReceipt(hash))
    }
}

/// One-line error text with the chain's RPC URLs (which may embed API keys) redacted.
pub fn chain_error(e: &anyhow::Error, chain: &ScanChain) -> String {
    let mut text = crate::scan::redact_url(&format!("{e:#}"), &chain.rpc_url);
    if let Some(url) = &chain.send_rpc_url {
        text = crate::scan::redact_url(&text, url);
    }
    crate::format::first_line(&text, 160)
}

#[cfg(test)]
mod tests {
    use super::*;

    // anvil's well-known test account #0; never holds real funds.
    const KEY: &str = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

    #[test]
    fn key_gives_address_and_is_never_printed() {
        let w = Wallet::from_key(&format!("  {KEY}\n")).unwrap();
        assert_eq!(
            w.address().to_string(),
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
        );
        let shown = format!("{w:?}");
        assert_eq!(shown, "Wallet(0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266)");
        assert!(!shown.contains(&KEY[2..10]));
        assert!(Wallet::from_key(&KEY[2..]).is_ok());
    }

    #[test]
    fn watch_only_wallet_reads_but_cannot_sign() {
        let w = Wallet::watch_only(" 0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266\n").unwrap();
        assert_eq!(
            w.address().to_string(),
            "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266"
        );
        assert!(!w.can_sign());
        assert!(Wallet::from_key(KEY).unwrap().can_sign());
        assert!(Wallet::watch_only("0x12").is_err());
    }

    #[test]
    fn bad_key_error_does_not_echo_it() {
        let bad = "0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ffZZ";
        let e = Wallet::from_key(bad).unwrap_err().to_string();
        assert_eq!(e, "WALLET_PRIVATE_KEY is not a valid hex private key");
        assert!(Wallet::from_key("").is_err());
    }
}
