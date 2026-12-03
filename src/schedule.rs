//! The featurenet's calendar: staking windows, network upgrades, release end of
//! support, and slashforks.
//!
//! Heights are copied from the node's consensus code (sources cited per
//! constant) because no RPC reports them. Update these tables when a release
//! moves one.

use anyhow::Result;
use rusqlite::Connection;
use zcash_primitives::transaction::{STAKING_DAY_WINDOW, STAKING_PERIOD};

/// Target block spacing (POST_BLOSSOM_POW_TARGET_SPACING), used for ETAs.
pub const BLOCK_SECS: i64 = 25;
/// zebrad `end_of_support.rs`: 24 * 60 * 60 / 25.
pub const BLOCKS_PER_DAY: u32 = 3_456;

/// zcash_protocol `consensus.rs`, TESTNET_FEATURENET_UPGRADE_*_HEIGHT.
pub const UPGRADES: &[(&str, u32, &str)] = &[
    ("FeaturenetUpgrade1", 55_296, "v15: power-of-10 bonds, own branch id"),
    ("FeaturenetUpgrade2", 165_000, "v17: certificates in fat pointers are checked; repeat of a finalized tx refused"),
    ("FeaturenetUpgrade3", 189_000, "v18: actions on a bond spend its current txid; small-order finalizer keys refused"),
    ("FeaturenetUpgrade4", 213_000, "v19: withdrawals wait for finality"),
];

/// zebrad `end_of_support.rs` ESTIMATED_RELEASE_HEIGHT per release. Nodes warn
/// 7 days and refuse to run 14 days after it.
pub const RELEASES: &[(&str, u32)] = &[
    ("v16", 115_800),
    ("v17", 139_992),
    ("v18", 164_184),
    ("v19", 188_630),
    ("v20", 214_600),
];
pub const EOS_WARN_DAYS: u32 = 7;
pub const EOS_HALT_DAYS: u32 = 14;

/// zebra-chain `parameters/slashfork.rs` `shipped_slashforks()`. Keys are as
/// written there (config order); the node reverses them into `PubKeyID`, which
/// is the raw order this indexer stores.
///
/// Empty since v20. v19 and earlier shipped a slash at PoW 228,096 (certificate
/// at BFT 2158) of `b8c5272f…e30c9e`; BFT never received that schedule, so
/// shipping it would fork BFT at 2158, and v20 withdrew it.
pub const SLASHFORKS: &[(u32, u64, &[&str])] = &[];

pub fn slash_key_raw(config_hex: &str) -> Vec<u8> {
    let mut b = hex::decode(config_hex).expect("shipped slash keys are valid hex");
    b.reverse();
    b
}

pub struct Event {
    pub height: u32,
    pub what: String,
    pub detail: String,
}

/// Every scheduled height on the calendar, ascending.
pub fn events() -> Vec<Event> {
    let mut ev = Vec::new();
    for (name, h, detail) in UPGRADES {
        ev.push(Event { height: *h, what: format!("{name} activates"), detail: detail.to_string() });
    }
    for (name, rel) in RELEASES {
        ev.push(Event { height: rel + EOS_WARN_DAYS * BLOCKS_PER_DAY, what: format!("{name} nodes start warning"), detail: format!("released at {rel}") });
        ev.push(Event { height: rel + EOS_HALT_DAYS * BLOCKS_PER_DAY, what: format!("{name} nodes stop"), detail: "end of support".into() });
    }
    for (h, bft, keys) in SLASHFORKS {
        ev.push(Event {
            height: *h,
            what: "slashfork burns bonds".into(),
            detail: format!("terminates {} finalizer(s), certificate at BFT {bft}", keys.len()),
        });
    }
    ev.sort_by_key(|e| e.height);
    ev
}

pub struct Window {
    pub open: bool,
    pub position: u32,
    /// Next height at which the window opens (or the current one opened).
    pub opens: u32,
    pub closes: u32,
}

/// Staking actions other than Retarget and Convert are valid only in the first
/// STAKING_DAY_WINDOW blocks of each STAKING_PERIOD.
pub fn window_at(height: u32) -> Window {
    let position = height % STAKING_PERIOD;
    let start = height - position;
    if position < STAKING_DAY_WINDOW {
        Window { open: true, position, opens: start, closes: start + STAKING_DAY_WINDOW }
    } else {
        Window { open: false, position, opens: start + STAKING_PERIOD, closes: start + STAKING_PERIOD + STAKING_DAY_WINDOW }
    }
}

/// UTC "YYYY-MM-DD HH:MM" from a unix time (Howard Hinnant's civil_from_days).
pub fn utc(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, secs % 3600 / 60)
}

pub fn eta(tip: u32, tip_time: i64, height: u32) -> String {
    if height <= tip {
        return "passed".into();
    }
    let blocks = (height - tip) as i64;
    let t = tip_time + blocks * BLOCK_SECS;
    let hours = blocks * BLOCK_SECS / 3600;
    let rel = if hours >= 48 { format!("{} days", hours / 24) } else { format!("{hours} h") };
    format!("~{} UTC (in {rel})", utc(t))
}

