//! crosslink-indexer -- analytics indexer for a Crosslink node.
//!
//! Everything comes over the node's JSON-RPC:
//!   * mining, staking actions and BFT certificates -- one pass over the PoW
//!     chain (`pow`); staking actions are decoded from raw VCrosslink bytes and
//!     certificates from the fat pointer in each header
//!   * roster, reward banks and bond values -- snapshots (`roster`, `bonds`)
//! See README.md for the data model.

mod bonds;
mod dashboard;
mod db;
mod fatptr;
mod finalizers;
mod pow;
mod roster;
mod rpc;
mod schedule;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "crosslink-indexer", version, about)]
struct Cli {
    /// SQLite database to write to.
    #[arg(long, default_value = "crosslink.sqlite", global = true)]
    db: String,

    /// Node JSON-RPC endpoint.
    #[arg(long, default_value = "http://127.0.0.1:8232/", global = true)]
    rpc: String,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index PoW blocks, staking actions and BFT certificates up to the
    /// finalized height.
    Pow {
        /// First height to index. Defaults to resuming where the last run stopped.
        #[arg(long)]
        from: Option<u32>,
        /// Last height to index. Defaults to the finalized height; never past it.
        #[arg(long)]
        to: Option<u32>,
        /// Blocks per SQLite transaction.
        #[arg(long, default_value_t = 500)]
        batch: u32,
        /// Parallel RPC fetches.
        #[arg(long, default_value_t = 8)]
        threads: usize,
        #[arg(long)]
        quiet: bool,
    },
    /// Snapshot the roster: stake, seat, finalizer address and reward bank.
    Roster,
    /// Rebuild bonds from staking actions and refresh their value from the node.
    Bonds {
        /// Skip getbondinfo; only rebuild from indexed actions.
        #[arg(long)]
        no_rpc: bool,
        /// Show one bond's full history instead (raw bond key hex).
        #[arg(long)]
        key: Option<String>,
        #[arg(long, default_value_t = 8)]
        threads: usize,
    },
    /// Per-finalizer reliability from certificate signatures.
    Finalizers {
        /// Days of certificates to score.
        #[arg(long, default_value_t = 7.0)]
        days: f64,
        /// Shortest run of missed certificates that counts as an outage.
        #[arg(long, default_value_t = 15)]
        outage_minutes: i64,
        /// Only list seated finalizers silent this many minutes; exit 2 if any.
        #[arg(long)]
        alert_minutes: Option<i64>,
    },
    /// Detail for one finalizer (key in either byte order).
    Finalizer { key: String },
    /// Staking window, network upgrades, end of support and slashforks.
    Calendar,
    /// Bonds that a scheduled slashfork will burn.
    Slash,
    /// Write a self-contained HTML board.
    Dashboard {
        #[arg(long, default_value = "dashboard.html")]
        out: PathBuf,
    },
    /// Print a summary of what is indexed.
    Stats,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut conn = db::open(&cli.db).with_context(|| format!("opening {}", cli.db))?;
    let client = rpc::Rpc::new(&cli.rpc);

