//! A single self-contained HTML page: calendar, finalizer reliability, slash
//! impact and the finalizer directory. No scripts, no external requests, so it
//! can be dropped on any static host or opened from disk.

use anyhow::Result;
use rusqlite::Connection;
use std::collections::HashMap;
use std::fmt::Write as _;

use crate::schedule::{eta, utc};

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn ctaz(z: i64) -> String {
    let whole = z / 100_000_000;
    let s = whole.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if z < 0 { format!("-{out}") } else { out }
}

const STYLE: &str = r#"
:root{--bg:#f5f7f7;--surface:#fff;--ink:#16211f;--muted:#5a6966;--rule:#d9e1df;--accent:#0b6b62;
--good:#2b7a3d;--warn:#a05a00;--bad:#b3261e;--good-bg:#e3f1e6;--warn-bg:#fbefdc;--bad-bg:#fbe7e5;
--mono:ui-monospace,"SFMono-Regular",Menlo,Consolas,monospace;--sans:system-ui,"Segoe UI",sans-serif}
@media (prefers-color-scheme:dark){:root:not([data-theme="light"]){--bg:#101615;--surface:#18201f;--ink:#e2eae8;--muted:#98a8a4;--rule:#2a3533;
--accent:#5fc4b8;--good:#7ccc8a;--warn:#e8a751;--bad:#f2867c;--good-bg:#18301f;--warn-bg:#35290f;--bad-bg:#3a1c1a;color-scheme:dark}}
:root[data-theme="dark"]{--bg:#101615;--surface:#18201f;--ink:#e2eae8;--muted:#98a8a4;--rule:#2a3533;
--accent:#5fc4b8;--good:#7ccc8a;--warn:#e8a751;--bad:#f2867c;--good-bg:#18301f;--warn-bg:#35290f;--bad-bg:#3a1c1a;color-scheme:dark}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--ink);font:15px/1.55 var(--sans);
padding:32px max(16px,env(safe-area-inset-left)) 56px max(16px,env(safe-area-inset-right))}
main{max-width:1000px;margin:0 auto;display:flex;flex-direction:column;gap:36px}
h1{font-size:1.7rem;margin:0}h2{font-size:1.15rem;margin:0 0 10px}p{margin:0;max-width:72ch}
.muted{color:var(--muted)}.mono{font-family:var(--mono);font-size:.88em}
.strip{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:1px;background:var(--rule);border:1px solid var(--rule);border-radius:6px;overflow:hidden}
.strip div{background:var(--surface);padding:12px 14px;display:flex;flex-direction:column}
.strip .k{font-size:.78rem;color:var(--muted)}.strip .v{font:500 1.2rem var(--mono)}
.box{overflow-x:auto;background:var(--surface);border:1px solid var(--rule);border-radius:6px}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums;font-size:.9rem}
th,td{padding:7px 11px;border-bottom:1px solid var(--rule);text-align:left;white-space:nowrap}
th{font-size:.76rem;color:var(--muted);font-weight:600}tr:last-child td{border-bottom:0}
td.n{text-align:right}
.chip{display:inline-block;padding:0 8px;border-radius:999px;font:500 .78rem var(--mono)}
.good{background:var(--good-bg);color:var(--good)}.warn{background:var(--warn-bg);color:var(--warn)}.bad{background:var(--bad-bg);color:var(--bad)}
.callout{border-left:4px solid var(--bad);background:var(--surface);padding:12px 16px;border-radius:4px}
"#;

fn rate_chip(r: f64) -> String {
    let cls = if r >= 0.9 { "good" } else if r >= 0.8 { "warn" } else { "bad" };
    format!("<span class=\"chip {cls}\">{:.1}%</span>", r * 100.0)
}

pub fn render(conn: &Connection, roster: Option<&crate::roster::Snapshot>, tip: u32, tip_time: i64, finalized: u32) -> Result<String> {
    let board = crate::finalizers::board(conn, 7.0, 15 * 60, roster)?;
    let bonds = crate::bonds::by_finalizer(conn, tip_time)?;
    let bond_of: HashMap<&Vec<u8>, &crate::bonds::FinalizerBonds> = bonds.iter().map(|b| (&b.target, b)).collect();
    let slash = crate::schedule::slash_impact(conn, roster)?;
    let w = crate::schedule::window_at(tip);
    let alerts = crate::finalizers::alerts(&board, 30);

    let mut h = String::new();
    write!(h, "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1,viewport-fit=cover\">")?;
    write!(h, "<title>Featurenet Finalizer Board</title><style>{STYLE}</style></head><body><main>")?;
    write!(h, "<header><p class=\"muted mono\">Crosslink featurenet · generated {} UTC from PoW {tip}</p><h1>Featurenet Finalizer Board</h1></header>", utc(tip_time))?;

    write!(h, "<section><div class=\"strip\">")?;
    write!(h, "<div><span class=\"k\">PoW tip / finalized</span><span class=\"v\">{tip} / {finalized}</span></div>")?;
    write!(h, "<div><span class=\"k\">Certificates (7 days)</span><span class=\"v\">{}</span></div>", board.certs)?;
    write!(h, "<div><span class=\"k\">Mean signers</span><span class=\"v\">{:.1} / {}</span></div>", board.mean_signers, crate::roster::SEATS)?;
    write!(h, "<div><span class=\"k\">Signed by all</span><span class=\"v\">{:.0}%</span></div>", board.full_share * 100.0)?;
    let win = if w.open { format!("open until {}", w.closes) } else { format!("shut until {}", w.opens) };
    write!(h, "<div><span class=\"k\">Staking window</span><span class=\"v\">{win}</span></div>")?;
    write!(h, "</div></section>")?;

    if !alerts.is_empty() {
        write!(h, "<section class=\"callout\"><h2>Silent for 30 minutes or more</h2><p>")?;
        for r in &alerts {
            write!(h, "<span class=\"mono\">{}</span> (seat {}), last signed {} ago. ",
                crate::short_key(&r.key), r.seat.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                r.last_signed.map(|t| crate::finalizers::dur(board.to_time - t)).unwrap_or_else(|| "never".into()))?;
        }
        write!(h, "</p></section>")?;
    }

    write!(h, "<section><h2>Finalizer reliability, last 7 days</h2><div class=\"box\"><table><thead><tr>")?;
    write!(h, "<th>Seat</th><th>Finalizer</th><th class=\"n\">Share</th><th>Signed</th><th class=\"n\">In 12-signer</th><th class=\"n\">In 11</th><th class=\"n\">In 10</th><th class=\"n\">Outages ≥15 min</th><th class=\"n\">Longest</th></tr></thead><tbody>")?;
    for r in &board.rows {
        let p = |(e, s): (usize, usize)| if e == 0 { "-".to_string() } else { format!("{:.0}%", s as f64 / e as f64 * 100.0) };
        write!(h, "<tr><td>{}</td><td class=\"mono\">{}</td><td class=\"n\">{}</td><td>{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td></tr>",
            r.seat.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
            crate::short_key(&r.key),
            r.share.map(|s| format!("{:.1}%", s * 100.0)).unwrap_or_default(),
            rate_chip(r.rate()), p(r.by_size[0]), p(r.by_size[1]), p(r.by_size[2]),
            r.outages, if r.outages > 0 { crate::finalizers::dur(r.longest_outage_secs) } else { String::new() })?;
    }
    write!(h, "</tbody></table></div><p class=\"muted\">A certificate closes once more than 2/3 of power has signed. A finalizer that is in every 12-signer certificate but few 10- or 11-signer ones is online but late.</p></section>")?;

    write!(h, "<section><h2>Calendar</h2><div class=\"box\"><table><thead><tr><th class=\"n\">PoW height</th><th>Event</th><th>When</th><th>Detail</th></tr></thead><tbody>")?;
    let mut rows: Vec<(u32, String, String)> = vec![
        (if w.open { w.closes } else { w.opens }, if w.open { "Staking window closes".into() } else { "Staking window opens".into() }, "creates, unbonds and withdrawals".into()),
    ];
    for e in crate::schedule::events() {
        rows.push((e.height, e.what, e.detail));
    }
    rows.sort_by_key(|r| r.0);
    for (ht, what, detail) in rows.iter().filter(|r| r.0 + 3456 * 3 > tip) {
        write!(h, "<tr><td class=\"n\">{ht}</td><td>{}</td><td>{}</td><td class=\"muted\">{}</td></tr>", esc(what), esc(&eta(tip, tip_time, *ht)), esc(detail))?;
    }
    write!(h, "</tbody></table></div></section>")?;

    write!(h, "<section><h2>Slashfork impact</h2>")?;
    for s in &slash {
        write!(h, "<p>At PoW {} ({}), finalizer <span class=\"mono\">{}</span> is terminated. <strong>{} bond(s) worth {} cTAZ</strong> still point at it and will be burned unless retargeted first.{}</p>",
            s.height, esc(&eta(tip, tip_time, s.height)), crate::short_key(&s.key), s.live_bonds, ctaz(s.live_value),
            if s.burned_bonds > 0 { format!(" {} already burned.", s.burned_bonds) } else { String::new() })?;
    }
    write!(h, "</section>")?;

    if let Some(snap) = roster {
        write!(h, "<section><h2>Finalizer directory</h2><div class=\"box\"><table><thead><tr><th>Seat</th><th>Finalizer</th><th>Address</th><th class=\"n\">Power (cTAZ)</th><th class=\"n\">Reward bank</th><th class=\"n\">Live bonds</th><th class=\"n\">APR</th><th>Top funder</th></tr></thead><tbody>")?;
        for (i, m) in snap.members.iter().enumerate() {
            let b = bond_of.get(&m.pub_key);
            write!(h, "<tr><td>{}</td><td class=\"mono\">{}</td><td class=\"mono\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"n\">{}</td><td class=\"mono\">{}</td></tr>",
                if i < crate::roster::SEATS { (i + 1).to_string() } else { "-".into() },
                crate::short_key(&m.pub_key),
                esc(m.finalizer_address.as_deref().map(|a| if a.len() > 20 { &a[..20] } else { a }).unwrap_or("not revealed")),
                ctaz(m.voting_power as i64),
                m.reward_bank_zats.map(|z| ctaz(z as i64)).unwrap_or_default(),
                b.map(|b| b.live_bonds.to_string()).unwrap_or_default(),
                b.and_then(|b| b.apr).map(|a| format!("{:.1}%", a * 100.0)).unwrap_or_default(),
                esc(&b.and_then(|b| b.top_funder.as_ref()).map(|(a, _)| a.clone()).unwrap_or_default()))?;
        }
        write!(h, "</tbody></table></div><p class=\"muted\">Roster snapshot at PoW {}. APR is the growth of live bonds over their principal, annualised by time held.</p></section>", snap.pow_height)?;
    }

    write!(h, "<footer class=\"muted\"><p>Signers are read from the fat pointer in every PoW header. Keys are shown byte-reversed, as v20&#39;s RPCs, wallet and GUI show them. Calendar heights are copied from the node's consensus code.</p></footer>")?;
    write!(h, "</main></body></html>")?;
    Ok(h)
}
