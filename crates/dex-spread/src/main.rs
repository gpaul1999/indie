mod cex;
mod config;
mod dex;
mod execute;
mod fees;
mod format;
mod notify;
mod price;
mod probe;
mod profit;
mod scan;
mod spread;
#[cfg(test)]
mod test_http;
mod wallet;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use alloy::providers::{DynProvider, Provider, ProviderBuilder};
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use futures::future::join_all;

use config::{Config, Token, Venue};
use format::{AssetGroup, Row, render};
use spread::Observation;

/// Read-only monitor of one asset's price spread across DEXes on several EVM chains.
/// Without a subcommand: fetch once, print the table and exit.
#[derive(Parser)]
#[command(version)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Scan token lists across chains and DEXes for price deviations.
    Scan(scan::config::ScanArgs),
    /// Scan every `settings.watch_interval_secs` and send each deviation to Telegram
    /// (env TELEGRAM_BOT_TOKEN, TELEGRAM_CHAT_ID). The --config file is re-read every cycle.
    Watch(WatchArgs),
}

/// `watch` options: every other setting comes from the config file, which is re-read each cycle,
/// so no CLI value can shadow a later edit (specs/003-telegram-watch FR-304).
#[derive(clap::Args)]
struct WatchArgs {
    /// Scan config TOML, re-read every cycle [default: built-in config/scan.toml]
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Token list JSON (Token Lists format); repeatable; replaces the built-in lists
    #[arg(long = "token-list", value_name = "PATH")]
    token_list: Vec<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::dotenv().ok();
    let args = Args::parse();
    match args.command {
        Some(Command::Scan(scan_args)) => std::process::exit(run_scan(scan_args).await),
        Some(Command::Watch(scan_args)) => std::process::exit(run_watch(scan_args).await),
        None => {}
    }

    let mut config = Config::default_config();
    config.apply_rpc_overrides(|key| std::env::var(key).ok());

    let mut providers = BTreeMap::new();
    for (key, chain) in &config.chains {
        let url = chain
            .rpc_url
            .parse()
            .with_context(|| format!("chains.{key}.rpc_url: invalid URL"))?;
        providers.insert(
            key.as_str(),
            ProviderBuilder::new().connect_http(url).erased(),
        );
    }

    let timeout = Duration::from_secs(config.settings.timeout_secs);
    let groups = fetch_all(&config, &providers, timeout).await;
    print!(
        "{}",
        render(&header(), &groups, std::io::stdout().is_terminal())
    );
    Ok(())
}

/// Query every asset × venue concurrently; each query is bounded by `timeout`.
async fn fetch_all(
    config: &Config,
    providers: &BTreeMap<&str, DynProvider>,
    timeout: Duration,
) -> Vec<AssetGroup> {
    let mut groups = Vec::new();
    let mut queries = Vec::new();
    for (asset, tokens) in &config.assets {
        let mut rows = Vec::new();
        for venue in &config.venues {
            let (Some(token), Some(chain)) =
                (tokens.get(&venue.chain), config.chains.get(&venue.chain))
            else {
                continue;
            };
            rows.push(Row {
                venue: format!("{} · {}", venue.name, chain.name),
                pair: format!("{}/{}", token.symbol, chain.quote.symbol),
                observation: Observation::Pending,
            });
            let provider = &providers[venue.chain.as_str()];
            queries.push(query(
                provider,
                &chain.rpc_url,
                venue,
                token,
                &chain.quote,
                timeout,
            ));
        }
        groups.push(AssetGroup {
            asset: asset.clone(),
            rows,
        });
    }

    let mut results = join_all(queries).await.into_iter();
    for row in groups.iter_mut().flat_map(|g| g.rows.iter_mut()) {
        row.observation = results.next().expect("one result per row");
    }
    groups
}

async fn query(
    provider: &DynProvider,
    rpc_url: &str,
    venue: &Venue,
    asset: &Token,
    quote: &Token,
    timeout: Duration,
) -> Observation {
    let read = async {
        let Some(pool) = dex::discover_pool(provider, venue, asset, quote).await? else {
            return Ok(None);
        };
        dex::read_price(provider, venue.kind, &pool, asset.decimals, quote.decimals)
            .await
            .map(Some)
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(Ok(Some(price))) => Observation::Fresh {
            price,
            at: Instant::now(),
        },
        Ok(Ok(None)) => Observation::NoPool,
        Ok(Err(e)) => Observation::Unavailable {
            // At most 60 characters so the table stays readable.
            reason: format::first_line(&scan::redact_url(&e.to_string(), rpc_url), 60),
        },
        Err(_) => Observation::Unavailable {
            reason: "timeout".into(),
        },
    }
}