pub fn print_calendar(tip: u32, tip_time: i64) {
    let w = window_at(tip);
    println!("PoW tip {tip}  ({} UTC)\n", utc(tip_time));
    println!("staking calendar: period {STAKING_PERIOD}, window {STAKING_DAY_WINDOW} blocks");
    if w.open {
        println!("  window OPEN: block {} of {STAKING_DAY_WINDOW}; closes at {} {}", w.position, w.closes, eta(tip, tip_time, w.closes));
    } else {
        println!("  window SHUT: block {} of {STAKING_PERIOD}; opens at {} {}", w.position, w.opens, eta(tip, tip_time, w.opens));
        println!("  then closes at {} {}", w.closes, eta(tip, tip_time, w.closes));
    }
    println!("  Retarget and reward conversion are allowed at any time.\n");
    println!("{:>8}  {:<36} {:<34} detail", "height", "event", "when");
    for e in events() {
        println!("{:>8}  {:<36} {:<34} {}", e.height, e.what, eta(tip, tip_time, e.height), e.detail);
    }
}

pub struct SlashImpact {
    pub height: u32,
    pub key: Vec<u8>,
    pub in_roster: Option<u64>,
    pub live_bonds: i64,
    pub live_principal: i64,
    pub live_value: i64,
    pub burned_bonds: i64,
}

pub fn slash_impact(conn: &Connection, roster: Option<&crate::roster::Snapshot>) -> Result<Vec<SlashImpact>> {
    let mut out = Vec::new();
    for (h, _, keys) in SLASHFORKS {
        for k in *keys {
            let raw = slash_key_raw(k);
            let (live_bonds, live_principal, live_value): (i64, i64, i64) = conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(principal_zats),0), COALESCE(SUM(COALESCE(rpc_amount_zats, principal_zats)),0)
                 FROM bond WHERE target_finalizer = ?1
                   AND COALESCE(rpc_status, CASE state WHEN 'withdrawn' THEN 2 ELSE 0 END) IN (0, 1)",
                [&raw], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            let burned_bonds: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bond WHERE target_finalizer = ?1 AND rpc_status = 3", [&raw], |r| r.get(0))?;
            let in_roster = roster.and_then(|s| s.members.iter().find(|m| m.pub_key == raw).map(|m| m.voting_power));
            out.push(SlashImpact { height: *h, key: raw, in_roster, live_bonds, live_principal, live_value, burned_bonds });
        }
    }
    Ok(out)
}

pub fn print_slash(conn: &Connection, roster: Option<&crate::roster::Snapshot>, tip: u32, tip_time: i64) -> Result<()> {
    for s in slash_impact(conn, roster)? {
        println!("slashfork at PoW {} {}", s.height, eta(tip, tip_time, s.height));
        println!("  terminated finalizer {} (raw {})", crate::rev_hex(&s.key), hex::encode(&s.key));
        match s.in_roster {
            Some(p) => println!("  roster voting power now: {:.2} cTAZ", p as f64 / 1e8),
            None => println!("  not in the roster snapshot"),
        }
        println!(
            "  bonds still delegated to it: {} ({:.2} cTAZ principal, {:.2} cTAZ value) -- burned at activation unless retargeted",
            s.live_bonds, s.live_principal as f64 / 1e8, s.live_value as f64 / 1e8
        );
        if s.burned_bonds > 0 {
            println!("  already burned: {}", s.burned_bonds);
        }
        if s.live_bonds > 0 && tip < s.height {
            let mut st = conn.prepare(
                "SELECT bond_key, COALESCE(rpc_amount_zats, principal_zats), funder_address FROM bond
                 WHERE target_finalizer = ?1 AND COALESCE(rpc_status, CASE state WHEN 'withdrawn' THEN 2 ELSE 0 END) IN (0,1)
                 ORDER BY 2 DESC LIMIT 15",
            )?;
            let rows = st.query_map([&s.key], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<String>>(2)?)))?;
            println!("  largest at risk (bond key, value, funder):");
            for row in rows {
                let (k, v, f) = row?;
                println!("    {}  {:>12.2}  {}", crate::rev_hex(&k), v as f64 / 1e8, f.unwrap_or_default());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_edges() {
        let w = window_at(161_781);
        assert!(!w.open);
        assert_eq!((w.opens, w.closes), (165_888, 169_344));
        let w = window_at(165_888);
        assert!(w.open && w.position == 0 && w.closes == 169_344);
    }

    #[test]
    fn utc_formats_known_times() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(1_793_669_014), "2026-11-03 01:23");
    }

    #[test]
    fn end_of_support_matches_the_node() {
        // v16's release height plus 14 days is where v16 nodes refuse to run.
        assert_eq!(115_800 + EOS_HALT_DAYS * BLOCKS_PER_DAY, 164_184);
    }
}
