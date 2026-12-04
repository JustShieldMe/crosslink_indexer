//! Ingest of PoW blocks, staking actions and BFT certificates over JSON-RPC.
//!
//! Mining data comes straight out of `getblock <h> 2`. Staking actions do not:
//! no RPC on this node exposes them in any form. They live inside the
//! `VCrosslink` transaction variant (tx version 7, version group `0xFFFFFFFE`),
//! serialised after the Orchard bundle, so the only way to see one is to take
//! the `hex` field of each transaction and deserialise it with the node's own
//! consensus code -- which is what `Transaction::read` does here. The BFT
//! certificate comes from the fat pointer at the end of the raw header.
//!
//! Blocks are fetched on several threads and written in height order, one
//! SQLite transaction per batch. Ingest never goes past the finalized height.

use anyhow::{Context, Result};
use rusqlite::Connection;

use zcash_protocol::consensus::BranchId;
use zcash_primitives::transaction::{
    StakingAction, StakingActionKind, Transaction, STAKING_DAY_WINDOW, STAKING_PERIOD,
};

use crate::fatptr::{self, FatPointer};
use crate::rpc::Rpc;

pub fn kind_name(k: StakingActionKind) -> &'static str {
    match k {
        // `StakingAction::kind()` never produces this; it only exists so
        // `StakingActionKind` has a value for "no action" in the on-disk formats
        // that need one.
        StakingActionKind::Null => "Null",
        StakingActionKind::CreateNewDelegationBond => "CreateNewDelegationBond",
        StakingActionKind::BeginDelegationUnbonding => "BeginDelegationUnbonding",
        StakingActionKind::WithdrawDelegationBond => "WithdrawDelegationBond",
        StakingActionKind::RetargetDelegationBond => "RetargetDelegationBond",
        StakingActionKind::ConvertFinalizerRewardToDelegationBond => {
            "ConvertFinalizerRewardToDelegationBond"
        }
    }
}

/// Create/Convert name a single target finalizer; Begin/Withdraw name none.
/// Retarget names two (see [from_finalizer]/[to_finalizer]) rather than one.
fn target_finalizer(a: &StakingAction) -> Option<Vec<u8>> {
    match a {
        StakingAction::CreateNewDelegationBond { .. }
        | StakingAction::ConvertFinalizerRewardToDelegationBond { .. } => {
            Some(a.target_finalizer_pk().0.to_vec())
        }
        _ => None,
    }
}

fn from_finalizer(a: &StakingAction) -> Option<Vec<u8>> {
    match a {
        StakingAction::RetargetDelegationBond { from_finalizer, .. } => {
            Some(from_finalizer.pub_key.0.to_vec())
        }
        _ => None,
    }
}

fn to_finalizer(a: &StakingAction) -> Option<Vec<u8>> {
    match a {
        StakingAction::RetargetDelegationBond { to_finalizer, .. } => {
            Some(to_finalizer.pub_key.0.to_vec())
        }
        _ => None,
    }
}

/// Whether consensus would reject this action at `height` for being outside
/// the staking day window. Mirrors zebra-consensus `check_staking_day_window`:
/// Retarget and Convert are exempt, and five early prototype-calendar heights
/// are hardcoded exceptions.
pub fn outside_window(kind_name: &str, height: u32) -> bool {
    if kind_name == "RetargetDelegationBond" || kind_name == "ConvertFinalizerRewardToDelegationBond" {
        return false;
    }
    if [1120, 2320, 2620, 2621, 3224].contains(&height) {
        return false;
    }
    height % STAKING_PERIOD >= STAKING_DAY_WINDOW
}

#[cfg(test)]
mod tests {
    use super::*;
    use zcash_primitives::bft::{BondKey, BondSalt, BondSignature, BondTxid, FinalizerAddress, PubKeyID, TMSig};

    fn finalizer(byte: u8) -> FinalizerAddress {
        FinalizerAddress { pub_key: PubKeyID([byte; 32]), sig: TMSig([0; 64]) }
    }

