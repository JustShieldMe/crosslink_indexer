# Concepts

What the data actually means. Read this before [queries.md](queries.md) —
several columns are easy to misinterpret without it.

## Two chains

Crosslink runs a **proof-of-work chain** and a **BFT (proof-of-stake)
finalization chain** side by side.

* The **PoW chain** produces blocks the usual Zcash way, every 25 seconds.
* The **BFT chain** is a separate chain of *decided blocks*, each finalizing a
  PoW block a few blocks behind the tip. Its heights are independent: BFT
  ~111,000 when PoW was at ~162,000 on the featurenet.

Every PoW header ends with a **fat pointer** to the latest finalized BFT block:
its hash, height and round, plus the certificate's signatures. That is how the
two chains link, and it is the indexer's only source of BFT history
(`pow_block.fp_bft_height`, `cert`, `cert_signer`). When two BFT blocks are
decided between consecutive PoW blocks, the next header points at the later
one, so about a fifth of BFT heights never appear.

```sql
SELECT height, fp_bft_height, fp_round, fp_signers FROM pow_block ORDER BY height DESC LIMIT 10;
```

## Finalizers, rosters, and certificates

A **finalizer** is a participant in BFT consensus, identified by a 32-byte
ed25519 public key.

The **roster** is the set of finalizers eligible to vote at a given BFT height,
each with a **voting power** in zatoshis — the total stake delegated to them.
The roster changes over time as bonds are created and retargeted; on this
network it grew from 1 to 48 members.

A **certificate** (`FatPointerToBftBlock` in the source) is the proof that a
block was decided: a vote — block hash, height, round — plus the signatures of
the finalizers who voted for it.

The roster holds every finalizer with stake, but only the top **12 by voting
power** are seated and vote. Voting power equals a finalizer's live bonds plus
its unconverted reward bank.

### Participation: the central idea

`cert_signer` says who *did* sign each certificate. Who *could* have is not
recorded anywhere public, so eligibility is inferred from each finalizer's own
signing span.

> **A certificate closes as soon as more than two thirds of power has signed.**
> A finalizer missing from a certificate may simply have been late. Inclusion by
> certificate size tells the two apart: a finalizer in every 12-signer
> certificate but few 10- or 11-signer ones is online and slow. See
> `crosslink-indexer finalizers`.

### Rounds

`cert.round` is the consensus round that produced the decision. Round 0 means
decided first try. On the featurenet only about 4% of heights decide in round 0
and the median is round 4, so a nonzero round is normal, not an incident.

## Staking

### The staking period and window

Staking actions are only valid in a recurring window (featurenet calendar,
`zcash_primitives::transaction`):

```
STAKING_PERIOD     = 10,368 blocks  "a staking day", about three days at 25 s
STAKING_DAY_WINDOW =  3,456 blocks  actions allowed when height % 10368 < 3456
```

`staking_action.period_offset` is `height % 10368`, stored so a violation shows
up as data rather than being normalised away. `crosslink-indexer calendar`
shows where the network is in the cycle.

Carve-outs in the consensus rule (`check_staking_day_window` in
`zebra-consensus`):

* `RetargetDelegationBond` and `ConvertFinalizerRewardToDelegationBond` are
  **exempt** and may be submitted at any time.
* Heights **1120, 2320, 2620, 2621, 3224** are hardcoded exceptions.

A related rule, `STAKING_ACTION_DELAY` (= `STAKING_DAY_WINDOW + 5` = 75 blocks),
requires that many blocks to pass between actions on the same bond.

### Bonds and their lifecycle

A **bond** is a delegation of stake to a finalizer, identified by
`bond_key` — a unique public key generated per bond (`unique_pubkey` in the
action). The normal lifecycle (or `ConvertFinalizerRewardToDelegationBond`
in place of the create, for a bond made from a reward bank):

```
CreateNewDelegationBond   -> bond exists, amount_zats staked to target_finalizer
  RetargetDelegationBond  -> optional, any number of times, moves it to a new finalizer
BeginDelegationUnbonding  -> starts unbonding
WithdrawDelegationBond    -> funds withdrawn, amount_zats returned
```

Trace one bond with:

```sql
SELECT height, kind_name, amount_zats FROM staking_action
WHERE bond_key = ? ORDER BY height;
```

### Action kinds

| `kind` | Name | `amount_zats` | Finalizer columns |
|---|---|---|---|
| 0 | `Null` | — | never indexed |
| 1 | `CreateNewDelegationBond` | amount staked | `target_finalizer` |
| 2 | `BeginDelegationUnbonding` | 0 | none |
| 3 | `WithdrawDelegationBond` | amount withdrawn | none |
| 4 | `RetargetDelegationBond` | 0 | `from_finalizer`, `to_finalizer` |
| 5 | `ConvertFinalizerRewardToDelegationBond` | amount moved out of the reward bank | `target_finalizer` |

On the wire, v18 adds tags 6, 7 and 8 for the spending forms of 2, 3 and 4;
they are stored with `kind` 2, 3 or 4 and `spends` set. A `0` amount for a
retarget is meaningful (nothing moved), not missing data.

Amounts are in **zatoshis**; divide by `1e8` for ctaz.

## Mining

`pow_block` is ordinary chain data. `miner_address` and `subsidy_zats` come from
the **first output of the coinbase transaction**, which is the miner's payout;
later coinbase outputs are funding streams and are not attributed to the miner.

`difficulty` and `bits` are as the node reports them. `time` is the block header
timestamp (seconds, UTC) and is miner-supplied, so it is not perfectly monotonic
— use height for ordering and treat `time` as approximate.

## Network upgrades

Each featurenet upgrade (`FeaturenetUpgrade1` at PoW 55,296, `2` at 165,000,
`3` at 189,000) gives transactions a new consensus branch id. A parser built
against an older monolith rejects every staking transaction carrying an id it
does not know, which is how a v14 build of this indexer missed every staking
action after 55,296. v18 also adds **spending** variants of unbond, withdraw and
retarget (wire tags 6–8) that name the bond version they act on; they are stored
under their base kind with `staking_action.spends` set.

## Rewards, slashing and value

* **Bond value.** Rewards grow bonds without a transaction, so only
  `getbondinfo` knows what a bond is worth. `crosslink-indexer bonds` stores
  that next to the principal, which gives growth and an annualised rate per
  finalizer.
* **Reward banks.** A finalizer's commission accrues in a bank
  (`getfinalizerrewardbalance`) until converted into a bond.
* **Slashing.** A slashfork burns every bond still delegated to a terminated
  finalizer at its activation height, with no transaction. `getbondinfo`
  reports such bonds as status 3 (burned); `crosslink-indexer slash` lists the
  bonds at risk beforehand.

## What is *not* in the data

* **Who could have signed at each height.** See above.
* **Votes in failed rounds.** The fat pointer carries only the winning round's
  certificate.
