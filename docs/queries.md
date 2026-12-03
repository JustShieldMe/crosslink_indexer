# Query cookbook

Analytics queries for finalizers, mining and staking. All run against `crosslink.sqlite`:

```sh
sqlite3 crosslink.sqlite
```

> Pubkeys, txids and block hashes come back as **raw** blobs. `hex()` in SQLite
> does *not* reverse them, so most values need reversing before they match node
> output. See [byte-order.md](byte-order.md). Joins between tables need no
> conversion.

---

## Finalizer behaviour

Certificates come from the fat pointers in PoW headers: `cert` has one row per
finalized BFT block some header points at, `cert_signer` who signed it. There is
no per-height roster, so "eligible" is taken as every certificate inside a
finalizer's own signing span. `crosslink-indexer finalizers` does the same with
a cut-off for finalizers that recently went quiet.

### Participation leaderboard

```sql
WITH span AS (
  SELECT pub_key, MIN(bft_height) AS first, MAX(bft_height) AS last, COUNT(*) AS signed
  FROM cert_signer GROUP BY pub_key
)
SELECT hex(s.pub_key) AS pub_key_raw, s.signed,
       (SELECT COUNT(*) FROM cert c WHERE c.bft_height BETWEEN s.first AND s.last) AS seen,
       ROUND(100.0 * s.signed /
             (SELECT COUNT(*) FROM cert c WHERE c.bft_height BETWEEN s.first AND s.last), 1) AS pct
FROM span s ORDER BY pct;
```

### Finalizers that have gone quiet

Seated finalizers ranked by how long ago they last signed.

```sql
SELECT hex(r.pub_key) AS pub_key_raw,
       ROUND(r.voting_power / 1e8) AS ctaz,
       (SELECT MAX(first_time) FROM cert) -
         (SELECT MAX(c.first_time) FROM cert c JOIN cert_signer s USING (bft_height)
          WHERE s.pub_key = r.pub_key) AS seconds_silent
FROM roster_snapshot r
WHERE r.pow_height = (SELECT MAX(pow_height) FROM roster_snapshot)
ORDER BY r.voting_power DESC LIMIT 12;
```

### Participation trend for one finalizer

Daily buckets, to see when behaviour changed.

```sql
SELECT date(c.first_time, 'unixepoch') AS day,
       COUNT(*) AS seen,
       SUM(s.pub_key IS NOT NULL) AS signed,
       ROUND(100.0 * SUM(s.pub_key IS NOT NULL) / COUNT(*), 1) AS pct
FROM cert c
LEFT JOIN cert_signer s ON s.bft_height = c.bft_height AND s.pub_key = :raw_key
GROUP BY day ORDER BY day;
```

### Late signers: inclusion by certificate size

A certificate closes once more than 2/3 of power has signed. A finalizer that is
in every 12-signer certificate but few 10- or 11-signer ones is online but late.

```sql
WITH size AS (SELECT bft_height, COUNT(*) AS n FROM cert_signer GROUP BY bft_height)
SELECT z.n AS cert_size, COUNT(*) AS certs,
       SUM(EXISTS (SELECT 1 FROM cert_signer s WHERE s.bft_height = z.bft_height AND s.pub_key = :raw_key)) AS included
FROM size z
WHERE z.bft_height >= (SELECT MIN(bft_height) FROM cert_signer WHERE pub_key = :raw_key)
GROUP BY z.n ORDER BY z.n DESC;
```

### Certificate size over time

```sql
WITH size AS (SELECT bft_height, COUNT(*) AS n FROM cert_signer GROUP BY bft_height)
SELECT date(c.first_time, 'unixepoch') AS day,
       ROUND(AVG(z.n), 2) AS mean_signers,
       ROUND(100.0 * SUM(z.n >= 12) / COUNT(*), 1) AS pct_full
FROM cert c JOIN size z USING (bft_height)
GROUP BY day ORDER BY day;
```

### Consensus rounds

Round 0 means decided first try. On this featurenet most heights decide in
round 3 or later.

```sql
SELECT round, COUNT(*) AS certs FROM cert GROUP BY round ORDER BY round;
```

### Finality stalls

Gaps between consecutive certificates, by the time of the first header that
carried each.

```sql
WITH g AS (
  SELECT bft_height, first_pow_height, first_time,
         first_time - LAG(first_time) OVER (ORDER BY bft_height) AS gap
  FROM cert
)
SELECT bft_height, first_pow_height, datetime(first_time, 'unixepoch') AS resumed, gap / 60 AS minutes
FROM g WHERE gap > 600 ORDER BY gap DESC;
```

### Byte-reversed signer entries

Some miners' builds wrote every signer key reversed (PoW 36,308-59,200). Those
entries are stored in roster order with `reversed = 1`:

```sql
SELECT MIN(c.first_pow_height), MAX(c.first_pow_height), COUNT(*)
FROM cert_signer s JOIN cert c USING (bft_height) WHERE s.reversed = 1;
```

### Stake concentration

