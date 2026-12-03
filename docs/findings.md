# Findings

The first section is from the **current featurenet** (v20, PoW ~219k / BFT
~158k, indexed 2026-12-02). Everything after it is from the previous devnet;
see the note there.

---

## Latest finality stall: BFT 158,074, caused by a 17-minute PoW pause

**What happened.** On 2026-12-02 BFT height 158,073 was decided at 19:58:40
UTC, and 158,074 was not decided until 20:16:57. That is 18 minutes and 44
failed rounds, the longest stall since the network moved to v20. Rounds 0–43
had **no proposal at all**: every finalizer prevoted and precommitted nil, and
the round timeout grew from about 3 s to about 45 s.

**Cause: no PoW block to propose on.** PoW block 218,888 was mined at
19:58:34; 218,889 not until 20:15:16 (a 1,002 s gap, when the 20 blocks before
it averaged 7.5 s). A BFT block finalizes a PoW snapshot and must carry the σ = 4
PoW headers above it (`bc_confirmation_depth_sigma`). 158,073 had used
everything up to 218,888, so 158,074 needed PoW 218,889 before any finalizer
could propose. When 218,889 arrived, 158,074 was decided within 1.7 minutes, in
round 44. Most of that wait was the round timeout, which had grown by then.

| Time (UTC) | PoW tip | BFT |
|---|---|---|
| 19:58:34 | 218,888 mined | |
| 19:58:40 | | 158,073 decided |
| 19:58:40 – 20:16:57 | no block | 158,074: rounds 0–43, no proposal, all nil |
| 20:15:16 | 218,889 mined, by a small miner | |
| 20:16:57 | | 158,074 decided, round 44 |
| 20:18:46 | 218,894 | 158,075 decided after 12 rounds, then normal |

**Why PoW paused.** Over the last 500 blocks two miners, `tmHU16wu…` (52%) and
`tmEnjkwb…` (32%), produced 84% of blocks. Both stopped producing at 218,888
together, and both were back within one or two blocks once a small miner
extended the chain. That pattern repeats at every pause today:

* **Not difficulty.** Difficulty before the pause was 29,668, and the blocks just
  before were coming every few seconds at that level. After the pause the big
  miners resumed at the same or a higher difficulty. A miner leaving because
  difficulty rose would not return at a higher one.
* **Not a consensus cap.** The tip was 5 blocks above the finalized height.
  v20 has no rule that refuses a PoW block at that gap: the σ rule only sets a
  minimum depth for a carried certificate, and `FINALITY_LIVENESS_ALLOWANCE`
  only gates the PoS payout, which is disabled.
* **Not a fork or rejection.** The node logged no rejected blocks, no reorgs
  and no competing tips during the pause. Its own templates for 218,889
  refreshed normally and picked up 158,073.
* **It began when the second big miner arrived.** `tmEnjkwb…` first mined on
  2026-11-28 and there were no pauses over 5 minutes on 11-28 or 11-29.
  `tmHU16wu…` first mined at 06:37 UTC on 2026-11-30 (PoW 210,561); the first
  pause came at 07:00 that day.

So the two dominant miners stall on the same height at the same time, and only
a new tip from someone else gets them going again. What makes them stop is
inside their mining setups and can't be seen from chain data or from one
node's log. One likely explanation is a template or work-distribution path that
does not move on until the tip changes.

**How often.** PoW gaps over 5 minutes, by UTC day:

| Day | Blocks | Mean spacing | Gaps > 5 min | Gaps > 10 min | Longest |
|---|---|---|---|---|---|
| 11-28 | 3,418 | 25.3 s | 0 | 0 | 4 min |
| 11-29 | 3,439 | 25.1 s | 0 | 0 | 4 min |
| 11-30 | 3,304 | 26.1 s | 19 | 2 | 14 min |
| 12-01 | 3,301 | 26.1 s | 30 | 3 | 14 min |
| 12-02 (to 21:17) | 2,784 | 27.0 s | 46 | 10 | 16 min |

