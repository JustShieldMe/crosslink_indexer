//! Finalizer reliability, from the certificates PoW headers carry.
//!
//! The certificate closes as soon as more than 2/3 of power has signed, so a
//! finalizer can be online and voting yet left out: its signature arrived after
//! the cut. Inclusion by certificate size separates the two cases. A signer that
//! is in every full (12-signer) certificate but few 10- or 11-signer ones is
//! late, not absent.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

pub struct Row {
    pub key: Vec<u8>,
    pub seat: Option<usize>,
    pub share: Option<f64>,
    pub eligible: usize,
    pub signed: usize,
    /// (certificates of this size it was eligible for, of which it signed)
    /// for sizes 12, 11, 10 and 9-or-fewer.
    pub by_size: [(usize, usize); 4],
    pub outages: usize,
    pub longest_outage_secs: i64,
    pub last_signed: Option<i64>,
}

impl Row {
    pub fn rate(&self) -> f64 {
        if self.eligible == 0 { 0.0 } else { self.signed as f64 / self.eligible as f64 }
    }
}

pub struct Board {
    pub from_time: i64,
    pub to_time: i64,
    pub certs: usize,
    pub mean_signers: f64,
    pub full_share: f64,
    pub rows: Vec<Row>,
}

fn size_bucket(n: usize) -> usize {
    match n {
        12.. => 0,
        11 => 1,
        10 => 2,
        _ => 3,
    }
}

/// `days` of certificates up to the newest indexed one. A finalizer is
/// eligible from its first signature on record until its last one -- or until
/// the end of the window if it signed in the window's final 6 hours, so a
/// finalizer that just went quiet still counts as missing.
pub fn board(conn: &Connection, days: f64, outage_min_secs: i64, roster: Option<&crate::roster::Snapshot>) -> Result<Board> {
    let to_time: i64 = conn.query_row("SELECT COALESCE(MAX(first_time),0) FROM cert", [], |r| r.get(0))?;
    let from_time = to_time - (days * 86_400.0) as i64;

    let mut span: HashMap<Vec<u8>, (i64, i64)> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT s.pub_key, MIN(c.first_time), MAX(c.first_time) FROM cert_signer s JOIN cert c USING (bft_height) GROUP BY s.pub_key",
        )?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            span.insert(r.get(0)?, (r.get(1)?, r.get(2)?));
        }
    }

    let mut certs: Vec<(i64, HashSet<Vec<u8>>)> = Vec::new();
    {
        let mut st = conn.prepare(
            "SELECT c.bft_height, c.first_time, s.pub_key FROM cert c JOIN cert_signer s USING (bft_height)
             WHERE c.first_time >= ?1 ORDER BY c.bft_height",
        )?;
        let mut rows = st.query([from_time])?;
        let mut cur: Option<i64> = None;
        while let Some(r) = rows.next()? {
            let h: i64 = r.get(0)?;
            if cur != Some(h) {
                certs.push((r.get(1)?, HashSet::new()));
                cur = Some(h);
            }
            certs.last_mut().unwrap().1.insert(r.get(2)?);
        }
    }

    let seats: HashMap<&Vec<u8>, (usize, f64)> = roster
        .map(|s| {
            let total = s.seated_power().max(1) as f64;
            s.members
                .iter()
                .enumerate()
                .take(crate::roster::SEATS)
                .map(|(i, m)| (&m.pub_key, (i + 1, m.voting_power as f64 / total)))
                .collect()
        })
        .unwrap_or_default();

    let mut rows = Vec::new();
    for (key, &(first, last)) in &span {
        if last < from_time {
            continue;
        }
        let until = if last >= to_time - 6 * 3600 { to_time } else { last };
        let mut row = Row {
            key: key.clone(),
            seat: seats.get(key).map(|s| s.0),
            share: seats.get(key).map(|s| s.1),
            eligible: 0,
            signed: 0,
            by_size: [(0, 0); 4],
            outages: 0,
            longest_outage_secs: 0,
            last_signed: None,
        };
        let mut miss_start: Option<i64> = None;
        for (t, signers) in &certs {
            if *t < first || *t > until {
                continue;
            }
            row.eligible += 1;
            let b = size_bucket(signers.len());
            row.by_size[b].0 += 1;
            if signers.contains(key) {
                row.signed += 1;
                row.by_size[b].1 += 1;
                row.last_signed = Some(*t);
                if let Some(s) = miss_start.take() {
                    if t - s >= outage_min_secs {
                        row.outages += 1;
                        row.longest_outage_secs = row.longest_outage_secs.max(t - s);
                    }
                }
            } else if miss_start.is_none() {
                miss_start = Some(*t);
            }
        }
        if let Some(s) = miss_start {
            if to_time - s >= outage_min_secs {
                row.outages += 1;
                row.longest_outage_secs = row.longest_outage_secs.max(to_time - s);
            }
        }
        if row.eligible > 0 {
            rows.push(row);
        }
    }
    rows.sort_by(|a, b| a.seat.unwrap_or(99).cmp(&b.seat.unwrap_or(99)).then(b.signed.cmp(&a.signed)));

    let n = certs.len().max(1) as f64;
    Ok(Board {
        from_time,
        to_time,
        certs: certs.len(),
        mean_signers: certs.iter().map(|c| c.1.len()).sum::<usize>() as f64 / n,
        full_share: certs.iter().filter(|c| c.1.len() >= crate::roster::SEATS).count() as f64 / n,
        rows,
    })
}

