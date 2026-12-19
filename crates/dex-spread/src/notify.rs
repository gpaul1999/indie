//! Telegram notifications for `watch` (specs/003-telegram-watch FR-303, FR-305, FR-306).
//! Outbound HTTPS only; the bot token is never written to logs or errors.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use reqwest::{Client, StatusCode, header::CONTENT_TYPE};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::format::{format_spread, group_thousands};
use crate::scan::config::ScanConfig;
use crate::scan::deviation::{Deviation, DeviationKind};
use crate::scan::report::{format_usd_adaptive, format_usd_whole, venue_label};
use crate::spread::bps_to_bp100;

/// One plain-text message per deviation.
pub fn format_deviation(d: &Deviation) -> String {
    let kind = match d.kind {
        DeviationKind::CrossChain => "khác chain",
        DeviationKind::SameChain => "cùng chain",
    };
    let mut m = format!(
        "{} lệch {} · {kind}\n",
        d.low.asset_label,
        format_spread(Some(d.spread_bp100))
    );
    if d.suspect {
        m += "⚠ suspect (có thể sai mapping token hoặc pool rỗng)\n";
    }
    for (label, v) in [("Rẻ", &d.low), ("Đắt", &d.high)] {
        m += &format!(
            "{label}: {}\n  {} @ {} USD · TVL {} USD\n  pool {} · block {}\n",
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

/// Start message: chains, venues, interval and every alert threshold (FR-307).
pub fn format_startup(config: &ScanConfig) -> String {
    let s = &config.settings;
    let every = if s.watch_interval_secs.is_multiple_of(60) {
        format!("{} phút", s.watch_interval_secs / 60)
    } else {
        format!("{} giây", s.watch_interval_secs)
    };
    format!(
        "dex-spread watch đã chạy: {} chain ({}), {} venue, mỗi {every}, báo khi lệch ≥ {} và TVL ≥ {} USD hai bên; đánh dấu suspect > {}.",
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
    /// `<base>/bot<token>/sendMessage` — contains the token, never print it.
    url: String,
    chat_id: String,
}

impl Telegram {
    pub fn new(client: Client, base_url: &str, token: &str, chat_id: &str) -> Self {
        Self {
            client,
            url: format!("{base_url}/bot{token}/sendMessage"),
            chat_id: chat_id.to_string(),
        }
    }

    /// Send `text`; on HTTP 429 wait `retry_after` and try again, at most 3 attempts.
    pub async fn send(&self, text: &str) -> Result<()> {
        let body = serde_json::json!({
            "chat_id": self.chat_id,
            "text": text,
            "disable_web_page_preview": true,
        })
        .to_string();
        for attempt in 1..=3 {
            // `without_url()`: reqwest errors otherwise include the URL, which holds the token.
            let response = self
                .client
                .post(&self.url)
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
                return Ok(());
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

/// A queued message. Deviation messages carry their scan cycle; `None` (start, warnings) is never dropped.
pub struct Outgoing {
    pub cycle: Option<u64>,
    pub text: String,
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
            send_logged(&telegram, &notice, gap).await;
            dropped = 0;
        }
        send_logged(&telegram, &msg.text, gap).await;
    }
}

/// Telegram errors are logged, never fatal (FR-306); then wait `gap` (per-chat rate limit).
async fn send_logged(telegram: &Telegram, text: &str, gap: Duration) {
    if let Err(e) = telegram.send(text).await {
        eprintln!("{e:#}");
    }
    tokio::time::sleep(gap).await;
}

#[cfg(test)]
mod tests {
    use alloy::primitives::{Address, U256};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::scan::valuation::VenuePrice;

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
        }
    }

    fn deviation(suspect: bool) -> Deviation {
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
            suspect,
        }
    }

    #[test]
    fn message_has_asset_spread_and_both_sides() {
        let m = format_deviation(&deviation(false));
        let first = m.lines().next().unwrap();
        assert_eq!(first, "UNI lệch 3.03% · khác chain");
        for part in [
            "Rẻ: Base · Uniswap v3 · 0.3%",
            "UNI/WETH @ 5.94 USD · TVL 238,800 USD",
            &format!("pool {} · block 10", Address::with_last_byte(1)),
            "Đắt: Ethereum · PancakeSwap v3 · 0.25%",
            "UNI/USDC @ 6.12 USD · TVL 612,000 USD",
            &format!("pool {} · block 20", Address::with_last_byte(2)),
        ] {
            assert!(m.contains(part), "missing {part:?} in\n{m}");
        }
        assert!(!m.contains("suspect"));
        let mut same = deviation(true);
        same.kind = DeviationKind::SameChain;
        let m = format_deviation(&same);
        assert!(
            m.starts_with("UNI lệch 3.03% · cùng chain\n⚠ suspect"),
            "{m}"
        );
    }

    /// Serve one canned response per request; return the raw requests received.
    async fn mock(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = tokio::spawn(async move {
            let mut seen = Vec::new();
            for (status, body) in responses {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = sock.read(&mut chunk).await.unwrap();
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                seen.push(String::from_utf8_lossy(&buf).to_string());
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(reply.as_bytes()).await.unwrap();
            }
            seen
        });
        (base, handle)
    }

    fn client() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }

    #[tokio::test]
    async fn sends_json_to_bot_endpoint() {
        let (base, server) = mock(vec![(200, r#"{"ok":true}"#)]).await;
        Telegram::new(client(), &base, "123:SECRET", "42")
            .send("hello")
            .await
            .unwrap();
        let req = &server.await.unwrap()[0];
        assert!(req.starts_with("POST /bot123:SECRET/sendMessage "), "{req}");
        let body: serde_json::Value =
            serde_json::from_str(req.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["chat_id"], "42");
        assert_eq!(body["text"], "hello");
    }

    #[tokio::test]
    async fn retries_after_429() {
        let (base, server) = mock(vec![
            (429, r#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 1","parameters":{"retry_after":1}}"#),
            (200, r#"{"ok":true}"#),
        ])
        .await;
        let started = std::time::Instant::now();
        Telegram::new(client(), &base, "t", "1")
            .send("x")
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
            .send("x")
            .await
            .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("chat not found"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
        // Connection failure: reqwest errors carry the URL unless stripped.
        let err = Telegram::new(client(), "http://127.0.0.1:9", "123:SECRET", "1")
            .send("x")
            .await
            .unwrap_err();
        assert!(!format!("{err:#}").contains("SECRET"), "{err:#}");
    }

    #[tokio::test]
    async fn sender_drops_stale_cycles_and_reports_it() {
        let ok = r#"{"ok":true}"#;
        let (base, server) = mock(vec![(200, ok), (200, ok), (200, ok)]).await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let msg = |cycle, text: &str| Outgoing {
            cycle,
            text: text.into(),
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

    #[test]
    fn startup_message_lists_interval_and_thresholds() {
        let mut c = ScanConfig::default_config();
        let m = format_startup(&c);
        for part in [
            "7 chain (arbitrum, avalanche, base, bnb, ethereum, optimism, polygon)",
            "11 venue",
            "mỗi 10 phút",
            "lệch ≥ 0.50%",
            "TVL ≥ 50,000 USD hai bên",
            "suspect > 50.00%",
        ] {
            assert!(m.contains(part), "missing {part:?} in {m}");
        }
        c.settings.watch_interval_secs = 90;
        assert!(format_startup(&c).contains("mỗi 90 giây"));
        c.settings.watch_interval_secs = 3_600;
        assert!(format_startup(&c).contains("mỗi 60 phút"));
    }
}
