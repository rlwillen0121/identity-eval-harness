//! drand quicknet beacon verification against a chain pinned in the public kernel.
//! A verified round proves only that the pinned key signed that round number;
//! precommit timing and publication are separate evidence.
use anyhow::{Result, anyhow, ensure};
use bls12_381::hash_to_curve::{ExpandMsgXmd, HashToCurve};
use bls12_381::{G1Affine, G1Projective, G2Affine, pairing};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Published parameters of one drand chain. `chain_hash` is SHA-256 over the
/// period (u32 BE), genesis time (i64 BE), public key, group hash and beacon ID.
#[derive(Debug)]
pub struct Chain {
    pub beacon_id: &'static str,
    pub scheme: &'static str,
    pub chain_hash: &'static str,
    /// Compressed G2 point, lowercase hex.
    pub public_key: &'static str,
    pub group_hash: &'static str,
    pub genesis_time: u64,
    pub period: u64,
}

/// The only chain v6 accepts. No caller can supply another key.
pub const QUICKNET: Chain = Chain {
    beacon_id: "quicknet",
    scheme: "bls-unchained-g1-rfc9380",
    chain_hash: "52db9ba70e0cc0f6eaf7803dd07447a1f5477735fd3f661792ba94600c84e971",
    public_key: "83cf0f2896adee7eb8b5f01fcad3912212c437e0073e911fb90022d3e760183c8c4b450b6a0a6c3ac6a5776a2d1064510d1fec758c921cc22b0e17e63aaf4bcb5ed66304de9cf809bd274ca73bab4af5a6e9c76a4bc09e76eae8991ef5ece45a",
    group_hash: "f477d5c89f21a17c863a7f937c6a6d15859414d2be09cd448d4279af331c5d3e",
    genesis_time: 1_692_803_367,
    period: 3,
};

/// RFC 9380 suite of `bls-unchained-g1-rfc9380`: signatures in G1, the key in G2.
const DST: &[u8] = b"BLS_SIG_BLS12381G1_XMD:SHA-256_SSWU_RO_NUL_";

/// One round exactly as a drand relay serves it for an unchained scheme.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BeaconRecord {
    pub round: u64,
    pub randomness: String,
    pub signature: String,
}

/// drand schedule: round `r` is emitted at `genesis_time + (r - 1) * period`.
#[must_use]
pub fn round_time(round: u64) -> Option<u64> {
    round
        .checked_sub(1)?
        .checked_mul(QUICKNET.period)?
        .checked_add(QUICKNET.genesis_time)
}

fn lower_hex<const N: usize>(value: &str, label: &str) -> Result<[u8; N]> {
    ensure!(
        value.len() == 2 * N
            && value
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
        "{label} must be {} lowercase hex characters",
        2 * N
    );
    let mut out = [0u8; N];
    hex::decode_to_slice(value, &mut out)?;
    Ok(out)
}

/// Randomness of one quicknet round whose signature verified against the
/// pinned key. Only [`verify`] constructs it: the fields are private and the
/// type has no `Default`, `Deserialize` or conversion from bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Randomness {
    round: u64,
    bytes: [u8; 32],
}
impl Randomness {
    #[must_use]
    pub fn round(&self) -> u64 {
        self.round
    }
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }
}