fn pct(signed: usize, eligible: usize) -> String {
    if eligible == 0 { "-".into() } else { format!("{:.0}%", signed as f64 / eligible as f64 * 100.0) }
}

pub fn dur(secs: i64) -> String {
    if secs >= 3600 { format!("{:.1} h", secs as f64 / 3600.0) } else { format!("{} min", secs / 60) }
}

pub fn print(b: &Board) {
    println!(
        "{} certificates, {} .. {} UTC; mean {:.1} signers, {:.0}% signed by all {}\n",
        b.certs, crate::schedule::utc(b.from_time), crate::schedule::utc(b.to_time), b.mean_signers, b.full_share * 100.0,
        crate::roster::SEATS
    );
    println!(
        "{:>4} {:<18} {:>6} {:>7}  {:>5} {:>5} {:>5} {:>5}  {:>7} {:>9}  {:>10}",
        "seat", "finalizer", "share", "signed", "@12", "@11", "@10", "@<=9", "outages", "longest", "last seen"
    );
    for r in &b.rows {
        println!(
            "{:>4} {:<18} {:>6} {:>6.1}%  {:>5} {:>5} {:>5} {:>5}  {:>7} {:>9}  {:>10}",
            r.seat.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
            crate::short_key(&r.key),
            r.share.map(|s| format!("{:.1}%", s * 100.0)).unwrap_or_default(),
            r.rate() * 100.0,
            pct(r.by_size[0].1, r.by_size[0].0),
            pct(r.by_size[1].1, r.by_size[1].0),
            pct(r.by_size[2].1, r.by_size[2].0),
            pct(r.by_size[3].1, r.by_size[3].0),
            r.outages,
            if r.outages > 0 { dur(r.longest_outage_secs) } else { String::new() },
            r.last_signed.map(|t| format!("{} ago", dur(b.to_time - t))).unwrap_or_default(),
        );
    }
    println!("\n@N: share of N-signer certificates that include it. Low @10/@11 with a high @12 means late, not offline.");
}

/// Seated finalizers whose last signature is older than `minutes` before the
/// newest certificate. Returns them so the caller can set an exit code.
pub fn alerts(b: &Board, minutes: i64) -> Vec<&Row> {
    b.rows
        .iter()
        .filter(|r| r.seat.is_some() || r.last_signed.is_some_and(|t| b.to_time - t < 86_400))
        .filter(|r| r.last_signed.map_or(true, |t| b.to_time - t >= minutes * 60))
        .collect()
}
