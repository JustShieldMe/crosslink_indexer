# CLI reference

```
crosslink-indexer [--db <PATH>] [--rpc <URL>] <COMMAND>
```

`--db` defaults to `crosslink.sqlite` in the working directory and is created on
first use, with WAL journaling so queries keep working while a backfill writes.
`--rpc` defaults to `http://127.0.0.1:8232/`. Both are global.

Commands: [`pow`](#pow) · [`roster`](#roster) · [`bonds`](#bonds) ·
[`finalizers`](#finalizers) · [`finalizer`](#finalizer) · [`calendar`](#calendar) ·
[`slash`](#slash) · [`dashboard`](#dashboard) · [`stats`](#stats)

---

## `pow`

Index PoW blocks, staking actions and BFT certificates. Populates `pow_block`,
`staking_action`, `cert` and `cert_signer`.

```
crosslink-indexer pow [--from <H>] [--to <H>] [--batch <N>] [--threads <N>] [--quiet]
```

| Flag | Default | Description |
|---|---|---|
| `--from <H>` | resume point | First height. Defaults to one past the last indexed height. |
| `--to <H>` | finalized height | Last height. Never past the BFT-finalized height. |
| `--batch <N>` | `500` | Blocks per SQLite transaction. |
| `--threads <N>` | `8` | Parallel RPC fetches. |
| `--quiet` | off | Suppress per-batch progress lines. |

```
$ crosslink-indexer pow --from 0 --quiet
indexing PoW blocks 0..=161814 (finalized 161814)
indexed 161815 blocks, found 10952 staking actions
put 8677 byte-reversed signer entries back in roster order
```

### Notes

* **Finalized only.** About 3% of tip blocks are orphaned on this network, so
  ingest stops at `get_tfl_final_block_height_and_hash`. On start it also checks
  the last indexed blocks against the node and deletes any that have left the
  best chain (databases filled by older builds indexed to the tip).
* Each block costs two RPCs: `getblock <h> 2` and the raw header, whose fat
  pointer gives the certificate. A new bond costs one more, to find the address
  that funded it.
* Each batch commits atomically and updates the resume marker. Rows are written
  with `INSERT OR REPLACE`, so re-indexing a range is idempotent.
* A transaction that fails to parse produces a warning on stderr and is skipped.
  **Treat any such warning as a parser that is behind the network** (see
  [operations.md](operations.md#upgrades)).
* After each run, signer keys written byte-reversed by some miners
  (PoW 36,308–59,200) are put back in roster order, flagged `reversed = 1`.

---

## `roster`

Snapshot the roster into `roster_snapshot` and print it.

```
$ crosslink-indexer roster
roster at PoW 161824 (27 entries, 12 seats)

seat  finalizer (raw)      power (cTAZ)   share  bank (cTAZ)  address
   1  ee8d588e…a73982         169978.95  23.02%      4651.06  (not revealed)
   ...
2 finalizer(s) hold more than 1/3 of seated power and can halt finality.
```

Uses `get_tfl_roster_with_addresses` (v18) when the node has it, which fills in
each finalizer's `zfinv1` address; older nodes fall back to
`get_tfl_roster_zats`, whose addresses are always null. Reward banks come from
`getfinalizerrewardbalance`. A v20 node prints roster keys byte-reversed; the
indexer detects this and stores them raw either way (see
[byte-order.md](byte-order.md)). `finalizers`, `slash` and `dashboard` take a
snapshot automatically if none is stored.

---

## `bonds`

Rebuild the `bond` table from staking actions, then ask the node what each
bond is worth.

```
crosslink-indexer bonds [--no-rpc] [--threads <N>]
crosslink-indexer bonds --key <BOND_KEY>
```

| Flag | Description |
|---|---|
| `--no-rpc` | Rebuild from actions only; skip `getbondinfo`. |
| `--key <HEX>` | Print one bond's full history, including the `spends` field of v18 spending actions. Takes the key in either byte order: as the v20 wallet and RPCs print it, or raw. |

Prints bonds by status (active, unbonding, withdrawn, burned) and, per
finalizer, the live bonds, principal, value now, annualised growth (APR) and
the address that funded the most principal. Value includes rewards, which grow
bonds without a transaction, so only `getbondinfo` knows it; withdrawn bonds are
fetched once and then left alone.

---

## `finalizers`

Reliability board over recent certificates.

```
crosslink-indexer finalizers [--days <D>] [--outage-minutes <M>] [--alert-minutes <M>]
```

| Flag | Default | Description |
|---|---|---|
| `--days` | `7` | Days of certificates to score. |
| `--outage-minutes` | `15` | Shortest run of missed certificates counted as an outage. |
| `--alert-minutes` | off | Only list seated finalizers silent at least this long; exit 2 if any. |

```
seat finalizer (raw)     share  signed    @12   @11   @10  @<=9  outages   longest   last seen
   5 e7b68007…a76340      9.2%   46.1%   100%   45%   33%   21%       46     2.7 h  14 min ago
   8 09445c8c…583c43      6.4%   62.5%   100%   77%   44%   33%        0             0 min ago
```

`@N` is the share of N-signer certificates that include the finalizer. A
certificate closes once more than 2/3 of power has signed, so a finalizer with
a high `@12` and a low `@10`/`@11` is online but late. Many outages, like seat 5
above, is a finalizer going away and coming back.

A finalizer is counted as eligible from its first signature to its last, or to
the end of the window if it signed in the window's final 6 hours.

---

## `finalizer`

Detail for one finalizer. The key may be given in either byte order.

```
$ crosslink-indexer finalizer 09445c8c15b39c61c34ebc76a473976bdf42e22e8ce5cf3874bc435629583c43
finalizer 09445c8c15b39c61c34ebc76a473976bdf42e22e8ce5cf3874bc435629583c43
  signed BFT heights: 12734 .. 111196
  signed / seen     : 51532 / 82723  (62.3%)
  last   1000 heights: 369/775  (47.6%)
  last  10000 heights: 4469/7911  (56.5%)
  live bonds        : 392, 45971.92 cTAZ (run `bonds` to refresh)
```

"Seen" counts certificates some header pointed at, which is fewer than the BFT
heights in the range.

---

## `calendar`

The staking window and every scheduled height: network upgrades, each release's
end-of-support warning and halt, and slashforks, with UTC estimates at 25 s per
block.

```
staking calendar: period 10368, window 3456 blocks
  window OPEN: block 1289 of 3456; closes at 221184 ~2026-12-03 12:20 UTC (in 15 h)
  ...
  213000  FeaturenetUpgrade4 activates         passed                             v19: withdrawals wait for finality
  237014  v19 nodes stop                       ~2026-12-08 02:16 UTC (in 5 days)  end of support
  238792  v20 nodes start warning              ~2026-12-08 14:37 UTC (in 5 days)  released at 214600
  262984  v20 nodes stop                       ~2026-12-15 14:37 UTC (in 12 days) end of support
```

The heights are copied from the node's consensus code (sources in
`src/schedule.rs`); update them there when a release moves one.

---

## `slash`

For each scheduled slashfork, the terminated finalizers and the bonds still
delegated to them, which are burned at activation unless retargeted first.
After activation, bonds the node reports as burned (`getbondinfo` status 3).

v20 ships no slashfork, so this prints `no slashfork is scheduled`. v19 and
earlier shipped one at PoW 228,096; v20 withdrew it because BFT never received
that schedule, and shipping it would have forked BFT at height 2158.

---

## `dashboard`

Write one self-contained HTML page (no scripts, no external requests): summary,
silent-finalizer alert, the 7-day reliability board, the calendar, slash
impact, and the finalizer directory with stake, reward bank, live bonds, APR
and top funder.

```
crosslink-indexer dashboard --out board.html
```

---

## `stats`

Summary of everything indexed, plus any staking action consensus would have
rejected for being outside the staking window (Retarget and Convert are
exempt). There should be none; one means the calendar constants are wrong.

---

## Exit codes

`0` on success; `2` from `finalizers --alert-minutes` when a seated finalizer is
silent; nonzero with a message on stderr for an unreachable RPC endpoint or an
unreadable database.
