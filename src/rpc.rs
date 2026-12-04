//! JSON-RPC client for the node.
//!
//! `Rpc` is `Clone + Sync` (the agent pools connections internally) so the
//! ingest can fan block fetches out over several threads sharing one client.

use anyhow::{Context, Result};
use std::time::Duration;

#[derive(Clone)]
pub struct Rpc {
    url: String,
    agent: ureq::Agent,
    keys_reversed: std::sync::Arc<std::sync::OnceLock<bool>>,
}

impl Rpc {
    pub fn new(url: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(60))
            // Pooled connections are what make a full backfill finish in
            // minutes instead of hours; one per fetch thread plus slack.
            .max_idle_connections_per_host(32)
            .build();
        Self { url: url.to_string(), agent, keys_reversed: Default::default() }
    }

    pub fn call(&self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let resp: serde_json::Value = self
            .agent
            .post(&self.url)
            .set("Content-Type", "application/json")
            .send_json(&body)
            .with_context(|| format!("RPC {method} failed"))?
            .into_json()?;
        if let Some(err) = resp.get("error") {
            if !err.is_null() {
                anyhow::bail!("RPC {method} returned error: {err}");
            }
        }
        Ok(resp.get("result").cloned().unwrap_or(serde_json::Value::Null))
    }

    pub fn block_count(&self) -> Result<u32> {
        Ok(self.call("getblockcount", serde_json::json!([]))?
            .as_u64()
            .context("getblockcount did not return a number")? as u32)
    }

    /// Highest PoW height the BFT layer has finalized. Ingest stops here so it
    /// never stores a block that can still be orphaned (about 3% of tip blocks
    /// are, on this featurenet).
    pub fn finalized_height(&self) -> Result<u32> {
        let r = self.call("get_tfl_final_block_height_and_hash", serde_json::json!([]))?;
        Ok(r.get("height")
            .and_then(|v| v.as_u64())
            .context("get_tfl_final_block_height_and_hash returned no height")? as u32)
    }

    /// Block hash in the RPC's display (byte-reversed) hex.
    pub fn block_hash(&self, height: u32) -> Result<String> {
        Ok(self.call("getblockhash", serde_json::json!([height]))?
            .as_str()
            .context("getblockhash did not return a string")?
            .to_string())
    }

    pub fn block_verbose(&self, height: u32) -> Result<serde_json::Value> {
        self.call("getblock", serde_json::json!([height.to_string(), 2]))
    }

    /// Raw header bytes. On Crosslink the header ends with the fat pointer to
    /// the latest finalized BFT block, after the Equihash solution.
    pub fn block_header_raw(&self, display_hash: &str) -> Result<Vec<u8>> {
        let hex_str = self
            .call("getblockheader", serde_json::json!([display_hash, false]))?
            .as_str()
            .context("getblockheader did not return hex")?
            .to_string();
        Ok(hex::decode(hex_str)?)
    }

    pub fn raw_tx_verbose(&self, display_txid: &str) -> Result<serde_json::Value> {
        self.call("getrawtransaction", serde_json::json!([display_txid, 1]))
    }

    /// Whether this node's roster RPCs print finalizer keys byte-reversed, and
    /// `getbondinfo` / `getfinalizerrewardbalance` take keys that way.
    ///
    /// Up to v19 they used raw (stored) order; v20 reverses them, matching every
    /// other RPC. Both are the same 64 hex characters, so a wrong guess fails
    /// silently: a v20 `getbondinfo` given a raw key answers `null`. Decided once
    /// per run: `get_tfl_recency_status` prints keys reversed on every release,
    /// so whichever orientation of the roster's keys it shares is the roster's.
    /// With no overlap, v20 is recognised by the `finalizer_addresses` field it
    /// added to that same RPC.
    pub fn keys_reversed(&self) -> Result<bool> {
        if let Some(v) = self.keys_reversed.get() {
            return Ok(*v);
        }
        let v = self.detect_keys_reversed()?;
        Ok(*self.keys_reversed.get_or_init(|| v))
    }

    fn detect_keys_reversed(&self) -> Result<bool> {
        use std::collections::HashSet;
        let recency = self.call("get_tfl_recency_status", serde_json::json!([]))?;
        let shown: HashSet<String> = recency
            .get("finalizer_statuses")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|e| e.get(0).and_then(|k| k.as_str()).map(str::to_lowercase)).collect())
            .unwrap_or_default();
        let roster = match self.call("get_tfl_roster_with_addresses", serde_json::json!([])) {
            Ok(v) if v.is_array() => v,
            _ => self.call("get_tfl_roster_zats", serde_json::json!([]))?,
        };
        let (mut same, mut flipped) = (0, 0);
        for m in roster.as_array().into_iter().flatten() {
            let Some(k) = m.get("pub_key").and_then(|v| v.as_str()) else { continue };
            let k = k.to_lowercase();
            if shown.contains(&k) {
                same += 1;
            }
            if shown.contains(&reverse_hex(&k)) {
                flipped += 1;
            }
        }
        if same != flipped {
            return Ok(same > flipped);
        }
        Ok(recency.get("finalizer_addresses").is_some())
    }

    /// A raw key as hex in the order this node's key-taking RPCs expect.
    pub fn key_param(&self, raw: &[u8]) -> Result<String> {
        let mut b = raw.to_vec();
        if self.keys_reversed()? {
            b.reverse();
        }
        Ok(hex::encode(b))
    }

    /// A key as a roster RPC printed it, back in raw order.
    pub fn key_from_rpc(&self, shown: &str) -> Result<Vec<u8>> {
        let mut b = hex::decode(shown)?;
        if self.keys_reversed()? {
            b.reverse();
        }
        Ok(b)
    }
}

fn reverse_hex(h: &str) -> String {
    h.as_bytes().chunks(2).rev().map(|c| std::str::from_utf8(c).unwrap_or("")).collect()
}