Mean spacing still holds near the 25 s target, because the difficulty
adjustment averages the bursts and the pauses together. That hides the problem
from a blocks-per-day chart. On 12-02 BFT needed 30 or more rounds at 20
heights. Every one of them waited on a PoW gap of 4.9 to 16.7 minutes, measured
between the PoW blocks that carried it and the previous certificate. The earlier stall
observed live at BFT 156,616 (about 04:30 UTC) had the same shape: PoW paused
at 216,876 and again at 216,877 (5 and 8 minutes), and a small miner broke
both.

**What would help.**
* Operators of the two large miners: check what your miner does between a
  BFT decision and the next tip.
* Protocol: BFT liveness depends on PoW liveness here. While PoW pauses, BFT
  cannot even propose, and the round timeout keeps growing, so the stall
  outlasts the pause.

**Verification.** Rounds and timings are from this node's BFT log
(`8:158074.<round>` lines: no `PROPOSAL_CHUNK` until round 44). PoW times,
miners and difficulty are from `pow_block`. The σ and allowance rules are read
from v20's `zebra-state/src/new_network/bft.rs` and `zcash_primitives` `bft.rs`.
Reproduce the gap list with:

```sql
WITH p AS (SELECT height, time, miner_address m,
                  time - LAG(time) OVER (ORDER BY height) dt,
                  LAG(miner_address) OVER (ORDER BY height) pm
           FROM pow_block)
SELECT height, datetime(time - dt, 'unixepoch') AS paused_at, dt / 60 AS minutes,
       substr(pm, 1, 8) AS last_before, substr(m, 1, 8) AS broke_it
FROM p WHERE dt > 300 ORDER BY height DESC LIMIT 25;
```

---

## Previous devnet

> **These findings are from the previous devnet** (PoW ~515k, indexed from
> `pos.chain` before v16). Heights, keys and the 150-block staking calendar here
> belong to that chain, not the current featurenet.

Things the index surfaced that were not visible from RPC alone. Each is stated
with how it was verified and how confident that verification is, because the
indexer can establish *what is in the chain* but not *what the rules were when
each block was accepted*.

Findings are from a devnet node at PoW ~515,600 / BFT ~99,400.

---

## A finalizer that has never signed

`034ad1af698987ba532b7a9acbaecebae8af0d5057cccda0e48d2e0acd3487fe` (RPC display
order) has been in the roster since **BFT height 13,737**, holds roughly
**98,166 ctaz** of voting power, and has signed **0 of 85,622** certificates.

```
$ crosslink-indexer finalizer 034ad1af698987ba532b7a9acbaecebae8af0d5057cccda0e48d2e0acd3487fe
  in roster heights : 13737 .. 99358
  eligible / signed : 85622 / 0  (0.0%)
  mean voting power : 98165.9236 ctaz
  last   100 heights : 0/100  (0.0%)
```

**Verification.** Independently corroborated by the live node:
`get_tfl_recency_status` reports zero votes for this key. This is not a decoding
artefact.

**Why it matters.** Stake delegated here is inert: it counts toward
`roster_power` (the denominator for the two-thirds threshold) while never
contributing to `signer_power`. Enough such stake pushes the network toward the
liveness threshold without any finalizer visibly misbehaving.

Others sit in between — one finalizer holds ~229,549 ctaz at a 16.4%
signing rate over recent heights. `participation --from <recent>` lists them.

---

## 28 staking actions outside the window that consensus does not exempt

`stats` reports 28 staking actions where `height % 150 >= 70`, after applying
the consensus predicate exactly — `RetargetDelegationBond` exempt, and heights
1120, 2320, 2620, 2621, 3224 hardcoded exceptions.

They run from height **352,270 to 513,220**, all at offsets 70–77, just past the
window boundary.

