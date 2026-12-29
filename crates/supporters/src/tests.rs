use super::*;

const EMPTY: &[u8] = br#"{"supporters":[],"supporterChannels":[]}"#;

#[test]
fn compact_contract_deduplicates_and_ignores_unrelated_statuses() {
    let data = br#"{
        "customBadges":[{"id":281474976710651}],
        "developers":[281474976710652],
        "supporters":["281474976710655",281474976710655,281474976710654],
        "supporterChannels":[281474976710655,"281474976710653"]
    }"#;
    let snapshot = Snapshot::parse(data).unwrap();
    assert_eq!(snapshot.counts(), (2, 2));
    assert!(snapshot.0.supporters.contains(&Id(MAX_ID)));
    assert!(snapshot.0.channels.contains(&Id(MAX_ID)));
    assert!(!snapshot.0.supporters.contains(&Id(MAX_ID - 2)));
    assert!(!snapshot.0.channels.contains(&Id(MAX_ID - 1)));
    assert_eq!(Snapshot::parse(EMPTY).unwrap().counts(), (0, 0));
}

#[test]
fn integers_in_decimal_and_exponential_notation_must_be_exact() {
    let input = br#"{
        "supporters":[281474976710655.00,2.81474976710655e14,2814749767106550e-1],
        "supporterChannels":["\u003281474976710655","010000000000000",0.01E+15]
    }"#;
    let snapshot = Snapshot::parse(input).unwrap();
    assert_eq!(snapshot.counts(), (1, 2));
    assert!(snapshot.0.supporters.contains(&Id(MAX_ID)));
    assert!(snapshot.0.channels.contains(&Id(MAX_ID)));
    assert!(snapshot.0.channels.contains(&Id(10_000_000_000_000)));
}

#[test]
fn invalid_id_in_either_array_rejects_the_whole_document() {
    for entry in [
        "0",
        "-1",
        "-0",
        "1.25",
        "true",
        "false",
        "{}",
        "null",
        "[]",
        "281474976710656",
        "281474976710655.00000000001",
        "281474976710654.99999999999",
        "1e-900",
        "1e2147483647",
        "1e2147483648",
        "1e-2147483648",
        r#""""#,
        r#""0""#,
        r#""-1""#,
        r#""+1""#,
        r#"" 1""#,
        r#""1 ""#,
        r#""1e2""#,
        r#""0123456789012345""#,
        r#""281474976710656""#,
        r#""１２""#,
        r#""\ud800""#,
    ] {
        for (users, channels) in [(entry, "281474976710655"), ("281474976710655", entry)] {
            let json = format!(r#"{{"supporters":[{users}],"supporterChannels":[{channels}]}}"#);
            assert!(Snapshot::parse(json.as_bytes()).is_err());
        }
    }
}

#[test]
fn malformed_duplicate_or_missing_arrays_fail_closed() {
    for bytes in [
        b"".as_slice(),
        b"[]",
        b"{}",
        b" [[], []]",
        b"null",
        br#"{"supporters":[]}"#,
        br#"{"supporterChannels":[]}"#,
        br#"{"supporters":{},"supporterChannels":[]}"#,
        br#"{"supporters":[],"supporterChannels":null}"#,
        br#"{"supporters":[],"supporters":[],"supporterChannels":[]}"#,
        br#"{"supporters":[],"supporterChannels":[],"supporter\u0043hannels":[]}"#,
        br#"{"supporters":[],"supporterChannels":[]} {}"#,
        b"{\"supporters\":[],\"supporterChannels\":[],\"ignored\":\"\xff\"}",
        br#"{"supporters":[],"supporterChannels":[],"private":"do not print"}x"#,
    ] {
        let Err(error) = Snapshot::parse(bytes) else {
            panic!("accepted malformed snapshot")
        };
        assert_eq!(format!("{error:?}"), "InvalidSnapshot");
    }
}

#[test]
fn bounded_including_ignored_fields_and_escaped_text() {
    let mut padded = EMPTY.to_vec();
    padded.resize(MAX_BYTES, b' ');
    assert!(Snapshot::parse(&padded).is_ok());
    padded.push(b' ');
    assert!(Snapshot::parse(&padded).is_err());
    let nested = format!(
        r#"{{"supporters":[],"supporterChannels":[],"extra":{}null{}}}"#,
        "[".repeat(32),
        "]".repeat(32)
    );
    assert!(Snapshot::parse(nested.as_bytes()).is_err());
    let escaped = format!(
        r#"{{"supporters":[],"supporterChannels":[],"extra":"\"{}\\"}}"#,
        "[".repeat(256)
    );
    assert!(Snapshot::parse(escaped.as_bytes()).is_ok());
}

#[test]
fn corrupted_synthetic_snapshots_never_panic() {
    let template = br#"{"supporters":["281474976710655",281474976710654.0],"supporterChannels":[2.81474976710655e14]}"#;
    for end in 0..template.len() {
        assert!(Snapshot::parse(&template[..end]).is_err());
        for replacement in [
            0, b' ', b'}', b'[', b'"', b'\\', b'-', b'.', b'e', b'9', 255,
        ] {
            let mut altered = *template;
            altered[end] = replacement;
            let _ = Snapshot::parse(&altered);
        }
    }
}
