use fct_adapter::{decode_json, MAX_JSON_BYTES};
use serde_json::{json, Value};

fn check_limits(allowed: String, rejected: String) {
    assert!(decode_json(allowed.as_bytes()).is_ok());
    assert!(decode_json(rejected.as_bytes()).is_err());
}

#[test]
fn ingress_limits_include_the_boundary() {
    let bytes = |n| format!("\"{}\"", "a".repeat(n - 2));
    check_limits(bytes(MAX_JSON_BYTES), bytes(MAX_JSON_BYTES + 1));

    let nested = |n| format!("{}0{}", "[".repeat(n), "]".repeat(n));
    check_limits(nested(32), nested(33));
    let array = |n| format!("[{}]", vec!["0"; n].join(","));
    check_limits(array(4096), array(4097));
    let object = |n| {
        format!(
            "{{{}}}",
            (0..n)
                .map(|i| format!("\"{i}\":null"))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    check_limits(object(4096), object(4097));

    // root + 16 arrays + 15 * 4096 + 4079 leaves = 65536 nodes
    let tree = |last| format!("[{},{}]", vec![array(4096); 15].join(","), array(last));
    check_limits(tree(4079), tree(4080));
}

#[test]
fn reject_bad_data_without_reflecting_untrusted_values() {
    for raw in [
        &b"\xff"[..],
        br#"{"SENSITIVE_SENTINEL":1,"SENSITIVE_SENTINEL":2}"#,
        br#"{"items":[{"x":1,"\u0078":1}]}"#,
        br#"true false"#,
        br#"null {}"#,
        br#"{"n":NaN}"#,
        br#"{"n":Infinity}"#,
        b"1e999",
        b"-1e999",
        b"18446744073709551616",
        b"-9223372036854775809",
        b"1e-999",
        b"-1E-999",
    ] {
        let err = decode_json(raw).unwrap_err();
        assert_eq!(err.public_reason(), "malformed_response");
        assert!(!err.to_string().contains("SENSITIVE_SENTINEL"));
    }
    let tiny = format!("0.{}1", "0".repeat(400));
    assert!(decode_json(tiny.as_bytes()).is_err());
    let raw = br#"{"x":0e-999,"s":"\"1e-999\\","nested":{"x":-2.25}}"#;
    assert_eq!(
        decode_json(raw).unwrap(),
        json!({"x":0.0,"s":"\"1e-999\\","nested":{"x":-2.25}})
    );
}

#[test]
fn deterministic_byte_mutations_and_escaped_key_collisions() {
    let seed = br#"{"items":[1,2,{"text":"\u0061","enabled":true}],"value":null}"#;
    for index in 0..seed.len() {
        for byte in [0, 1, b'}', b'[', b'"', b'\\', b':', b'9', b' ', 127, 255] {
            let mut mutated = seed.to_vec();
            mutated[index] = byte;
            if let Ok(parsed) = decode_json(&mutated) {
                assert_eq!(parsed, serde_json::from_slice::<Value>(&mutated).unwrap());
                assert_eq!(
                    decode_json(&serde_json::to_vec(&parsed).unwrap()).unwrap(),
                    parsed
                );
            }
        }
    }
    for key in 'a'..='z' {
        let raw = format!(r#"{{"{key}":1,"\u{:04x}":2}}"#, key as u32);
        assert!(decode_json(raw.as_bytes()).is_err());
    }
}