```sql
WITH r AS (
  SELECT voting_power, ROW_NUMBER() OVER (ORDER BY voting_power DESC) AS seat
  FROM roster_snapshot WHERE pow_height = (SELECT MAX(pow_height) FROM roster_snapshot)
)
SELECT seat, ROUND(voting_power / 1e8) AS ctaz,
       ROUND(100.0 * SUM(voting_power) OVER (ORDER BY seat) /
             (SELECT SUM(voting_power) FROM r WHERE seat <= 12), 1) AS cumulative_pct
FROM r WHERE seat <= 12;
```

---

## Mining

### Miner distribution

```sql
SELECT miner_address,
       COUNT(*) AS blocks,
       ROUND(100.0 * COUNT(*) / (SELECT COUNT(*) FROM pow_block), 2) AS pct,
       ROUND(SUM(subsidy_zats) / 1e8, 2) AS ctaz
FROM pow_block WHERE miner_address IS NOT NULL
GROUP BY miner_address ORDER BY blocks DESC;
```

### Miner share over time

```sql
SELECT (height / 50000) * 50000 AS bucket, miner_address, COUNT(*) AS blocks
FROM pow_block WHERE miner_address IS NOT NULL
GROUP BY bucket, miner_address
HAVING blocks > 100
ORDER BY bucket, blocks DESC;
```

### Top miners' cumulative rewards over time

Ranks miners by lifetime reward, then walks daily cumulative earnings for just
that top 10 — the shape a "who's winning" chart wants.

```sql
WITH top_miners AS (
  SELECT miner_address, SUM(subsidy_zats) AS total_zats
  FROM pow_block
  WHERE miner_address IS NOT NULL AND height > 0
  GROUP BY miner_address
  ORDER BY total_zats DESC
  LIMIT 10
),
daily AS (
  SELECT date(time, 'unixepoch') AS day, miner_address, SUM(subsidy_zats) AS day_zats
  FROM pow_block
  WHERE height > 0 AND miner_address IN (SELECT miner_address FROM top_miners)
  GROUP BY day, miner_address
)
SELECT day, miner_address,
       ROUND(SUM(day_zats) OVER (PARTITION BY miner_address ORDER BY day) / 1e8, 4)
         AS cumulative_ctaz
FROM daily
ORDER BY miner_address, day;
```