fn header() -> String {
    header_at(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    )
}

/// `Updated HH:MM:SS UTC` for a Unix time in seconds.
fn header_at(unix_secs: u64) -> String {
    let secs = unix_secs % 86_400;
    format!(
        "Updated {:02}:{:02}:{:02} UTC",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// `dex-spread scan` (contracts/cli-scan.md); returns the process exit code.
async fn run_scan(args: scan::config::ScanArgs) -> i32 {
    let (config, lists) = match load_scan_inputs(&args) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("error: {e:#}");
            return 2;
        }
    };
    let report = scan::run(&config, &lists, |_, _| {}).await;
    print!(
        "{}",
        scan::report::render_terminal(&report, report.settings.top)
    );
    match write_scan_files(&report) {
        Ok((csv, json)) => println!("Saved {} and {}", csv.display(), json.display()),
        Err(e) => {
            eprintln!("error: cannot write output files: {e:#}");
            return 1;
        }
    }
    if !report
        .chains
        .iter()
        .any(|c| c.status == scan::report::ChainStatus::Ok)
    {
        eprintln!("error: no chain could be scanned");
        return 1;
    }
    0
}

/// Write the CSV and JSON files of a scan into `out_dir` (created if missing); never overwrites.
fn write_scan_files(report: &scan::report::ScanReport) -> Result<(PathBuf, PathBuf)> {
    let dir = &report.settings.out_dir;
    std::fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
    let (csv, json) = scan::report::unique_paths(dir, report.started_at);
    let create = |path: &PathBuf| {
        File::create_new(path)
            .map(BufWriter::new)
            .with_context(|| format!("{}", path.display()))
    };
    scan::report::write_csv(report, create(&csv)?)?;
    scan::report::write_json(report, create(&json)?)?;
    Ok((csv, json))
}

/// Config (file or built-in) with env and CLI overrides applied and validated, plus the token lists.
fn load_scan_inputs(
    args: &scan::config::ScanArgs,
) -> Result<(scan::config::ScanConfig, Vec<scan::tokens::TokenList>)> {
    let mut config = match &args.config {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("--config {}", path.display()))?;
            scan::config::ScanConfig::from_toml(&text)
                .with_context(|| format!("--config {}", path.display()))?
        }
        None => scan::config::ScanConfig::default_config(),
    };
    config.apply_rpc_overrides(|key| std::env::var(key).ok());
    config.apply_overrides(args)?;
    config.validate()?;
    let lists = if args.token_list.is_empty() {
        scan::tokens::embedded_lists()
    } else {
        args.token_list
            .iter()
            .map(|path| {
                std::fs::read_to_string(path)
                    .map_err(anyhow::Error::from)
                    .and_then(|json| scan::tokens::parse_list(&json))
                    .with_context(|| format!("--token-list {}", path.display()))
            })
            .collect::<Result<_>>()?
    };
    Ok((config, lists))
}

const TELEGRAM_API: &str = "https://api.telegram.org";
const TELEGRAM_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Telegram allows about one message per second per chat.
const TELEGRAM_MESSAGE_GAP: Duration = Duration::from_millis(1100);