    #[test]
    fn create_names_its_target_and_nothing_else() {
        let a = StakingAction::CreateNewDelegationBond {
            amount_zats: 500_000_000,
            unique_pubkey: BondKey([1; 32]),
            bond_salt: BondSalt([0; 32]),
            target_finalizer: finalizer(2),
            signature: BondSignature([0; 64]),
        };
        assert_eq!(a.kind(), StakingActionKind::CreateNewDelegationBond);
        assert_eq!(a.bond_key(), BondKey([1; 32]));
        assert_eq!(a.amount_zats(), 500_000_000);
        assert_eq!(target_finalizer(&a), Some(vec![2; 32]));
        assert_eq!(from_finalizer(&a), None);
        assert_eq!(to_finalizer(&a), None);
        assert_eq!(a.spends(), None);
    }

    #[test]
    fn begin_unbonding_names_no_finalizer_and_no_amount() {
        let a = StakingAction::BeginDelegationUnbonding { unique_pubkey: BondKey([3; 32]), signature: BondSignature([0; 64]), spends: None };
        assert_eq!(a.bond_key(), BondKey([3; 32]));
        assert_eq!(a.amount_zats(), 0);
        assert_eq!(target_finalizer(&a), None);
        assert_eq!(from_finalizer(&a), None);
        assert_eq!(to_finalizer(&a), None);
    }

    #[test]
    fn withdraw_carries_an_amount_but_no_finalizer() {
        let a = StakingAction::WithdrawDelegationBond {
            amount_zats: 42,
            unique_pubkey: BondKey([4; 32]),
            signature: BondSignature([0; 64]),
            spends: Some(BondTxid([9; 32])),
        };
        assert_eq!(a.amount_zats(), 42);
        assert_eq!(target_finalizer(&a), None);
        assert_eq!(a.spends(), Some(BondTxid([9; 32])));
    }

    #[test]
    fn retarget_splits_from_and_to_not_a_single_target() {
        let a = StakingAction::RetargetDelegationBond {
            unique_pubkey: BondKey([5; 32]),
            signature: BondSignature([0; 64]),
            from_finalizer: finalizer(6),
            to_finalizer: finalizer(7),
            spends: None,
        };
        assert_eq!(target_finalizer(&a), None);
        assert_eq!(from_finalizer(&a), Some(vec![6; 32]));
        assert_eq!(to_finalizer(&a), Some(vec![7; 32]));
    }

    #[test]
    fn convert_targets_this_finalizer_raw_not_wrapped() {
        let a = StakingAction::ConvertFinalizerRewardToDelegationBond {
            unique_pubkey: BondKey([8; 32]),
            signature: BondSignature([0; 64]),
            bond_salt: BondSalt([0; 32]),
            this_finalizer: PubKeyID([9; 32]),
            amount_zats: 7,
            finalizer_signature: TMSig([0; 64]),
        };
        assert_eq!(target_finalizer(&a), Some(vec![9; 32]));
        assert_eq!(from_finalizer(&a), None);
        assert_eq!(to_finalizer(&a), None);
    }

    #[test]
    fn window_uses_the_featurenet_calendar_and_its_exemptions() {
        assert_eq!((STAKING_PERIOD, STAKING_DAY_WINDOW), (10_368, 3_456));
        assert!(!outside_window("CreateNewDelegationBond", 165_888));
        assert!(outside_window("CreateNewDelegationBond", 165_888 - 1));
        assert!(!outside_window("RetargetDelegationBond", 165_887));
        assert!(!outside_window("ConvertFinalizerRewardToDelegationBond", 165_887));
    }
}

/// Pull the miner payout out of the coinbase. The first output of the coinbase
/// is the miner's; later ones are funding streams.
fn coinbase_payout(txs: &[serde_json::Value]) -> (Option<String>, Option<i64>) {
    let Some(cb) = txs.first() else { return (None, None) };
    let Some(vouts) = cb.get("vout").and_then(|v| v.as_array()) else { return (None, None) };
    let Some(first) = vouts.first() else { return (None, None) };
    let addr = first
        .get("scriptPubKey")
        .and_then(|s| s.get("addresses"))
        .and_then(|a| a.as_array())
        .and_then(|a| a.first())
        .and_then(|a| a.as_str())
        .map(|s| s.to_string());
    let zats = first.get("valueZat").and_then(|v| v.as_i64());
    (addr, zats)
}