/// Returns the round's randomness only after the record names `round`, its
/// randomness is SHA-256(signature) and the signature verifies against the
/// pinned quicknet key. [`super::pack::derive_cell_streams`] accepts nothing
/// else as the beacon of a ranked stream.
pub fn verify(record: &BeaconRecord, round: u64) -> Result<Randomness> {
    ensure!(
        round >= 1 && record.round == round,
        "beacon record is for round {}, expected {round}",
        record.round
    );
    let signature: [u8; 48] = lower_hex(&record.signature, "beacon signature")?;
    let randomness: [u8; 32] = lower_hex(&record.randomness, "beacon randomness")?;
    ensure!(
        <[u8; 32]>::from(Sha256::digest(signature)) == randomness,
        "beacon randomness is not SHA-256(signature)"
    );
    let key = Option::<G2Affine>::from(G2Affine::from_compressed(&lower_hex(
        QUICKNET.public_key,
        "pinned quicknet key",
    )?))
    .ok_or_else(|| anyhow!("pinned quicknet key is not a G2 point"))?;
    let point = Option::<G1Affine>::from(G1Affine::from_compressed(&signature))
        .filter(|p| !bool::from(p.is_identity()))
        .ok_or_else(|| anyhow!("beacon signature is not a G1 point"))?;
    let message = Sha256::digest(round.to_be_bytes());
    let hashed = G1Affine::from(
        <G1Projective as HashToCurve<ExpandMsgXmd<Sha256>>>::hash_to_curve([message], DST),
    );
    ensure!(
        pairing(&point, &G2Affine::generator()) == pairing(&hashed, &key),
        "beacon signature does not verify against the pinned quicknet key"
    );
    Ok(Randomness {
        round,
        bytes: randomness,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Unmodified responses of a public drand relay: `/<chain hash>/info` and
    // `/<chain hash>/public/<round>`.
    const INFO: &str = include_str!("../../tests/fixtures/drand/quicknet-info.json");
    const ROUND_1000: &str = include_str!("../../tests/fixtures/drand/quicknet-round-1000.json");
    const ROUND_30M: &str = include_str!("../../tests/fixtures/drand/quicknet-round-30000000.json");

    fn record(json: &str) -> BeaconRecord {
        serde_json::from_str(json).unwrap()
    }
    fn flip(hex_text: &str, index: usize) -> String {
        let mut bytes = hex::decode(hex_text).unwrap();
        bytes[index] ^= 1;
        hex::encode(bytes)
    }
    fn rehash(mut record: BeaconRecord) -> BeaconRecord {
        record.randomness = hex::encode(Sha256::digest(hex::decode(&record.signature).unwrap()));
        record
    }

    #[test]
    fn pinned_chain_matches_published_info_and_recomputes_its_hash() {
        let info: serde_json::Value = serde_json::from_str(INFO).unwrap();
        assert_eq!(info["public_key"], QUICKNET.public_key);
        assert_eq!(info["period"], QUICKNET.period);
        assert_eq!(info["genesis_time"], QUICKNET.genesis_time);
        assert_eq!(info["hash"], QUICKNET.chain_hash);
        assert_eq!(info["groupHash"], QUICKNET.group_hash);
        assert_eq!(info["schemeID"], QUICKNET.scheme);
        assert_eq!(info["metadata"]["beaconID"], QUICKNET.beacon_id);
        let mut h = Sha256::new();
        h.update(u32::try_from(QUICKNET.period).unwrap().to_be_bytes());
        h.update(i64::try_from(QUICKNET.genesis_time).unwrap().to_be_bytes());
        h.update(hex::decode(QUICKNET.public_key).unwrap());
        h.update(hex::decode(QUICKNET.group_hash).unwrap());
        h.update(QUICKNET.beacon_id);
        assert_eq!(hex::encode(h.finalize()), QUICKNET.chain_hash);
    }

    #[test]
    fn schedule_matches_the_v53_precommit() {
        let v53: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../archive/v5.3.1/source/datasets/v53/PRECOMMIT.json"
        ))
        .unwrap();
        assert_eq!(v53["drand_chain_hash"], QUICKNET.chain_hash);
        assert_eq!(v53["round"], 34_255_382u64);
        assert_eq!(v53["round_unix_time"], 1_795_569_510u64);
        assert_eq!(round_time(34_255_382), Some(1_795_569_510));
        assert_eq!(round_time(1), Some(QUICKNET.genesis_time));
        assert_eq!(round_time(0), None);
        assert_eq!(round_time(u64::MAX), None);
    }

    #[test]
    fn published_rounds_verify_and_return_their_randomness() {
        for (json, round) in [(ROUND_1000, 1000), (ROUND_30M, 30_000_000)] {
            let record = record(json);
            let randomness = verify(&record, round).unwrap();
            assert_eq!(hex::encode(randomness.as_bytes()), record.randomness);
            assert_eq!(randomness.round(), round);
        }
    }

    #[test]
    fn wrong_round_is_rejected_even_with_a_valid_signature() {
        let published = record(ROUND_1000);
        assert!(verify(&published, 1001).is_err());
        assert!(verify(&published, 0).is_err());
        // A genuine signature replayed under another round number fails the pairing check.
        let mut relabelled = published;
        relabelled.round = 1001;
        let error = verify(&relabelled, 1001).unwrap_err().to_string();
        assert!(error.contains("does not verify"), "{error}");
        let mut swapped = record(ROUND_30M);
        swapped.round = 1000;
        assert!(verify(&swapped, 1000).is_err());
    }

    #[test]
    fn altered_randomness_is_rejected() {
        let mut altered = record(ROUND_1000);
        altered.randomness = flip(&altered.randomness, 0);
        let error = verify(&altered, 1000).unwrap_err().to_string();
        assert!(error.contains("SHA-256(signature)"), "{error}");
    }

    #[test]
    fn altered_signature_is_rejected_even_when_randomness_is_recomputed() {
        let published = record(ROUND_1000);
        for index in [0, 17, 47] {
            let mut altered = published.clone();
            altered.signature = flip(&altered.signature, index);
            assert!(verify(&altered, 1000).is_err());
            assert!(verify(&rehash(altered), 1000).is_err());
        }
        // The identity and another valid G1 point are well-formed but are not this round's signature.
        for point in [
            G1Affine::identity(),
            G1Affine::generator(),
            Option::from(G1Affine::from_compressed(
                &lower_hex(&record(ROUND_30M).signature, "signature").unwrap(),
            ))
            .unwrap(),
        ] {
            let mut forged = published.clone();
            forged.signature = hex::encode(point.to_compressed());
            assert!(verify(&rehash(forged), 1000).is_err());
        }
    }

    #[test]
    fn malformed_records_are_rejected() {
        let published = record(ROUND_1000);
        let mut upper = published.clone();
        upper.signature = upper.signature.to_uppercase();
        assert!(verify(&upper, 1000).is_err());
        let mut short = published.clone();
        short.signature.truncate(94);
        assert!(verify(&rehash(short), 1000).is_err());
        let mut long = published.clone();
        long.randomness.push_str("00");
        assert!(verify(&long, 1000).is_err());
        let chained = ROUND_1000.replacen('{', r#"{"previous_signature":"00","#, 1);
        assert!(serde_json::from_str::<BeaconRecord>(&chained).is_err());
    }
}
