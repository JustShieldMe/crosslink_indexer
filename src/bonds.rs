//! Delegation bonds: lifecycle from staking actions, value from `getbondinfo`.
//!
//! Actions give a bond's history (who funded it, where it points, when it was
//! unbonded); only the node knows what it is worth now, because rewards grow
//! it without any transaction, and a slashfork burns it without one either.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashMap;

use crate::rpc::Rpc;

pub const STATUS_NAMES: [&str; 4] = ["active", "unbonding", "withdrawn", "burned"];

struct Bond {
    created_height: i64,
    created_txid: Vec<u8>,
    origin: &'static str,
    principal: i64,
    funder: Option<String>,
    target: Vec<u8>,
    retargets: i64,
    state: &'static str,
    last_action: i64,
    withdrawn: Option<i64>,
}

/// Rebuild `bond` from `staking_action`, keeping any getbondinfo results for
/// bonds whose last action has not moved since they were fetched.
pub fn rebuild(conn: &mut Connection) -> Result<usize> {
    let mut bonds: HashMap<Vec<u8>, Bond> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT bond_key, kind_name, height, txid, amount_zats, target_finalizer, to_finalizer, funder_address
             FROM staking_action ORDER BY height, tx_index",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            let key: Vec<u8> = r.get(0)?;
            let kind: String = r.get(1)?;
            let height: i64 = r.get(2)?;
            let amount: i64 = r.get(4)?;
            match kind.as_str() {
                "CreateNewDelegationBond" | "ConvertFinalizerRewardToDelegationBond" => {
                    let create = kind == "CreateNewDelegationBond";
                    bonds.insert(key, Bond {
                        created_height: height,
                        created_txid: r.get(3)?,
                        origin: if create { "create" } else { "convert" },
                        principal: amount,
                        funder: if create { r.get(7)? } else { Some("reward bank".into()) },
                        target: r.get::<_, Option<Vec<u8>>>(5)?.unwrap_or_default(),
                        retargets: 0,
                        state: "active",
                        last_action: height,
                        withdrawn: None,
                    });
                }
                other => {
                    let Some(b) = bonds.get_mut(&key) else { continue };
                    b.last_action = height;
                    match other {
                        "RetargetDelegationBond" => {
                            if let Some(t) = r.get::<_, Option<Vec<u8>>>(6)? {
                                b.target = t;
                            }
                            b.retargets += 1;
                        }
                        "BeginDelegationUnbonding" => b.state = "unbonding",
                        "WithdrawDelegationBond" => {
                            b.state = "withdrawn";
                            b.withdrawn = Some(amount);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let tx = conn.transaction()?;
    tx.execute_batch(
        "CREATE TEMP TABLE keep AS SELECT bond_key, rpc_amount_zats, rpc_status, rpc_last_action, rpc_checked_height, last_action_height FROM bond;
         DELETE FROM bond;",
    )?;
    {
        let mut ins = tx.prepare(
            "INSERT INTO bond (bond_key, created_height, created_txid, origin, principal_zats, funder_address,
                               target_finalizer, retargets, state, last_action_height, withdrawn_zats)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        )?;
        for (k, b) in &bonds {
            ins.execute(rusqlite::params![
                k, b.created_height, b.created_txid, b.origin, b.principal, b.funder,
                b.target, b.retargets, b.state, b.last_action, b.withdrawn,
            ])?;
        }
    }
    tx.execute_batch(
        "UPDATE bond SET (rpc_amount_zats, rpc_status, rpc_last_action, rpc_checked_height) =
           (SELECT k.rpc_amount_zats, k.rpc_status, k.rpc_last_action, k.rpc_checked_height FROM keep k
            WHERE k.bond_key = bond.bond_key AND k.last_action_height = bond.last_action_height);
         DROP TABLE keep;",
    )?;
    tx.commit()?;
    Ok(bonds.len())
}

/// Ask the node what each bond is worth now. Withdrawn bonds are fetched once
/// and then left alone; every other bond is refreshed each run, since rewards
/// and slashes change them without a transaction.
pub fn refresh(conn: &mut Connection, rpc: &Rpc, threads: usize) -> Result<usize> {
    let keys: Vec<Vec<u8>> = conn
        .prepare("SELECT bond_key FROM bond WHERE NOT (state = 'withdrawn' AND rpc_status IS NOT NULL)")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let tip = rpc.block_count()?;
    let chunk = keys.len().div_ceil(threads.max(1)).max(1);
    let results: Vec<(Vec<u8>, serde_json::Value)> = std::thread::scope(|s| {
        let handles: Vec<_> = keys
            .chunks(chunk)
            .map(|c| {
                s.spawn(move || {
                    c.iter()
                        .map(|k| Ok((k.clone(), rpc.call("getbondinfo", serde_json::json!([rpc.key_param(k)?]))?)))
                        .collect::<Result<Vec<_>>>()
                })
            })
            .collect();
        let mut out = Vec::new();
        for h in handles {
            out.extend(h.join().map_err(|_| anyhow::anyhow!("getbondinfo thread panicked"))??);
        }
        Ok::<_, anyhow::Error>(out)
    })?;
    let tx = conn.transaction()?;
    {
        let mut up = tx.prepare(
            "UPDATE bond SET rpc_amount_zats = ?2, rpc_status = ?3, rpc_last_action = ?4, rpc_checked_height = ?5
             WHERE bond_key = ?1",
        )?;
        for (k, v) in &results {
            up.execute(rusqlite::params![
                k,
                v.get("amount").and_then(|x| x.as_i64()),
                v.get("status").and_then(|x| x.as_i64()),
                v.get("last_action_height").and_then(|x| x.as_i64()),
                tip as i64,
            ])?;
        }
    }
    tx.commit()?;
    Ok(results.len())
}

/// Per-finalizer bond totals: what has been staked to it and what that stake
/// has grown to.
pub struct FinalizerBonds {
    pub target: Vec<u8>,
    pub live_bonds: i64,
    pub principal: i64,
    pub value: i64,
    /// Annualised growth of value over principal, weighted by principal and
    /// time held. None when no live bond has a fetched value.
    pub apr: Option<f64>,
    pub top_funder: Option<(String, i64)>,
}

pub fn by_finalizer(conn: &Connection, now: i64) -> Result<Vec<FinalizerBonds>> {
    let mut st = conn.prepare(
        "SELECT b.target_finalizer, b.principal_zats, b.rpc_amount_zats, p.time, b.funder_address
         FROM bond b JOIN pow_block p ON p.height = b.created_height
         WHERE COALESCE(b.rpc_status, CASE b.state WHEN 'withdrawn' THEN 2 ELSE 0 END) IN (0, 1)",
    )?;
    let mut agg: HashMap<Vec<u8>, (i64, i64, i64, f64, f64, HashMap<String, i64>)> = HashMap::new();
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let target: Vec<u8> = r.get(0)?;
        let principal: i64 = r.get(1)?;
        let value: Option<i64> = r.get(2)?;
        let created: i64 = r.get(3)?;
        let funder: Option<String> = r.get(4)?;
        let e = agg.entry(target).or_default();
        e.0 += 1;
        e.1 += principal;
        e.2 += value.unwrap_or(principal);
        if let Some(v) = value {
            let years = ((now - created) as f64 / (365.25 * 86400.0)).max(1.0 / 365.25);
            e.3 += (v - principal) as f64;
            e.4 += principal as f64 * years;
        }
        if let Some(f) = funder {
            *e.5.entry(f).or_default() += principal;
        }
    }
    let mut out: Vec<FinalizerBonds> = agg
        .into_iter()
        .map(|(target, (n, p, v, gain, weight, funders))| FinalizerBonds {
            target,
            live_bonds: n,
            principal: p,
            value: v,
            apr: (weight > 0.0).then(|| gain / weight),
            top_funder: funders.into_iter().max_by_key(|(_, z)| *z),
        })
        .collect();
    out.sort_by(|a, b| b.value.cmp(&a.value));
    Ok(out)
}

pub fn print_summary(conn: &Connection, now: i64) -> Result<()> {
    let (n, fetched): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COUNT(rpc_status) FROM bond", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
    println!("{n} bonds, {fetched} with a value from getbondinfo\n");
    let mut st = conn.prepare(
        "SELECT COALESCE(rpc_status, -1), COUNT(*), SUM(principal_zats), SUM(rpc_amount_zats) FROM bond GROUP BY 1 ORDER BY 1",
    )?;
    let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<i64>>(3)?)))?;
    println!("{:<10} {:>7} {:>16} {:>16}", "status", "bonds", "principal", "value now");
    for row in rows {
        let (s, c, p, v) = row?;
        let name = STATUS_NAMES.get(s as usize).copied().unwrap_or("not fetched");
        println!("{name:<10} {c:>7} {:>16.2} {:>16}", p as f64 / 1e8, v.map(|v| format!("{:.2}", v as f64 / 1e8)).unwrap_or_default());
    }
    println!("\nlive stake by finalizer (active + unbonding)\n");
    println!("{:<18} {:>6} {:>14} {:>14} {:>8}  top funder", "finalizer", "bonds", "principal", "value", "APR");
    for f in by_finalizer(conn, now)? {
        println!(
            "{:<18} {:>6} {:>14.2} {:>14.2} {:>8}  {}",
            crate::short_key(&f.target), f.live_bonds, f.principal as f64 / 1e8, f.value as f64 / 1e8,
            f.apr.map(|a| format!("{:.1}%", a * 100.0)).unwrap_or_default(),
            f.top_funder.map(|(a, z)| format!("{a} ({:.0} cTAZ)", z as f64 / 1e8)).unwrap_or_default(),
        );
    }
    Ok(())
}