/// The address that paid into a new bond: the output spent by the staking
/// transaction's first transparent input. None when it has no transparent
/// inputs (unbond, retarget and convert carry none).
fn funder_of(rpc: &Rpc, tx: &serde_json::Value) -> Result<Option<String>> {
    let Some(vin) = tx.get("vin").and_then(|v| v.as_array()).and_then(|v| v.first()) else {
        return Ok(None);
    };
    let (Some(prev), Some(n)) = (vin.get("txid").and_then(|v| v.as_str()), vin.get("vout").and_then(|v| v.as_u64())) else {
        return Ok(None);
    };
    let prev_tx = rpc.raw_tx_verbose(prev)?;
    Ok(prev_tx
        .get("vout")
        .and_then(|v| v.get(n as usize))
        .and_then(|o| o.get("scriptPubKey"))
        .and_then(|s| s.get("addresses"))
        .and_then(|a| a.get(0))
        .and_then(|a| a.as_str())
        .map(|s| s.to_string()))
}

struct ActionRow {
    txid: Vec<u8>,
    tx_index: usize,
    action: StakingAction,
    funder: Option<String>,
}

struct Fetched {
    height: u32,
    hash: Vec<u8>,
    time: Option<i64>,
    bits: Option<i64>,
    difficulty: Option<f64>,
    size: Option<i64>,
    tx_count: usize,
    miner: Option<String>,
    subsidy: Option<i64>,
    fat_pointer: Option<FatPointer>,
    actions: Vec<ActionRow>,
}

fn fetch_one(rpc: &Rpc, h: u32) -> Result<Fetched> {
    let blk = rpc.block_verbose(h)?;
    let display_hash = blk.get("hash").and_then(|v| v.as_str()).context("block has no hash")?.to_string();
    // Store the RAW hash, not the RPC's display hex. Raw everywhere; reverse
    // only to display.
    let mut hash = hex::decode(&display_hash)?;
    hash.reverse();
    let txs = blk.get("tx").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let (miner, subsidy) = coinbase_payout(&txs);

    // Genesis predates Crosslink and carries no fat pointer.
    let fat_pointer = match rpc.block_header_raw(&display_hash).and_then(|hdr| fatptr::from_header(&hdr)) {
        Ok(fp) => Some(fp),
        Err(_) if h == 0 => None,
        Err(e) => {
            eprintln!("warning: height {h}: no fat pointer read: {e:#}");
            None
        }
    };

    let mut actions = Vec::new();
    for (i, t) in txs.iter().enumerate() {
        let Some(raw) = t.get("hex").and_then(|v| v.as_str()) else { continue };
        let bytes = hex::decode(raw)?;
        // Cheap prefilter: only VCrosslink transactions can carry a staking
        // action. The version group id sits at bytes 4..8 little-endian.
        if bytes.len() < 8 || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != 0xFFFF_FFFE {
            continue;
        }
        // VCrosslink reads its branch id from its own header; the argument is
        // only consulted for pre-v5 transactions.
        let parsed = match Transaction::read(&bytes[..], BranchId::Nu6_3) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("warning: height {h} tx {i}: VCrosslink parse failed: {e}");
                continue;
            }
        };
        let Some(action) = parsed.staking_action() else { continue };
        let funder = if action.kind() == StakingActionKind::CreateNewDelegationBond {
            funder_of(rpc, t).unwrap_or_else(|e| {
                eprintln!("warning: height {h} tx {i}: funder lookup failed: {e:#}");
                None
            })
        } else {
            None
        };
        actions.push(ActionRow { txid: parsed.txid().as_ref().to_vec(), tx_index: i, action, funder });
    }

    // `bits` is a hex string on this node; older builds returned a number.
    let bits = match blk.get("bits") {
        Some(serde_json::Value::String(s)) => i64::from_str_radix(s, 16).ok(),
        Some(v) => v.as_i64(),
        None => None,
    };

    Ok(Fetched {
        height: h,
        hash,
        time: blk.get("time").and_then(|v| v.as_i64()),
        bits,
        difficulty: blk.get("difficulty").and_then(|v| v.as_f64()),
        size: blk.get("size").and_then(|v| v.as_i64()),
        tx_count: txs.len(),
        miner,
        subsidy,
        fat_pointer,
        actions,
    })
}