/// `dex-spread watch` (specs/003-telegram-watch): runs until killed; returns an exit code only on
/// startup errors (2 = invalid options/config/credentials, 1 = HTTP client could not be built).
async fn run_watch(args: WatchArgs) -> i32 {
    let args = scan::config::ScanArgs {
        config: args.config,
        token_list: args.token_list,
        ..Default::default()
    };
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
    let (Some(token), Some(chat_id)) = (env("TELEGRAM_BOT_TOKEN"), env("TELEGRAM_CHAT_ID")) else {
        eprintln!("error: set TELEGRAM_BOT_TOKEN and TELEGRAM_CHAT_ID");
        return 2;
    };
    let (mut config, mut lists) = match load_scan_inputs(&args) {
        Ok(inputs) => inputs,
        Err(e) => {
            eprintln!("error: {e:#}");
            return 2;
        }
    };
    let client = match reqwest::Client::builder()
        .timeout(TELEGRAM_REQUEST_TIMEOUT)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: HTTP client: {e}");
            return 1;
        }
    };
    // Override only for tests or a self-hosted Bot API server.
    let api = env("TELEGRAM_API_URL").unwrap_or_else(|| TELEGRAM_API.to_string());
    // Bridge quotes for the profit estimate (specs/004); `LIFI_API_URL` only for tests, the optional
    // `LIFI_API_KEY` raises LI.FI's rate limit and is never logged.
    let lifi = fees::Lifi {
        client: client.clone(),
        base_url: env("LIFI_API_URL").unwrap_or_else(|| fees::LIFI_API.to_string()),
        api_key: env("LIFI_API_KEY"),
    };
    let telegram = notify::Telegram::new(client.clone(), &api, &token, &chat_id);

    // Messages queue here and go out ≥ 1.1 s apart while the scan keeps running; messages of an
    // older cycle still queued when a new cycle starts are dropped (the new cycle resends them).
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let cycle = Arc::new(AtomicU64::new(0));
    tokio::spawn(notify::run_sender(
        telegram,
        rx,
        cycle.clone(),
        TELEGRAM_MESSAGE_GAP,
    ));
    let always = |text: String| notify::Outgoing {
        cycle: None,
        text,
        reply_key: None,
        reply_to_key: None,
        buttons: vec![],
        silent: false,
    };

    let _ = tx.send(always(notify::format_startup(&config)));

    // specs/006: exchange prices, CEX route and DEX↔CEX pairs, observe only. Optional read-only keys
    // come from env; `CEX_API_URL` only for tests.
    let cex = (!config.cex.enabled.is_empty()).then(|| {
        Arc::new(cex::Cex {
            client: cex::CexClient::new(client.clone(), env("CEX_API_URL"), env),
            book: Default::default(),
        })
    });
    let mut coins_read: Option<Instant> = None;

    // Automatic trading (specs/005): signing needs the one wallet key, read once from env (or `.env`) and
    // never printed. `dry_run` also works watch-only from the public `WALLET_ADDRESS` (FR-501). Without
    // either, `execution.mode` other than "off" only produces a notice.
    let wallet = match (env("WALLET_PRIVATE_KEY"), env("WALLET_ADDRESS")) {
        (Some(k), _) => Some(wallet::Wallet::from_key(&k)),
        (None, Some(a)) => Some(wallet::Wallet::watch_only(&a)),
        (None, None) => None,
    };
    let executor = match wallet {
        Some(Ok(w)) => {
            let ex = Arc::new(execute::Executor::new(w, lifi.clone(), tx.clone(), &config));
            let updates = notify::Telegram::new(client, &api, &token, &chat_id);
            tokio::spawn(ex.clone().run_updates(updates));
            let _ = tx.send(always(format!(
                "🤖 Giao dịch tự động: execution.mode = \"{}\" · ví {}{}. Lệnh: /status /pause /resume",
                config.execution.mode.name(),
                ex.address(),
                if ex.can_sign() { "" } else { " (chỉ đọc, chỉ dry_run)" }
            )));
            Some(ex)
        }
        Some(Err(e)) => {
            eprintln!("error: {e}");
            return 2;
        }
        None => {
            if config.execution.mode != scan::config::ExecutionMode::Off {
                let _ = tx.send(always(
                    "⚠ execution.mode khác \"off\" nhưng chưa có WALLET_PRIVATE_KEY (hoặc WALLET_ADDRESS cho dry_run): không giao dịch."
                        .into(),
                ));
            }
            None
        }
    };

    let mut n = 0;
    loop {
        n += 1;
        cycle.store(n, Ordering::Relaxed);
        let started = Instant::now();
        if let Some(c) = &cex {
            let refresh = Duration::from_secs(config.cex.refresh_secs);
            if coins_read.is_none_or(|t| t.elapsed() >= refresh) {
                c.refresh_coins(&config).await;
                if coins_read.is_none() {
                    let book = c.book.read().expect("cex book lock");
                    let lines = cex::status_lines(&book, &c.client).join("\n");
                    let _ = tx.send(always(format!("🏦 Dữ liệu sàn (chỉ quan sát):\n{lines}")));
                }
                coins_read = Some(Instant::now());
            }
            // Prices for the DEX pairs found during this scan.
            c.refresh_tickers(&config).await;
        }
        // Gas per chain is read at most once per cycle and shared by the cycle's estimates.
        let estimates =
            Arc::new(profit::Context::new(config.clone(), lifi.clone()).with_cex(cex.clone()));
        let mut native_all = std::collections::BTreeMap::new();
        let report = scan::run(&config, &lists, |batch, native_by_chain| {
            native_all.clone_from(native_by_chain);
            for d in &batch {
                // Only pairs worth acting on reach the chat: the profit estimate (specs/004, live
                // quotes, gas and bridge) runs in the background, and a profitable or blocked pair gets
                // one message, the deviation with its estimate. Trade messages reply to it.
                let (estimates, tx, d, native_usd, executor) = (
                    estimates.clone(),
                    tx.clone(),
                    d.clone(),
                    native_by_chain.clone(),
                    executor.clone(),
                );
                tokio::spawn(async move {
                    let estimate = profit::estimate(&estimates, &d, &native_usd).await;
                    // A blocked asset (taxed, honeypot, refused by LI.FI) is shown with why it is skipped.
                    if estimate.is_profitable() || estimate.blocked.is_some() {
                        let _ = tx.send(notify::Outgoing {
                            cycle: Some(n),
                            text: notify::format_opportunity(&d, &estimate),
                            reply_key: Some(notify::reply_key(&d)),
                            reply_to_key: None,
                            buttons: vec![],
                            silent: false,
                        });
                    }
                    // Execution (specs/005) acts only on complete estimates; it re-checks everything.
                    if let Some(ex) = executor {
                        ex.consider(&estimates.config, &d, &estimate, &native_usd)
                            .await;
                    }
                });
            }
        })
        .await;
        let ok = report
            .chains
            .iter()
            .filter(|c| c.status == scan::report::ChainStatus::Ok)
            .count();
        eprintln!(
            "{} cycle done in {}s: {ok}/{} chains ok, {} deviations estimated",
            scan::report::utc(report.finished_at),
            started.elapsed().as_secs(),
            report.chains.len(),
            report.deviations.len()
        );
        // DEX↔CEX pairs (specs/006 FR-606) on fresh exchange prices, once every chain is read.
        let mut dex_cex = None;
        if let Some(c) = &cex {
            c.refresh_tickers(&config).await;
            let found = {
                let book = c.book.read().expect("cex book lock");
                cex::opportunity::candidates(
                    &report.venue_prices,
                    &book,
                    &config.settings,
                    &config.cex,
                )
            };
            dex_cex = Some(found.len());
            let native_all = Arc::new(native_all);
            for cd in found {
                let (estimates, tx, native_usd) =
                    (estimates.clone(), tx.clone(), native_all.clone());
                tokio::spawn(async move {
                    let est = profit::estimate_dex_cex(&estimates, &cd, &native_usd).await;
                    if est.is_profitable() || est.blocked.is_some() {
                        let taker = estimates.config.cex.taker_fee_bps;
                        let _ = tx.send(notify::Outgoing {
                            cycle: Some(n),
                            ..always(notify::format_dex_cex(&cd, &est, taker))
                        });
                    }
                });
            }
        }
        if ok == 0 {
            let _ = tx.send(always(format!(
                "⚠ dex-spread: không quét được chain nào lúc {} (RPC lỗi?). Job vẫn chạy tiếp.",
                scan::report::utc(report.finished_at)
            )));
        }

        let interval = Duration::from_secs(config.settings.watch_interval_secs);
        let wait = interval.saturating_sub(started.elapsed());
        // Silent "still running" line: profitable pairs are rare, so the chat shows the job is alive.
        let next = jiff::Timestamp::now()
            .checked_add(wait)
            .unwrap_or_else(|_| jiff::Timestamp::now());
        let _ = tx.send(notify::Outgoing {
            silent: true,
            ..always(notify::format_cycle_done(
                n,
                ok,
                report.chains.len(),
                report.deviations.len(),
                dex_cex,
                next,
            ))
        });
        tokio::time::sleep(wait).await;
        // Pick up config edits without a restart; keep the last valid config on error.
        match load_scan_inputs(&args) {
            Ok((c, l)) => (config, lists) = (c, l),
            Err(e) => eprintln!("config reload failed, keeping the previous config: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_takes_settings_only_from_the_config_file() {
        let args = Args::try_parse_from([
            "dex-spread",
            "watch",
            "--config",
            "a.toml",
            "--token-list",
            "l.json",
        ])
        .unwrap();
        assert!(matches!(args.command, Some(Command::Watch(_))));
        // Thresholds, chains, top and out would silently override the file on every reload.
        for flag in [
            ["--min-spread-bps", "10"],
            ["--min-tvl-usd", "1"],
            ["--chains", "base"],
            ["--top", "5"],
            ["--out", "x"],
        ] {
            assert!(
                Args::try_parse_from(["dex-spread", "watch", flag[0], flag[1]]).is_err(),
                "watch should reject {}",
                flag[0]
            );
        }
        // scan keeps all its options.
        assert!(
            Args::try_parse_from(["dex-spread", "scan", "--min-spread-bps", "10", "--top", "5"])
                .is_ok()
        );
    }

    #[test]
    fn header_shows_utc_time_of_day() {
        assert_eq!(header_at(0), "Updated 00:00:00 UTC");
        assert_eq!(header_at(3_661), "Updated 01:01:01 UTC");
        assert_eq!(header_at(86_400 * 20_000 + 86_399), "Updated 23:59:59 UTC");
    }
}
