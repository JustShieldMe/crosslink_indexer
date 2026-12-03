//! Roster snapshots: stake, seat, finalizer address and reward bank.
//!
//! `get_tfl_roster_with_addresses` (v18) fills in each finalizer's `zfinv1`
//! address once the chain has revealed it; older nodes only have
//! `get_tfl_roster_zats`, whose `finalizer_address` is always null. Reward
//! banks come from `getfinalizerrewardbalance`. Keys are stored raw, matching
//! the fat pointers and staking actions; v20 prints roster keys byte-reversed,
//! so they are put back through [Rpc::key_from_rpc]. The reward-bank query is
//! given the key exactly as the roster printed it, which is the form the same
//! node takes.

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::collections::HashSet;

use crate::rpc::Rpc;

/// Seats in the active roster on the featurenet (`active_roster_max_n` in
/// zcash_primitives `bft.rs`). Only these finalizers vote.
pub const SEATS: usize = 12;

pub struct Member {
    pub pub_key: Vec<u8>,
    pub voting_power: u64,
    pub finalizer_address: Option<String>,
    pub reward_bank_zats: Option<u64>,
}

pub struct Snapshot {
    pub pow_height: u32,
    pub time: i64,
    /// Sorted by voting power, largest first: index + 1 is the seat.
    pub members: Vec<Member>,
}

impl Snapshot {
    pub fn seated_power(&self) -> u64 {
        self.members.iter().take(SEATS).map(|m| m.voting_power).sum()
    }
    pub fn keys(&self) -> HashSet<Vec<u8>> {
        self.members.iter().map(|m| m.pub_key.clone()).collect()
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn fetch(rpc: &Rpc) -> Result<Snapshot> {
    let roster = match rpc.call("get_tfl_roster_with_addresses", serde_json::json!([])) {
        Ok(v) if v.is_array() => v,
        _ => rpc.call("get_tfl_roster_zats", serde_json::json!([]))?,
    };
    let mut members = Vec::new();
    for m in roster.as_array().context("roster RPC did not return a list")? {
        let key_hex = m.get("pub_key").and_then(|v| v.as_str()).context("roster member has no pub_key")?;
        let reward_bank_zats = rpc
            .call("getfinalizerrewardbalance", serde_json::json!([key_hex]))
            .ok()
            .and_then(|v| v.as_u64());
        members.push(Member {
            pub_key: rpc.key_from_rpc(key_hex)?,
            voting_power: m.get("voting_power").and_then(|v| v.as_u64()).unwrap_or(0),
            finalizer_address: m.get("finalizer_address").and_then(|v| v.as_str()).map(|s| s.to_string()),
            reward_bank_zats,
        });
    }
    members.sort_by(|a, b| b.voting_power.cmp(&a.voting_power));
    Ok(Snapshot { pow_height: rpc.block_count()?, time: now(), members })
}

pub fn store(conn: &mut Connection, s: &Snapshot) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO roster_snapshot
             (pow_height, time, pub_key, voting_power, finalizer_address, reward_bank_zats)
             VALUES (?1,?2,?3,?4,?5,?6)",
        )?;
        for m in &s.members {
            ins.execute(rusqlite::params![
                s.pow_height as i64, s.time, m.pub_key, m.voting_power as i64,
                m.finalizer_address, m.reward_bank_zats.map(|z| z as i64),
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The most recent stored snapshot, if any.
pub fn latest(conn: &Connection) -> Result<Option<Snapshot>> {
    let Some((pow_height, time)): Option<(i64, i64)> = conn
        .query_row("SELECT pow_height, time FROM roster_snapshot ORDER BY pow_height DESC LIMIT 1", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .ok()
    else {
        return Ok(None);
    };
    let members = conn
        .prepare(
            "SELECT pub_key, voting_power, finalizer_address, reward_bank_zats FROM roster_snapshot
             WHERE pow_height = ?1 ORDER BY voting_power DESC",
        )?
        .query_map([pow_height], |r| {
            Ok(Member {
                pub_key: r.get(0)?,
                voting_power: r.get::<_, i64>(1)? as u64,
                finalizer_address: r.get(2)?,
                reward_bank_zats: r.get::<_, Option<i64>>(3)?.map(|z| z as u64),
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Snapshot { pow_height: pow_height as u32, time, members }))
}

/// Latest stored snapshot, or a fresh one stored now when there is none.
pub fn latest_or_fetch(conn: &mut Connection, rpc: Option<&Rpc>) -> Result<Option<Snapshot>> {
    if let Some(s) = latest(conn)? {
        return Ok(Some(s));
    }
    let Some(rpc) = rpc else { return Ok(None) };
    let s = fetch(rpc)?;
    store(conn, &s)?;
    Ok(Some(s))
}

pub fn print(s: &Snapshot) {
    let total = s.seated_power().max(1);
    println!("roster at PoW {} ({} entries, {} seats)\n", s.pow_height, s.members.len(), SEATS);
    println!("{:>4}  {:<18} {:>14} {:>7} {:>12}  address", "seat", "finalizer", "power (cTAZ)", "share", "bank (cTAZ)");
    for (i, m) in s.members.iter().enumerate() {
        let seat = if i < SEATS { format!("{}", i + 1) } else { "-".into() };
        let share = if i < SEATS { format!("{:.2}%", m.voting_power as f64 / total as f64 * 100.0) } else { String::new() };
        println!(
            "{seat:>4}  {:<18} {:>14.2} {share:>7} {:>12}  {}",
            crate::short_key(&m.pub_key),
            m.voting_power as f64 / 1e8,
            m.reward_bank_zats.map(|z| format!("{:.2}", z as f64 / 1e8)).unwrap_or_else(|| "?".into()),
            m.finalizer_address.as_deref().unwrap_or("(not revealed)"),
        );
    }
    let mut acc = 0u64;
    let nakamoto = s.members.iter().take(SEATS).position(|m| {
        acc += m.voting_power;
        acc * 3 > total
    });
    if let Some(n) = nakamoto {
        println!("\n{} finalizer(s) hold more than 1/3 of seated power and can halt finality.", n + 1);
    }
}
