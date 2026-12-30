//! Check the public verifier, not a serializer round trip. Frozen inputs from RFC 0005.
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const CONTEXT: &[&str] = &["--profile", "hypervisor", "--mode", "exec"];

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/operation_evidence.json")).unwrap()
}

fn receipt(id: &str) -> Value {
    let v = vectors();
    let case = v["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap();
    let key = case["guard"].as_str().unwrap();
    json!({"version":v["version"],"metadata":v["metadata"][key],"guard":v["guards"][key],
        "provenance":{"events":case["events"],"hash_chain":{"algo":"sha256","head":case["head"]}}})
}

fn invoke(bytes: &[u8], flags: &[&str], ok: bool) -> Value {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "facet-verify-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let source = dir.join("execution.json");
    fs::write(&source, bytes).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(&dir)
        .args(["verify", "--artifact", "execution.json"])
        .args(flags)
        .output()
        .unwrap();
    assert_eq!(fs::read(&source).unwrap(), bytes);
    fs::remove_file(source).unwrap();
    fs::remove_dir(dir).unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SENSITIVE_SENTINEL"));
    if ok {
        serde_json::from_slice(&out.stdout).unwrap()
    } else {
        assert!(out.stdout.is_empty());
        Value::Null
    }
}

fn verify(v: &Value, flags: &[&str], ok: bool) -> Value {
    invoke(&serde_json::to_vec(v).unwrap(), flags, ok)
}

// Independent compact encoding for fixture objects with ASCII keys and small integers.
fn digest(v: &Value) -> String {
    format!(
        "sha256:{:x}",
        Sha256::digest(serde_json::to_vec(v).unwrap())
    )
}

fn reseal(v: &mut Value, seed: Value) {
    let mut head = digest(&seed);
    for (i, event) in v["provenance"]["events"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        event["seq"] = (i + 1).into();
        head = digest(&json!({"prev": head, "event":event}));
    }
    v["provenance"]["hash_chain"]["head"] = head.into();
}

fn reseal_v2(v: &mut Value) {
    let seed = json!({"domain":v["version"],"metadata":v["metadata"]});
    reseal(v, seed);
}

fn reseal_guard(guard: &mut Value) {
    let mut seed = guard["metadata"].clone();
    seed["profile"] = "hypervisor".into();
    seed["mode"] = "exec".into();
    reseal(guard, seed);
}

#[test]
fn recorded_agent_reproduces_both_unmodified_baseline_artifacts() {
    let v = vectors();
    let allow = include_str!("../examples/spec/06_interfaces_policy.facet").replace("\r\n", "\n");
    let deny = allow.replace(" },\n    { id: \"allow-call-weather\", op: \"tool_call\", name: \"WeatherAPI.get_current\", effect: \"read\" }", " }");
    let dir = std::env::temp_dir().join(format!("facet-legacy-agent-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let script = json!({
        "turns":[{"tool_calls":[{"id":"demo-1","name":"WeatherAPI.get_current","arguments":{"city":"Minsk"}}]},
            {"text":"Rain"}],
        "tool_results":{"WeatherAPI.get_current":"Rain"}
    });
    fs::write(dir.join("script.json"), script.to_string()).unwrap();
    for (key, source, ok) in [("allow", &allow, true), ("deny", &deny, false)] {
        fs::write(dir.join("contract.facet"), source).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
            .current_dir(&dir)
            .args([
                "agent",
                "--input",
                "contract.facet",
                "--exec",
                "--script",
                "script.json",
                "--artifact",
                key,
            ])
            .output()
            .unwrap();
        assert_eq!(result.status.success(), ok);
        let summary: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(summary["dispatch_count"], usize::from(ok));
        let bytes = fs::read(dir.join(key)).unwrap();
        let expected = &v["guards"][key];
        assert_eq!(bytes, serde_json::to_vec(expected).unwrap());
        invoke(
            &bytes,
            &[
                "--profile",
                "hypervisor",
                "--mode",
                "exec",
                "--expected-head",
                expected["provenance"]["hash_chain"]["head"]
                    .as_str()
                    .unwrap(),
            ],
            true,
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn neither_format_accepts_missing_reordered_duplicate_inserted_or_modified_events() {
    for (original, flags) in [
        (vectors()["guards"]["allow"].clone(), CONTEXT),
        (receipt("success"), &[][..]),
    ] {
        for change in 0..6 {
            let mut v = original.clone();
            let events = v["provenance"]["events"].as_array_mut().unwrap();
            match change {
                0 => {
                    events.remove(1);
                }
                1 => events.swap(0, 1),
                2 => events[1]["seq"] = 1.into(),
                3 => events.insert(1, events[0].clone()),
                4 => {
                    events[0]["unexpected"] = true.into();
                }
                _ => {
                    v["provenance"]["hash_chain"]["algo"] = "other".into();
                }
            }
            verify(&v, flags, false);
        }
    }
}

#[test]
fn reject_bad_versions_ambiguous_json_and_inconsistent_seeds_without_echoing_input() {
    let original = vectors()["guards"]["allow"].clone();
    for (key, bad) in [
        ("facet_version", json!("2.1.2")),
        ("policy_version", json!("2")),
        ("host_profile_id", json!("SENSITIVE_SENTINEL")),
        ("policy_hash", Value::Null),
        ("document_hash", json!(digest(&json!("other")))),
    ] {
        let mut v = original.clone();
        v["metadata"][key] = bad;
        verify(&v, CONTEXT, false);
    }
    let duplicate =
        original
            .to_string()
            .replacen("{", r#"{"metad\u0061ta":"SENSITIVE_SENTINEL","#, 1);
    invoke(duplicate.as_bytes(), CONTEXT, false);
    for version in [json!("facet.evidence/3"), Value::Null, json!(2)] {
        for mut v in [original.clone(), receipt("success")] {
            v["version"] = version.clone();
            verify(&v, CONTEXT, false);
        }
    }
    let mut mixed = receipt("success");
    mixed.as_object_mut().unwrap().remove("version");
    verify(&mixed, CONTEXT, false);
    let mut explicit_null = original;
    explicit_null["provenance"]["events"][0]["error_code"] = Value::Null;
    verify(&explicit_null, CONTEXT, false);
    reseal_guard(&mut explicit_null);
    verify(&explicit_null, CONTEXT, true);
    for (key, bad) in [
        ("mode", json!("pure")),
        ("name", json!("not.a.tool")),
        ("decision", json!("allow")),
        ("input_hash", json!("sha256:short")),
        ("op", json!("other")),
        ("effect_class", json!("unregistered")),
        ("error_code", json!("F454")),
        ("policy_rule_id", json!({})),
        ("extra", json!("SENSITIVE_SENTINEL")),
    ] {
        let mut v = explicit_null.clone();
        v["provenance"]["events"][3][key] = bad;
        reseal_guard(&mut v);
        verify(&v, CONTEXT, false);
    }
}

#[test]
fn only_denied_tools_can_lack_effect_evidence() {
    let mut v = vectors()["guards"]["allow"].clone();
    v["provenance"]["events"][3]["effect_class"] = Value::Null;
    reseal_guard(&mut v);
    verify(&v, CONTEXT, false);
    v["provenance"]["events"][3]["decision"] = "denied".into();
    v["provenance"]["events"][3]["error_code"] = "F455".into();
    reseal_guard(&mut v);
    verify(&v, CONTEXT, true);
}

#[test]
fn consistent_chains_cannot_skip_reservation_invent_success_or_override_a_denial() {
    for change in 0..10 {
        let mut v = receipt("success");
        match change {
            0 => {
                v["provenance"]["events"].as_array_mut().unwrap().remove(2);
            }
            1 => {
                v["provenance"]["events"].as_array_mut().unwrap().pop();
            }
            2 => v["provenance"]["events"][4] = json!({"state":"cancelled"}),
            3 => v["provenance"]["events"][0]["validation"] = "invalid".into(),
            4 => v["provenance"]["events"][4]["result_hash"] = Value::Null,
            5 => {
                let mut denied = receipt("deny");
                denied["provenance"] = v["provenance"].clone();
                v = denied;
            }
            6 => {
                v = receipt("deny");
                v["provenance"]["events"][1]["code"] = "F455".into();
            }
            7 => {
                v = receipt("unknown");
                v["provenance"]["events"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"state":"dispatching"}));
            }
            8 => {
                v = receipt("reconciled");
                v["provenance"]["events"][5]["outcome"] = "unknown".into();
            }
            _ => {
                v["provenance"]["events"][2]["arg"] = "SENSITIVE_SENTINEL".into();
            }
        }
        reseal_v2(&mut v);
        verify(&v, &[], false);
    }
    let mut v = receipt("deny");
    v["guard"]["provenance"]["events"][3]["error_code"] = "F455".into();
    reseal_guard(&mut v["guard"]);
    v["metadata"]["guard_head"] = v["guard"]["provenance"]["hash_chain"]["head"].clone();
    v["provenance"]["events"][1]["code"] = "F455".into();
    reseal_v2(&mut v);
    verify(&v, &[], true);
}

#[test]
fn matching_a_reference_is_stronger_than_self_consistency_but_not_authentication() {
    let mut v = receipt("success");
    let anchor = v["provenance"]["hash_chain"]["head"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = v["metadata"]["operation_id"].clone();
    v["metadata"]["call_id"] = "second-provider-id".into();
    verify(&v, &[], false);
    reseal_v2(&mut v);
    assert_eq!(id, v["metadata"]["operation_id"]);
    verify(&v, &[], true);
    verify(&v, &["--expected-head", &anchor], false);
    for key in ["scope_hash", "operation_id", "intent_hash", "guard_head"] {
        let mut other = v.clone();
        other["metadata"][key] = digest(&json!("different")).into();
        reseal_v2(&mut other);
        verify(&other, &[], false);
    }
    v["guard"]["provenance"]["events"][0]["name"] = "changed".into();
    verify(&v, &[], false);
}

const OTHER_PUBLIC_KEY: &str = "HioTfH_iJ5-dfwZEAwoOnAtF94Hc5xrkUZwPQ4QDFlQ";

fn signed_fixture() -> (Value, Value) {
    (
        serde_json::from_str(include_str!("fixtures/attestation/signed.json")).unwrap(),
        serde_json::from_str(include_str!("fixtures/attestation/trust.json")).unwrap(),
    )
}

fn trusted(artifact: &Value, policy: &Value, flags: &[&str], ok: bool) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trust.json");
    let bytes = serde_json::to_vec(policy).unwrap();
    fs::write(&path, &bytes).unwrap();
    let mut args = CONTEXT.to_vec();
    args.extend(["--trust-policy", path.to_str().unwrap()]);
    args.extend_from_slice(flags);
    let result = verify(artifact, &args, ok);
    assert_eq!(fs::read(path).unwrap(), bytes);
    result
}

#[test]
fn appendix_f_signature_authenticates_only_the_checked_head() {
    // Independent Node crypto Ed25519 vector over the RFC 0005 guard's UTF-8 head.
    let (artifact, policy) = signed_fixture();
    let head = artifact["provenance"]["hash_chain"]["head"]
        .as_str()
        .unwrap();
    let report = trusted(&artifact, &policy, &["--expected-head", head], true);
    for field in [
        "signature_present",
        "signature_verified",
        "hash_consistent",
        "matches_expected_head",
    ] {
        assert_eq!(report[field], true);
    }
    assert_eq!(report["execution_attested"], false);
    assert!(!report.to_string().contains("test-audit-1"));
    assert_eq!(
        verify(&artifact, CONTEXT, true)["signature_verified"],
        false
    );
    trusted(
        &artifact,
        &policy,
        &["--expected-head", &digest(&json!("other"))],
        false,
    );
}

#[test]
fn missing_forged_and_resealed_artifacts_cannot_downgrade_signature_verification() {
    let (artifact, policy) = signed_fixture();
    for case in ["unsigned", "forged", "algorithm", "resealed"] {
        let mut bad = artifact.clone();
        match case {
            "unsigned" => bad["attestation"] = Value::Null,
            "forged" => bad["attestation"]["sig"] = json!("A".repeat(86)),
            "algorithm" => bad["attestation"]["algo"] = json!("x.host.ed25519"),
            _ => {
                bad["metadata"]["document_hash"] = digest(&json!("different")).into();
                reseal_guard(&mut bad);
            }
        }
        assert_eq!(verify(&bad, CONTEXT, true)["hash_consistent"], true);
        trusted(&bad, &policy, &[], false);
    }
    let attempt = serde_json::from_str(include_str!("../examples/replay/attempt.json")).unwrap();
    for valid in [receipt("success"), attempt] {
        verify(&valid, CONTEXT, true);
        trusted(&valid, &policy, &[], false);
    }
    let mut nested = receipt("success");
    nested["guard"] = artifact;
    verify(&nested, CONTEXT, false);
    trusted(&nested, &policy, &[], false);
}

#[test]
fn local_trust_selects_the_exact_key_during_rotation() {
    let (artifact, mut policy) = signed_fixture();
    let key = json!({"key_id":"old","public_key":OTHER_PUBLIC_KEY,"revoked":true});
    policy["keys"].as_array_mut().unwrap().insert(0, key);
    let report = trusted(&artifact, &policy, &[], true);
    assert_eq!(report["signature_verified"], true);
    assert_eq!(report["matches_expected_head"], Value::Null);
    policy["keys"][1]["revoked"] = json!(true);
    trusted(&artifact, &policy, &[], false);
}

#[test]
fn untrusted_ambiguous_expired_and_cross_domain_keys_fail_closed() {
    let (artifact, policy) = signed_fixture();
    for case in [
        "revoked",
        "unknown",
        "wrong",
        "duplicate",
        "alias",
        "expired",
        "future",
        "edition",
        "host",
        "domain",
        "extra",
        "key_length",
        "missing",
    ] {
        let mut bad = policy.clone();
        let mut signed = artifact.clone();
        match case {
            "revoked" => bad["keys"][0]["revoked"] = json!(true),
            "unknown" => signed["attestation"]["key_id"] = json!("SENSITIVE_SENTINEL"),
            "wrong" => bad["keys"][0]["public_key"] = json!(OTHER_PUBLIC_KEY),
            "duplicate" | "alias" => {
                let mut other = bad["keys"][0].clone();
                other["revoked"] = json!(true);
                if case == "alias" {
                    other["key_id"] = json!("old");
                } else {
                    other["public_key"] = json!(OTHER_PUBLIC_KEY);
                }
                bad["keys"].as_array_mut().unwrap().push(other);
            }
            "expired" => bad["expires_at"] = json!(1),
            "future" => bad["not_before"] = json!(4_102_444_799u64),
            "edition" => bad["facet_version"] = json!("2.2.0-alpha.11"),
            "host" => bad["host_profile_id"] = json!("other"),
            "domain" => bad["version"] = json!("facet.human-approval/1"),
            "extra" => bad["secret"] = json!("SENSITIVE_SENTINEL"),
            "key_length" => bad["keys"][0]["public_key"] = json!("YQ"),
            _ => bad["keys"] = json!([]),
        }
        trusted(&signed, &bad, &[], false);
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("policy.json");
    let args = [
        "--profile",
        "hypervisor",
        "--mode",
        "exec",
        "--trust-policy",
        file.to_str().unwrap(),
    ];
    verify(&artifact, &args, false);
    let duplicate =
        policy
            .to_string()
            .replacen("\"revoked\":false", "\"revoked\":true,\"revoked\":false", 1);
    fs::write(file.as_path(), duplicate).unwrap();
    verify(&artifact, &args, false);
}

#[test]
fn malformed_signature_envelopes_fail_and_well_formed_is_not_verified() {
    let mut v = vectors()["guards"]["allow"].clone();
    v["attestation"] = json!({"algo":"ed25519","key_id":"test-key","sig":"A".repeat(86)});
    let report = verify(&v, CONTEXT, true);
    assert_eq!(report["signature_present"], true);
    assert_eq!(report["signature_verified"], false);
    assert_eq!(report["execution_attested"], false);
    for (key, value) in [
        ("sig", json!("A".repeat(85))),
        ("sig", json!("A".repeat(85) + "B")),
        ("sig", json!("A".repeat(85) + "=")),
        ("key_id", json!(" ")),
        ("algo", json!("unknown")),
        ("extra", json!("SENSITIVE_SENTINEL")),
    ] {
        let mut bad = v.clone();
        bad["attestation"][key] = value;
        verify(&bad, CONTEXT, false);
    }
}

#[test]
fn historical_decisions_need_the_external_seed_and_are_not_execution_receipts() {
    let v = vectors();
    for key in ["allow", "deny"] {
        let artifact = &v["guards"][key];
        let result = verify(artifact, CONTEXT, true);
        assert!(result.get("head").is_none());
        verify(
            artifact,
            &[
                "--profile",
                "hypervisor",
                "--mode",
                "exec",
                "--expected-head",
                artifact["provenance"]["hash_chain"]["head"]
                    .as_str()
                    .unwrap(),
            ],
            true,
        );
        assert_eq!(result["event_count"], 4);
        assert_eq!(result["hash_consistent"], true);
        assert_eq!(result.get("matches_expected_head"), Some(&Value::Null));
        assert_eq!(result["signature_verified"], false);
        assert_eq!(result["execution_attested"], false);
        assert_eq!(result.get("recorded_state"), Some(&Value::Null));
        verify(artifact, &[], false);
        verify(
            artifact,
            &["--profile", "hypervisor", "--mode", "pure"],
            false,
        );
        verify(artifact, &["--profile", "core", "--mode", "exec"], false);
    }
    let mut empty = v["guards"]["allow"].clone();
    empty["provenance"]["events"] = json!([]);
    empty["provenance"]["hash_chain"]["head"] = v["seeds"]["allow"]["legacy"].clone();
    verify(&empty, CONTEXT, true);
    verify(
        &empty,
        &["--profile", "hypervisor", "--mode", "pure"],
        false,
    );
}

#[test]
fn all_six_receipts_verify_twice_and_preserve_terminal_states() {
    for id in [
        "success",
        "deny",
        "failed",
        "cancelled",
        "unknown",
        "reconciled",
    ] {
        let v = receipt(id);
        let head = v["provenance"]["hash_chain"]["head"].as_str().unwrap();
        let report = verify(&v, &["--expected-head", head], true);
        assert_eq!(report, verify(&v, &["--expected-head", head], true));
        assert_eq!(report["matches_expected_head"], true);
        assert_eq!(
            report["recorded_state"],
            v["provenance"]["events"]
                .as_array()
                .unwrap()
                .last()
                .unwrap()["state"]
        );
        assert_eq!(report["execution_attested"], false);
        assert_eq!(report["signature_verified"], false);
    }
}