    match cli.cmd {
        Cmd::Pow { from, to, batch, threads, quiet } => {
            pow::rewind_orphans(&mut conn, &client)?;
            let finalized = client.finalized_height()?;
            let from = match from {
                Some(f) => f,
                None => db::meta_get(&conn, "pow_indexed_through")?
                    .and_then(|s| s.parse::<u32>().ok())
                    .map(|h| h + 1)
                    .unwrap_or(0),
            };
            let to = to.unwrap_or(finalized).min(finalized);
            if from > to {
                println!("nothing to do: already indexed through {to} (finalized {finalized})");
            } else {
                println!("indexing PoW blocks {from}..={to} (finalized {finalized})");
                let (blocks, actions) = pow::index(&mut conn, &client, from, to, batch, threads, quiet)?;
                println!("indexed {blocks} blocks, found {actions} staking actions");
            }
            let snap = roster::latest_or_fetch(&mut conn, Some(&client))?;
            let keys = snap.map(|s| s.keys()).unwrap_or_default();
            let moved = pow::normalize_signers(&mut conn, &keys)?;
            if moved > 0 {
                println!("put {moved} byte-reversed signer entries back in roster order");
            }
        }
        Cmd::Roster => {
            let s = roster::fetch(&client)?;
            roster::store(&mut conn, &s)?;
            roster::print(&s);
        }
        Cmd::Bonds { no_rpc, key, threads } => {
            if let Some(k) = key {
                bonds::print_history(&conn, &hex::decode(k.trim()).context("bond key must be hex")?)?;
                return Ok(());
            }
            let n = bonds::rebuild(&mut conn)?;
            println!("rebuilt {n} bonds from staking actions");
            if !no_rpc {
                let m = bonds::refresh(&mut conn, &client, threads)?;
                println!("refreshed {m} bonds from getbondinfo\n");
            }
            bonds::print_summary(&conn, now())?;
        }
        Cmd::Finalizers { days, outage_minutes, alert_minutes } => {
            let snap = roster::latest_or_fetch(&mut conn, Some(&client))?;
            let b = finalizers::board(&conn, days, outage_minutes * 60, snap.as_ref())?;
            match alert_minutes {
                Some(m) => {
                    let silent = finalizers::alerts(&b, m);
                    for r in &silent {
                        println!(
                            "SILENT seat {} {} last signed {}",
                            r.seat.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                            short_key(&r.key),
                            r.last_signed.map(|t| format!("{} UTC", schedule::utc(t))).unwrap_or_else(|| "never".into()),
                        );
                    }
                    if !silent.is_empty() {
                        std::process::exit(2);
                    }
                    println!("all seated finalizers signed within {m} minutes of {} UTC", schedule::utc(b.to_time));
                }
                None => finalizers::print(&b),
            }
        }
        Cmd::Finalizer { key } => finalizer(&conn, &key)?,
        Cmd::Calendar => {
            let (tip, time) = tip(&client)?;
            schedule::print_calendar(tip, time);
        }
        Cmd::Slash => {
            let snap = roster::latest_or_fetch(&mut conn, Some(&client))?;
            let (tip, time) = tip(&client)?;
            if schedule::SLASHFORKS.is_empty() {
                println!("no slashfork is scheduled (v20 ships none)");
            }
            schedule::print_slash(&conn, snap.as_ref(), tip, time)?;
        }
        Cmd::Dashboard { out } => {
            let snap = roster::latest_or_fetch(&mut conn, Some(&client))?;
            let (tip, time) = tip(&client)?;
            let finalized = client.finalized_height()?;
            let html = dashboard::render(&conn, snap.as_ref(), tip, time, finalized)?;
            std::fs::write(&out, html)?;
            println!("wrote {}", out.display());
        }
        Cmd::Stats => stats(&conn)?,
    }
    Ok(())
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn tip(client: &rpc::Rpc) -> Result<(u32, i64)> {
    let tip = client.block_count()?;
    let time = client
        .block_verbose(tip)
        .ok()
        .and_then(|b| b.get("time").and_then(|t| t.as_i64()))
        .unwrap_or_else(now);
    Ok((tip, time))
}

/// Keys and txids are stored RAW. Up to v19 the roster RPCs, getbondinfo and
/// getfinalizerrewardbalance printed and took keys in that raw order; from v20
/// every RPC, log and the wallet shows keys reversed (see Rpc::keys_reversed).
/// Txids: every RPC shows the reverse of the stored bytes.
///
/// Printed keys use the node's display order (byte-reversed), as v20's RPCs,
/// logs, wallet and GUI show them; the database keeps them raw.
pub fn short_key(raw: &[u8]) -> String {
    let h = rev_hex(raw);
    if h.len() < 16 { h } else { format!("{}…{}", &h[..8], &h[h.len() - 6..]) }
}

pub fn rev_hex(raw: &[u8]) -> String {
    let mut b = raw.to_vec();
    b.reverse();
    hex::encode(b)
}

fn scalar(conn: &rusqlite::Connection, sql: &str) -> Result<i64> {
    Ok(conn.query_row(sql, [], |r| r.get::<_, Option<i64>>(0))?.unwrap_or(0))
}

fn stats(conn: &rusqlite::Connection) -> Result<()> {
    println!("== BFT certificates (from fat pointers) ==");
    let n = scalar(conn, "SELECT COUNT(*) FROM cert")?;
    println!("  certificates     : {n}");
    if n > 0 {
        println!(
            "  BFT height range : {} .. {}",
            scalar(conn, "SELECT MIN(bft_height) FROM cert")?,
            scalar(conn, "SELECT MAX(bft_height) FROM cert")?
        );
        println!("  signatures       : {}", scalar(conn, "SELECT COUNT(*) FROM cert_signer")?);
        println!("  distinct signers : {}", scalar(conn, "SELECT COUNT(DISTINCT pub_key) FROM cert_signer")?);
        println!("  byte-reversed    : {}", scalar(conn, "SELECT COUNT(*) FROM cert_signer WHERE reversed = 1")?);
    }

    println!("== PoW / mining ==");
    let b = scalar(conn, "SELECT COUNT(*) FROM pow_block")?;
    println!("  blocks           : {b}");
    if b > 0 {
        println!(
            "  height range     : {} .. {}",
            scalar(conn, "SELECT MIN(height) FROM pow_block")?,
            scalar(conn, "SELECT MAX(height) FROM pow_block")?
        );
        println!("  distinct miners  : {}", scalar(conn, "SELECT COUNT(DISTINCT miner_address) FROM pow_block")?);
    }

    println!("== Staking ==");
    let s = scalar(conn, "SELECT COUNT(*) FROM staking_action")?;
    println!("  actions          : {s}");
    if s > 0 {
        let mut st = conn.prepare(
            "SELECT kind_name, COUNT(*), COALESCE(SUM(amount_zats),0)
             FROM staking_action GROUP BY kind_name ORDER BY COUNT(*) DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })?;
        for row in rows {
            let (k, c, amt) = row?;
            println!("    {k:<40} {c:>7}  {:.4} ctaz", amt as f64 / 1e8);
        }
        // Anything consensus would reject is worth seeing, since the node
        // should never have accepted it.
        let mut st = conn.prepare("SELECT height, kind_name, txid FROM staking_action ORDER BY height")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?)))?;
        let bad: Vec<_> = rows.filter_map(|r| r.ok()).filter(|(h, k, _)| pow::outside_window(k, *h as u32)).collect();
        if !bad.is_empty() {
            println!("  NOTE: {} actions outside the staking window that consensus does not exempt", bad.len());
            for (h, k, txid) in bad.iter().take(5) {
                println!("    height {h} {k} {}", rev_hex(txid));
            }
        }
    }
    Ok(())
}