/// Every action on one bond, oldest first, with the bond version each v18
/// spending action names.
pub fn print_history(conn: &Connection, key: &[u8]) -> Result<()> {
    // Stored raw. v20's RPCs and wallet print bond keys byte-reversed, so take
    // either form: use the reversed one only when it alone is indexed.
    let count = |k: &[u8]| -> Result<i64> {
        Ok(conn.query_row("SELECT COUNT(*) FROM staking_action WHERE bond_key = ?1", [k], |r| r.get(0))?)
    };
    let mut flipped = key.to_vec();
    flipped.reverse();
    let key: &[u8] = if count(key)? == 0 && count(&flipped)? > 0 { &flipped } else { key };
    let mut st = conn.prepare(
        "SELECT height, kind_name, amount_zats, target_finalizer, from_finalizer, to_finalizer, spends, funder_address, txid
         FROM staking_action WHERE bond_key = ?1 ORDER BY height, tx_index",
    )?;
    let mut rows = st.query([key])?;
    let mut any = false;
    while let Some(r) = rows.next()? {
        any = true;
        let h: i64 = r.get(0)?;
        let kind: String = r.get(1)?;
        let amount: i64 = r.get(2)?;
        let mut line = format!("{h:>8}  {kind:<40} {:>14.4} cTAZ", amount as f64 / 1e8);
        if let Some(t) = r.get::<_, Option<Vec<u8>>>(3)? { line += &format!("  -> {}", crate::short_key(&t)); }
        if let (Some(f), Some(t)) = (r.get::<_, Option<Vec<u8>>>(4)?, r.get::<_, Option<Vec<u8>>>(5)?) {
            line += &format!("  {} -> {}", crate::short_key(&f), crate::short_key(&t));
        }
        if let Some(s) = r.get::<_, Option<Vec<u8>>>(6)? { line += &format!("  spends {}", &crate::rev_hex(&s)[..16]); }
        if let Some(f) = r.get::<_, Option<String>>(7)? { line += &format!("  funded by {f}"); }
        line += &format!("  tx {}", &crate::rev_hex(&r.get::<_, Vec<u8>>(8)?)[..16]);
        println!("{line}");
    }
    if !any {
        println!("no staking actions for this bond key in either byte order");
    }
    let info: Option<(Option<i64>, Option<i64>, Option<i64>)> = conn
        .query_row("SELECT rpc_amount_zats, rpc_status, rpc_checked_height FROM bond WHERE bond_key = ?1", [key], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .ok();
    if let Some((Some(v), Some(s), Some(at))) = info {
        println!("\nnode says: {} cTAZ, {} (checked at PoW {at})", v as f64 / 1e8, STATUS_NAMES.get(s as usize).unwrap_or(&"?"));
    }
    Ok(())
}
