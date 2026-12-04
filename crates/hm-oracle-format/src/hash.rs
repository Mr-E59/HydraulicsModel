//! The dump hash: FNV-1a style over little-endian 64-bit words; a trailing
//! partial word is zero-padded. Must stay identical to `oracle/src/oracle.c`.
//!
//! - array hash = hash of the array's bytes
//! - step hash = hash of the concatenated array hashes (as u64 LE)
//! - run hash = hash of the concatenated step hashes

/// Initial hash value.
pub const FNV_INIT: u64 = 0xcbf2_9ce4_8422_2325;
/// Multiplier.
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Continue hash `h` over `data`.
#[inline]
pub fn hash_bytes(mut h: u64, data: &[u8]) -> u64 {
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        h = hash_word(h, u64::from_le_bytes(c.try_into().unwrap()));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut w = [0u8; 8];
        w[..rem.len()].copy_from_slice(rem);
        h = hash_word(h, u64::from_le_bytes(w));
    }
    h
}

/// Continue hash `h` over one 64-bit word.
#[inline]
pub fn hash_word(h: u64, w: u64) -> u64 {
    (h ^ w).wrapping_mul(FNV_PRIME)
}

/// Continue hash `h` over a slice of f64, exactly as over its LE bytes.
#[inline]
pub fn hash_f64s(mut h: u64, data: &[f64]) -> u64 {
    for v in data {
        h = hash_word(h, v.to_bits());
    }
    h
}

/// Continue hash `h` over a slice of i64, exactly as over its LE bytes.
#[inline]
pub fn hash_i64s(mut h: u64, data: &[i64]) -> u64 {
    for v in data {
        h = hash_word(h, *v as u64);
    }
    h
}

/// Hash of a step from its array hashes.
pub fn step_hash(array_hashes: &[u64]) -> u64 {
    array_hashes.iter().fold(FNV_INIT, |h, &a| hash_word(h, a))
}

/// Hash of a run from its step hashes.
pub fn run_hash(step_hashes: impl IntoIterator<Item = u64>) -> u64 {
    step_hashes.into_iter().fold(FNV_INIT, hash_word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_init() {
        assert_eq!(hash_bytes(FNV_INIT, &[]), FNV_INIT);
        assert_eq!(run_hash([]), FNV_INIT);
    }

    #[test]
    fn partial_word_is_zero_padded() {
        let a = hash_bytes(FNV_INIT, &[1, 2, 3]);
        let b = hash_bytes(FNV_INIT, &[1, 2, 3, 0, 0, 0, 0, 0]);
        assert_eq!(a, b);
    }

    #[test]
    fn typed_slices_match_bytes() {
        let f = [1.5f64, -0.0, f64::MIN_POSITIVE, 1e300];
        let fb: Vec<u8> = f.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(hash_f64s(FNV_INIT, &f), hash_bytes(FNV_INIT, &fb));
        let i = [0i64, -1, i64::MAX, 86400];
        let ib: Vec<u8> = i.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(hash_i64s(FNV_INIT, &i), hash_bytes(FNV_INIT, &ib));
    }

    #[test]
    fn known_value() {
        // One word: (init ^ 1) * prime mod 2^64.
        let expect = (FNV_INIT ^ 1).wrapping_mul(FNV_PRIME);
        assert_eq!(hash_bytes(FNV_INIT, &1u64.to_le_bytes()), expect);
        assert_eq!(hash_bytes(FNV_INIT, &[1]), expect);
    }
}