/// Fetch `from..=to` on `threads` threads, returned in height order.
fn fetch_range(rpc: &Rpc, from: u32, to: u32, threads: usize) -> Result<Vec<Fetched>> {
    let heights: Vec<u32> = (from..=to).collect();
    let chunk = heights.len().div_ceil(threads.max(1)).max(1);
    std::thread::scope(|s| {
        let handles: Vec<_> = heights
            .chunks(chunk)
            .map(|c| s.spawn(move || c.iter().map(|&h| fetch_one(rpc, h)).collect::<Result<Vec<_>>>()))
            .collect();
        let mut out = Vec::with_capacity(heights.len());
        for h in handles {
            out.extend(h.join().map_err(|_| anyhow::anyhow!("fetch thread panicked"))??);
        }
        Ok(out)
    })
}

/// If the last indexed blocks are no longer on the node's best chain, delete
/// them and return the height to resume after. Ingest stops at the finalized
/// height, so this only fires for databases filled by older builds that
/// indexed to the tip.
pub fn rewind_orphans(conn: &mut Connection, rpc: &Rpc) -> Result<Option<u32>> {
    let Some(mut h) = crate::db::meta_get(conn, "pow_indexed_through")?.and_then(|s| s.parse::<u32>().ok()) else {
        return Ok(None);
    };
    let start = h;
    loop {
        let stored: Option<Vec<u8>> = conn
            .query_row("SELECT hash FROM pow_block WHERE height = ?1", [h], |r| r.get(0))
            .ok();
        let Some(mut stored) = stored else { break };
        stored.reverse();
        if hex::encode(&stored) == rpc.block_hash(h)? {
            break;
        }
        anyhow::ensure!(start - h < 2000, "more than 2000 indexed blocks are off the best chain; re-index with --from");
        h -= 1;
    }
    if h == start {
        return Ok(None);
    }
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM pow_block WHERE height > ?1", [h])?;
    tx.execute("DELETE FROM staking_action WHERE height > ?1", [h])?;
    tx.execute("DELETE FROM cert_signer WHERE bft_height IN (SELECT bft_height FROM cert WHERE first_pow_height > ?1)", [h])?;
    tx.execute("DELETE FROM cert WHERE first_pow_height > ?1", [h])?;
    crate::db::meta_set(&tx, "pow_indexed_through", &h.to_string())?;
    tx.commit()?;
    eprintln!("rewound {} orphaned block(s): resuming after height {h}", start - h);
    Ok(Some(h))
}

