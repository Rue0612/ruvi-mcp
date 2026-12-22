//! NIST FIPS 180-4 test vectors and bounded streaming tests for SHA-256.

use std::io::Cursor;

use super::*;

#[test]
fn fips_180_4_standard_vectors() {
    assert_eq!(
        digest_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        digest_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        digest_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    assert_eq!(
        digest_hex(
            b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno\
              ijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
        ),
        "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
    );
}

#[test]
fn fips_180_4_million_a_vector() {
    let mut hasher = Sha256::new();
    let chunk = [b'a'; 1000];
    for _ in 0..1000 {
        hasher.update(&chunk);
    }
    assert_eq!(
        hasher.finalize_hex(),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn streaming_chunk_boundaries_match_single_shot() {
    for len in [0usize, 1, 55, 56, 57, 63, 64, 65, 119, 120, 128, 257] {
        let data: Vec<u8> = (0..len)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let expected = digest_hex(&data);
        for step in [1usize, 7, 31, 64] {
            let mut hasher = Sha256::new();
            for chunk in data.chunks(step) {
                hasher.update(chunk);
            }
            assert_eq!(hasher.finalize_hex(), expected, "len={len} step={step}");
        }
    }
}

#[test]
fn hash_reader_bounded_enforces_size_limit() {
    let payload = b"hello ruvi-mcp";
    let mut exact = Cursor::new(payload);
    assert_eq!(
        hash_reader_bounded(&mut exact, payload.len() as u64).unwrap(),
        digest_hex(payload)
    );

    let mut over = Cursor::new(payload);
    let err = hash_reader_bounded(&mut over, (payload.len() - 1) as u64).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
}

#[test]
fn hex_digest_validator_accepts_lowercase_64_hex_only() {
    let valid = digest_hex(b"abc");
    assert!(is_valid_hex_digest(&valid));
    assert!(!is_valid_hex_digest(&valid.to_ascii_uppercase()));
    assert!(!is_valid_hex_digest(&valid[..DIGEST_HEX_LEN - 1]));
    assert!(!is_valid_hex_digest(&format!("{valid}0")));
    assert!(!is_valid_hex_digest(&"g".repeat(DIGEST_HEX_LEN)));
}