fn finalizer(conn: &rusqlite::Connection, key: &str) -> Result<()> {
    let given = hex::decode(key.trim()).context("finalizer key must be hex")?;
    anyhow::ensure!(given.len() == 32, "finalizer key must be 32 bytes, got {}", given.len());
    let mut reversed = given.clone();
    reversed.reverse();
    let count = |k: &Vec<u8>| -> Result<i64> {
        Ok(conn.query_row("SELECT COUNT(*) FROM cert_signer WHERE pub_key = ?1", [k], |r| r.get(0))?)
    };
    let raw = if count(&given)? > 0 || count(&reversed)? == 0 { given } else { reversed };
    println!("finalizer {}  (raw {})", rev_hex(&raw), hex::encode(&raw));

    let signed = count(&raw)?;
    if signed == 0 {
        println!("  never signed an indexed certificate");
        return Ok(());
    }
    let (first, last): (i64, i64) = conn.query_row(
        "SELECT MIN(bft_height), MAX(bft_height) FROM cert_signer WHERE pub_key = ?1",
        [&raw], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let eligible: i64 = conn.query_row(
        "SELECT COUNT(*) FROM cert WHERE bft_height BETWEEN ?1 AND ?2", [first, last], |r| r.get(0))?;
    println!("  signed BFT heights: {first} .. {last}");
    println!("  signed / seen     : {signed} / {eligible}  ({:.1}%)", signed as f64 / eligible as f64 * 100.0);
    let tip: i64 = scalar(conn, "SELECT MAX(bft_height) FROM cert")?;
    for window in [1000i64, 10_000] {
        let lo = (tip - window).max(first - 1);
        let e: i64 = conn.query_row("SELECT COUNT(*) FROM cert WHERE bft_height > ?1", [lo], |r| r.get(0))?;
        let sg: i64 = conn.query_row(
            "SELECT COUNT(*) FROM cert_signer WHERE pub_key = ?1 AND bft_height > ?2",
            rusqlite::params![&raw, lo], |r| r.get(0))?;
        if e > 0 {
            println!("  last {window:>6} heights: {sg}/{e}  ({:.1}%)", sg as f64 / e as f64 * 100.0);
        }
    }
    let (n, principal): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(COALESCE(rpc_amount_zats, principal_zats)),0) FROM bond
         WHERE target_finalizer = ?1 AND COALESCE(rpc_status, CASE state WHEN 'withdrawn' THEN 2 ELSE 0 END) IN (0,1)",
        [&raw], |r| Ok((r.get(0)?, r.get(1)?)))?;
    if n > 0 {
        println!("  live bonds        : {n}, {:.2} cTAZ (run `bonds` to refresh)", principal as f64 / 1e8);
    }
    Ok(())
}