pub fn index(
    conn: &mut Connection,
    rpc: &Rpc,
    from: u32,
    to: u32,
    batch: u32,
    threads: usize,
    quiet: bool,
) -> Result<(u64, u64)> {
    let mut blocks_done = 0u64;
    let mut actions_found = 0u64;
    let started = std::time::Instant::now();

    let mut height = from;
    while height <= to {
        let batch_end = (height + batch - 1).min(to);
        let fetched = fetch_range(rpc, height, batch_end, threads)?;
        let tx = conn.transaction()?;
        {
            let mut ins_block = tx.prepare(
                "INSERT OR REPLACE INTO pow_block
                 (height, hash, time, bits, difficulty, size, tx_count, miner_address, subsidy_zats,
                  fp_bft_height, fp_round, fp_signers)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            )?;
            let mut ins_action = tx.prepare(
                "INSERT OR REPLACE INTO staking_action
                 (txid, height, tx_index, kind, kind_name, amount_zats, bond_key,
                  target_finalizer, from_finalizer, to_finalizer, staking_period, period_offset,
                  spends, funder_address)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            )?;
            let mut ins_cert = tx.prepare(
                "INSERT OR IGNORE INTO cert (bft_height, bft_hash, round, first_pow_height, first_time)
                 VALUES (?1,?2,?3,?4,?5)",
            )?;
            let mut ins_signer = tx.prepare(
                "INSERT OR IGNORE INTO cert_signer (bft_height, pub_key) VALUES (?1, ?2)",
            )?;

            for f in &fetched {
                let fp = f.fat_pointer.as_ref();
                ins_block.execute(rusqlite::params![
                    f.height as i64,
                    f.hash,
                    f.time,
                    f.bits,
                    f.difficulty,
                    f.size,
                    f.tx_count as i64,
                    f.miner,
                    f.subsidy,
                    fp.map(|p| p.bft_height as i64),
                    fp.map(|p| p.round as i64),
                    fp.map(|p| p.signers.len() as i64),
                ])?;
                // Height 0 is the null pointer every header carried before BFT
                // activated.
                if let Some(p) = fp.filter(|p| p.bft_height > 0) {
                    ins_cert.execute(rusqlite::params![
                        p.bft_height as i64, p.bft_hash.to_vec(), p.round as i64, f.height as i64, f.time,
                    ])?;
                    for s in &p.signers {
                        ins_signer.execute(rusqlite::params![p.bft_height as i64, s.to_vec()])?;
                    }
                }
                for r in &f.actions {
                    let a = &r.action;
                    ins_action.execute(rusqlite::params![
                        r.txid,
                        f.height as i64,
                        r.tx_index as i64,
                        u8::from(a.kind()) as i64,
                        kind_name(a.kind()),
                        a.amount_zats() as i64,
                        a.bond_key().0.to_vec(),
                        target_finalizer(a),
                        from_finalizer(a),
                        to_finalizer(a),
                        STAKING_PERIOD as i64,
                        (f.height % STAKING_PERIOD) as i64,
                        a.spends().map(|s| s.0.to_vec()),
                        r.funder,
                    ])?;
                    actions_found += 1;
                }
                blocks_done += 1;
            }
        }
        crate::db::meta_set(&tx, "pow_indexed_through", &batch_end.to_string())?;
        tx.commit()?;

        if !quiet {
            let rate = blocks_done as f64 / started.elapsed().as_secs_f64().max(0.001);
            let remaining = (to - batch_end) as f64 / rate.max(0.001);
            println!(
                "  {batch_end}/{to}  ({:.1} blk/s, {} staking actions, ~{:.0}m left)",
                rate,
                actions_found,
                remaining / 60.0
            );
        }
        height = batch_end + 1;
    }

    Ok((blocks_done, actions_found))
}

/// Put byte-reversed signer keys back in roster order.
///
/// From PoW 36,308 to 59,200 some miners' builds wrote every signer key of a
/// certificate byte-reversed. Both forms were accepted, and the two never
/// appear in the same certificate, so a reversed key is the same finalizer.
/// The roster's orientation wins; for a key that has left the roster, the
/// orientation seen more often does.
pub fn normalize_signers(conn: &mut Connection, roster: &std::collections::HashSet<Vec<u8>>) -> Result<u64> {
    let counts: Vec<(Vec<u8>, i64)> = conn
        .prepare("SELECT pub_key, COUNT(*) FROM cert_signer GROUP BY pub_key")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let count_of: std::collections::HashMap<&Vec<u8>, i64> = counts.iter().map(|(k, c)| (k, *c)).collect();
    let mut flips = Vec::new();
    for (k, c) in &counts {
        let mut rev = k.clone();
        rev.reverse();
        let in_roster = roster.contains(k);
        let rev_in_roster = roster.contains(&rev);
        let flip = if in_roster {
            false
        } else if rev_in_roster {
            true
        } else {
            count_of.get(&rev).is_some_and(|rc| rc > c)
        };
        if flip {
            flips.push((k.clone(), rev));
        }
    }
    let tx = conn.transaction()?;
    let mut moved = 0u64;
    for (from, to) in &flips {
        moved += tx.execute(
            "INSERT OR IGNORE INTO cert_signer (bft_height, pub_key, reversed)
             SELECT bft_height, ?2, 1 FROM cert_signer WHERE pub_key = ?1",
            rusqlite::params![from, to],
        )? as u64;
        tx.execute("DELETE FROM cert_signer WHERE pub_key = ?1", [from])?;
    }
    tx.commit()?;
    Ok(moved)
}