> **`height > 0` is not a style choice — it excludes a bad timestamp.** Block 0
> carries a placeholder genesis time inherited from upstream Zcash params
> (`2016-10-28`), a decade before this devnet existed. Block 1's timestamp is
> the real inception (`2026-04-16` on this index). Include height 0 in a
> time-bucketed query and it opens the chart with a decade-wide empty gap.
> `time` is otherwise miner-supplied and not strictly monotonic — see
> [schema.md](schema.md#pow_block).
>
> Days with no block from a given miner are simply absent from `daily`, so a
> plotted line will skip from one dated point to the next rather than holding
> flat. To force a continuous line, left-join against a generated calendar
> (`WITH RECURSIVE`) and `COALESCE` missing days to 0 before the running sum.

### Block interval

`time` is miner-supplied, so clamp negatives before trusting the mean.

```sql
WITH d AS (
  SELECT height, time - LAG(time) OVER (ORDER BY height) AS gap
  FROM pow_block
)
SELECT (height / 50000) * 50000 AS bucket,
       COUNT(*) AS blocks,
       ROUND(AVG(gap), 1) AS mean_gap_s,
       MAX(gap) AS max_gap_s,
       SUM(gap < 0) AS negative_gaps
FROM d WHERE gap IS NOT NULL
GROUP BY bucket ORDER BY bucket;
```

### Difficulty and block size

```sql
SELECT (height / 10000) * 10000 AS bucket,
       ROUND(AVG(difficulty), 2) AS mean_difficulty,
       ROUND(AVG(size), 0)       AS mean_size_bytes,
       ROUND(AVG(tx_count), 2)   AS mean_txs
FROM pow_block GROUP BY bucket ORDER BY bucket;
```

---

## Staking

### Bonding activity over time

```sql
SELECT (height / 10000) * 10000 AS bucket,
       kind_name,
       COUNT(*) AS n,
       ROUND(SUM(amount_zats) / 1e8, 2) AS ctaz
FROM staking_action
GROUP BY bucket, kind_name ORDER BY bucket, n DESC;
```

### Cumulative stake bonded

```sql
SELECT height,
       ROUND(SUM(CASE WHEN kind_name = 'CreateNewDelegationBond'
                      THEN amount_zats
                      WHEN kind_name = 'WithdrawDelegationBond'
                      THEN -amount_zats ELSE 0 END)
             OVER (ORDER BY height) / 1e8, 2) AS cumulative_ctaz
FROM staking_action ORDER BY height;
```

> **The `WithdrawDelegationBond` amount does not reconcile with what that bond
> staked.** One bond created for 0.01 ctaz withdrew 599.5655 ctaz — a 59,957×
> return — while another created for 10 ctaz withdrew 10.0052, almost exactly
> its principal. There is no consistent rate across the 6 withdrawals this
> chain has ever seen (ratios from 1.0× to 59,957×). At *daily* resolution the
> effect is invisible — 824 ctaz of withdrawals against 2.16M ever bonded — but
> at block resolution this query's running total goes **negative** for heights
> 337–626, which no real "stake bonded" figure can be. Don't read a "yield"
> out of `amount_zats` on either side of a bond; see
> [findings.md](findings.md#withdrawal-amounts-dont-reconcile-with-principal).

### Lifecycle of one bond

```sql
SELECT height, kind_name,
       ROUND(amount_zats / 1e8, 4) AS ctaz,
       hex(target_finalizer) AS target_raw
FROM staking_action WHERE bond_key = :raw_bond_key ORDER BY height;
```

### Bonds that never completed the cycle

Created and began unbonding, but never withdrew.

```sql
SELECT hex(bond_key) AS bond_raw,
       MIN(height) AS created,
       MAX(height) AS last_action
FROM staking_action GROUP BY bond_key
HAVING SUM(kind_name = 'BeginDelegationUnbonding') > 0
   AND SUM(kind_name = 'WithdrawDelegationBond')   = 0;
```

### Where stake is being delegated

```sql
SELECT hex(target_finalizer) AS finalizer_raw,
       COUNT(*) AS bonds,
       ROUND(SUM(amount_zats) / 1e8, 2) AS ctaz
FROM staking_action
WHERE kind_name = 'CreateNewDelegationBond'
GROUP BY target_finalizer ORDER BY ctaz DESC;
```

### Retarget churn

Finalizers stake is moving away from, and toward.

```sql
SELECT hex(target_finalizer) AS moved_to_raw, COUNT(*) AS retargets
FROM staking_action WHERE kind_name = 'RetargetDelegationBond'
GROUP BY target_finalizer ORDER BY retargets DESC;
```

### Staking window usage

Where in the 10,368-block staking period actions land (the window is the first
3,456 blocks).

```sql
SELECT period_offset / 288 * 288 AS offset_bucket, COUNT(*) AS n
FROM staking_action GROUP BY offset_bucket ORDER BY offset_bucket;
```

Actions consensus would reject (mirrors `check_staking_day_window`: Retarget
and Convert are exempt). There should be none.

```sql
SELECT height, period_offset, kind_name, ROUND(amount_zats / 1e8, 4) AS ctaz
FROM staking_action
WHERE period_offset >= 3456
  AND kind_name NOT IN ('RetargetDelegationBond', 'ConvertFinalizerRewardToDelegationBond')
  AND height NOT IN (1120, 2320, 2620, 2621, 3224)
ORDER BY height;
```

### Bond values and yield

Run `crosslink-indexer bonds` first; it fills `bond` and asks the node for each
bond's value.

```sql
SELECT hex(target_finalizer) AS finalizer_raw,
       COUNT(*) AS live_bonds,
       ROUND(SUM(principal_zats) / 1e8) AS principal,
       ROUND(SUM(rpc_amount_zats) / 1e8) AS value_now,
       ROUND(100.0 * (SUM(rpc_amount_zats) - SUM(principal_zats)) / SUM(principal_zats), 1) AS growth_pct
FROM bond WHERE rpc_status IN (0, 1)
GROUP BY target_finalizer ORDER BY value_now DESC;
```

### Who funds each finalizer

```sql
SELECT hex(target_finalizer) AS finalizer_raw, funder_address,
       COUNT(*) AS bonds, ROUND(SUM(principal_zats) / 1e8) AS principal
FROM bond WHERE rpc_status IN (0, 1) AND funder_address IS NOT NULL
GROUP BY target_finalizer, funder_address
ORDER BY finalizer_raw, principal DESC;
```

---

## Cross-chain

### Which BFT block each PoW header points at

```sql
SELECT height, datetime(time, 'unixepoch') AS time, fp_bft_height, fp_round, fp_signers
FROM pow_block ORDER BY height DESC LIMIT 20;
```

### BFT blocks finalized per day

```sql
SELECT date(first_time, 'unixepoch') AS day, COUNT(*) AS certs, ROUND(AVG(round), 2) AS mean_round
FROM cert GROUP BY day ORDER BY day;
```

### Time from stake to voting power

When a newly funded finalizer first signed, against its first bond.

```sql
SELECT hex(b.target_finalizer) AS finalizer_raw,
       MIN(b.created_height) AS first_bond_pow_height,
       (SELECT MIN(c.first_pow_height) FROM cert c JOIN cert_signer s USING (bft_height)
        WHERE s.pub_key = b.target_finalizer) AS first_signed_pow_height
FROM bond b GROUP BY b.target_finalizer
HAVING first_signed_pow_height IS NOT NULL ORDER BY first_bond_pow_height;
```

---

## Exporting

```sh
sqlite3 -header -csv crosslink.sqlite "SELECT ...;" > out.csv
```

For heavier analysis, the two large tables scan much faster in DuckDB over the
same file:

```sql
INSTALL sqlite; LOAD sqlite;
SELECT * FROM sqlite_scan('crosslink.sqlite', 'cert_signer') LIMIT 10;
```