**Verification.** Confirmed directly against the node, not just internally:

```
$ getrawtransaction f2cff876f7fe54223213c2db06b0a4416e065cc21ada67099e294a14b7857ebd 1
  height 352270, version 7 (VCrosslink), height % 150 = 70
```

These are main-chain transactions. `check_staking_day_window` is live in the
verification path (`zebra-consensus/src/transaction.rs:411`), and the rule as
written would reject them.

**What is not established.** Why they were accepted. The most likely reading is
that they predate the rule reaching its current form and the exception list was
never extended past the early heights — the same pattern its own
`TODO: @Prod @Season2 remove this temporary cruft` comment describes. But the
indexer cannot see which rules were in force at each height, so this is a
hypothesis, not a conclusion.

**Why it may matter.** If the current rule is what a fresh verifying sync would
apply, a resync from genesis would fail at height 352,270. Worth confirming
before anyone attempts one.

Reported as a **NOTE** rather than a WARNING for exactly this reason.

---

## Corroboration that the decoder is correct

The consensus exception list — heights **1120, 2320, 2620, 2621, 3224** — was
rediscovered from raw transaction bytes by an earlier version of the check that
knew nothing about it. Before the carve-outs were applied, the naive rule
reported 184 violations:

| Category | Count |
|---|---|
| `RetargetDelegationBond` (exempt by rule) | 151 |
| The five hardcoded exception heights | 5 |
| Genuine, unexplained | 28 |

That the decoder independently lands on precisely the five heights the node
hardcodes is strong evidence it is reading the `VCrosslink` format correctly.

A second, independent check: decoded staking amounts match the operator's own
staking script logs to four decimal places — `4.5003 ctaz` at 21:56 and
`5.4998 ctaz` at 22:22 appear at heights 515,277 and 515,415.

---

## Consensus rarely decides on the first round

`cert_round` distribution over ~99,000 BFT blocks:

| Round | Blocks |
|---|---|
| 0 | 4,586 |
| 1 | 23,391 |
| 2 | 28,220 |
| 3 | 20,282 |
| 4 | 12,251 |
| 5 | 6,179 |
| 6+ | ~4,000 |

Round 0 — decided first try — is the **minority**, under 5%. The mode is round
2. This is stated as an observation, not a defect: it is the network's normal
operating profile, and the useful signal is *drift* in this distribution rather
than any single value.

---

## Finality stalls are rare, isolated, and correlate with small quorums

99.91% of BFT heights decide in under 10 rounds. 86 (0.09%) needed 10 or more;
13 of those (0.013%) needed 30 or more, up to **281** at height 20,626. The 5
most recent, all within the last three weeks of indexed history:

| BFT height | Date (UTC) | Rounds | Final quorum | Margin |
|---|---|---|---|---|
| 90,732 | 2026-09-02 07:44 | 46 | 12/39 | 69.4% |
| 90,652 | 2026-09-01 23:31 | 70 | 11/39 | 67.1% |
| 88,248 | 2026-09-01 02:16 | 19 | 16/39 | 78.8% |
| 53,835 | 2026-08-19 13:48 | 68 | 9/37 | 66.8% |
| 50,886 | 2026-08-17 03:20 | 155 | 9/36 | 67.8% |

Height 88,248 was the tail of a tighter cluster — seven heights between
88,239 and 88,248, all within one hour on 2026-09-01, each needing 10–19
rounds at a comfortable 73.7–78.8% margin. The two severe stalls 21 hours
later (90,652, 90,732) look different in character: fewer, larger-power
signers, and margins sitting close to the 66.7% threshold (67.1%, 69.4%).

**Verification.** For all 5 heights, checked directly against `roster_entry`
rather than assumed:

* **Roster composition is byte-for-byte identical** the height before, during,
  and after every one — no finalizer joined or left, and `roster_power` moved
  only by routine stake accrual. Membership churn is ruled out.
