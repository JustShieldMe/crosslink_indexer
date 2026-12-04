//! The fat pointer every PoW header carries: the latest finalized BFT block and
//! the signatures of its certificate.
//!
//! Since v16 the node keeps its BFT chain inside zebra-state; there is no
//! `pos.chain` file left to read and no RPC that returns past BFT blocks. The
//! fat pointers are the one public record of who signed what, and reading them
//! from every header recovers the certificate of nearly every BFT block (the
//! exceptions are BFT blocks decided between two PoW blocks, where only the
//! later one is pointed at).
//!
//! Header layout (zebra-chain `block/serialize.rs`):
//!
//! ```text
//! 140 bytes fixed fields | CompactSize solution_len | solution | FatPointerToBftBlock
//! ```

use anyhow::{Context, Result};
use zcash_primitives::bft::FatPointerToBftBlock;

const FIXED_HEADER_LEN: usize = 140;

pub struct FatPointer {
    pub bft_height: u64,
    /// Raw BFT block hash, as the certificate signs it.
    pub bft_hash: [u8; 32],
    pub round: u32,
    /// Signer public keys in raw `PubKeyID` order, the same order the roster
    /// RPCs print. See `normalize_signers` for the week some miners wrote them
    /// byte-reversed.
    pub signers: Vec<[u8; 32]>,
}

fn read_compact_size(b: &[u8]) -> Result<(usize, usize)> {
    let first = *b.first().context("header ends before the solution length")?;
    Ok(match first {
        0..=0xfc => (first as usize, 1),
        0xfd => (u16::from_le_bytes(b.get(1..3).context("short CompactSize")?.try_into()?) as usize, 3),
        0xfe => (u32::from_le_bytes(b.get(1..5).context("short CompactSize")?.try_into()?) as usize, 5),
        0xff => anyhow::bail!("solution length does not fit a header"),
    })
}

pub fn from_header(header: &[u8]) -> Result<FatPointer> {
    let rest = header.get(FIXED_HEADER_LEN..).context("header shorter than its fixed fields")?;
    let (sol_len, prefix) = read_compact_size(rest)?;
    let fp_bytes = rest.get(prefix + sol_len..).context("header ends inside the solution")?;
    let fp = FatPointerToBftBlock::zcash_deserialize(fp_bytes).context("fat pointer does not parse")?;

    // The vote blob is `hash | height LE | round LE`, with the round's high bit
    // set as a tag by `FatPointerToBftBlock::from_parts`. Mask it back off.
    let v = &fp.vote_for_block_without_finalizer_public_key;
    let mut bft_hash = [0u8; 32];
    bft_hash.copy_from_slice(&v[0..32]);
    Ok(FatPointer {
        bft_height: u64::from_le_bytes(v[32..40].try_into().unwrap()),
        bft_hash,
        round: u32::from_le_bytes(v[40..44].try_into().unwrap()) & 0x7fff_ffff,
        signers: fp.signatures.iter().map(|s| s.pub_key.0).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_size_forms() {
        assert_eq!(read_compact_size(&[0x10]).unwrap(), (0x10, 1));
        assert_eq!(read_compact_size(&[0xfd, 0x40, 0x05]).unwrap(), (1344, 3));
        assert!(read_compact_size(&[]).is_err());
    }

    #[test]
    fn rejects_a_header_cut_inside_the_solution() {
        let mut h = vec![0u8; FIXED_HEADER_LEN];
        h.extend_from_slice(&[0xfd, 0x40, 0x05]);
        h.extend_from_slice(&[0u8; 100]);
        assert!(from_header(&h).is_err());
    }
}
