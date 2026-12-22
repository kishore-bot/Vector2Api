use v2_native::{Error, abi_version, checked_bytes, json_first_escape, json_first_escape_fallback};

/// Small deterministic generator so every run sees the same inputs.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn abi_version_is_1_0() {
    assert_eq!(abi_version(), (1, 0));
}

#[test]
fn checked_bytes_matches_and_overflows() {
    assert_eq!(checked_bytes(3, 4), Ok(12));
    assert_eq!(checked_bytes(0, usize::MAX), Ok(0));
    assert_eq!(checked_bytes(usize::MAX, 1), Ok(usize::MAX));
    assert_eq!(checked_bytes(usize::MAX, 2), Err(Error::Overflow));
    assert_eq!(checked_bytes(1 << 32, 1 << 32), Err(Error::Overflow));
}

#[test]
fn json_scan_edge_cases() {
    let cases: Vec<Vec<u8>> = vec![
        vec![],
        b"plain ascii".to_vec(),
        b"\"".to_vec(),
        b"\\".to_vec(),
        vec![0x00],
        vec![0x1f],
        vec![0x20],
        vec![0x7f],
        vec![0x80, 0xff],
        "héllo wörld".as_bytes().to_vec(),
        b"abc\"def".to_vec(),
        b"ends with newline\n".to_vec(),
    ];
    for case in &cases {
        assert_eq!(
            json_first_escape(case),
            Ok(json_first_escape_fallback(case)),
            "{case:?}"
        );
    }
    // Every single byte value, alone and after a safe prefix.
    for byte in 0..=255u8 {
        let alone = [byte];
        assert_eq!(
            json_first_escape(&alone),
            Ok(json_first_escape_fallback(&alone))
        );
        let mut prefixed = vec![b'a'; 17];
        prefixed.push(byte);
        assert_eq!(
            json_first_escape(&prefixed),
            Ok(json_first_escape_fallback(&prefixed))
        );
    }
}

#[test]
fn json_scan_matches_fallback_on_random_inputs() {
    let mut rng = XorShift(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let len = (rng.next() % 300) as usize;
        let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let native = json_first_escape(&data).expect("kernel accepts any slice");
        assert_eq!(native, json_first_escape_fallback(&data), "{data:?}");
        assert!(native <= data.len());
    }
}