* **Every stall resolves by the very next height** — round 0–2 in 4 of 5 cases.
  Nothing about these is a sustained network split; each is a self-contained,
  single-height event.
* Across the full 86-height tail, heights needing 30+ rounds were decided by
  fewer final signers on average than heights needing 10–29 (mean 8.5 vs
  10.8 signers; correlation −0.30 between round count and signer count). Not a
  strong correlation, but directionally consistent with the idea that a
  smaller, more concentrated winning coalition takes longer to assemble.
* The finalizer with a lifetime 0% signing rate (see above) was in the roster
  at all 5, holding 2.9–3.5% of total power each time — a permanent, small
  drag on the achievable margin, but nowhere near enough on its own to explain
  a climb to 155 or 281 rounds.

**What is not established.** `bft_signature` records only the *winning*
round's signers — `pos.chain` does not retain who was asked and did not answer
in the rounds that failed before it (see [limits](schema.md#limits)). So this
can rule causes out and surface correlates, but cannot name which specific
finalizer(s) were slow to respond in a given stall, or distinguish network
latency, load, and a leader-rotation quirk from each other. That would need
instrumentation on the node itself.

Reproduce this with the queries in [queries.md](queries.md#finality-stalls).

---

## Signature count is a poor proxy for finality health

Certificates typically carry 14–18 signatures against rosters of 37–48 members,
which looks alarming until weighted by power. Mean `signer_power / roster_power`
is **79.8%**, comfortably above the 66.7% threshold.

Any dashboard built on `signer_count / roster_size` will show a false crisis.
Use `signer_power / roster_power`; `bft_block` stores both precomputed.

---

## Withdrawal amounts don't reconcile with principal

Every `WithdrawDelegationBond` this chain has ever recorded, against what that
same `bond_key`'s `CreateNewDelegationBond` originally staked:

| Created (ctaz) | Withdrawn (ctaz) | Ratio |
|---|---|---|
| 0.01 | 0.0375 | 3.75× |
| 0.01 | 599.5655 | 59,957× |
| 10.0 | 20.8661 | 2.09× |
| 10.0 | 76.7404 | 7.67× |
| 10.0 | 10.0052 | 1.00× |
| 100.0 | 116.9735 | 1.17× |

**Verification.** Direct join of the two actions on `bond_key`, both kinds
appearing exactly as decoded — not a display or byte-order artefact (these are
small amounts, easy to eyeball, and the same 6 bonds are the only ones with a
matching `BeginDelegationUnbonding` first, i.e. the lifecycle order holds).

**Why it's not just yield.** [concepts.md](concepts.md#what-is-not-in-the-data)
already notes no field separates yield from principal — but a devnet staking
mechanism returning nearly **60,000 times** a 0.01 ctaz stake within 301
blocks isn't a yield rate by any plausible model. The more likely reading,
consistent with an earlier finding that decoded amounts matched an operator's
own staking script logs to four decimal places, is that these are
test/operator-driven withdrawals on a workshop devnet rather than organic
economic activity — but the indexer has no way to confirm intent, only what
was recorded.

**Why it matters.** The [cumulative stake bonded](queries.md#cumulative-stake-bonded)
query nets `CreateNewDelegationBond` against `WithdrawDelegationBond` by
design — reasonable, since both are principal movements by kind. But because
withdrawal amounts don't track what was staked, that running total goes
**negative** for BFT heights 337–626 (it recovers once later creates outrun
the anomaly), which no real bonded-stake figure can be. At daily resolution
the effect disappears — 824 ctaz of withdrawals against 2.16M ever bonded — so
this is a per-bond irregularity, not a threat to the macro trend.

**What is not established.** Whether this is intentional test behaviour, a
quirk of how the operator's staking script computed withdrawal amounts, or
something in the consensus code that isn't visible from decoded transaction
bytes alone. Six data points is not enough to fit a model to.
