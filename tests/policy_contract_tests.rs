//! SPEC-09: validate effective policy before using it in either profile.
use fct_ast::FacetDocument;
use fct_engine::{ExecutionContext, RDagEngine, ToolExecutor, ToolInvocation};
use fct_render::{effective_policy_json_for_document, policy_hash_for_document};
use fct_resolver::{Resolver, ResolverConfig};
use fct_validator::{TypeChecker, ValidationProfile};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

fn resolve(source: &str) -> FacetDocument {
    Resolver::new(ResolverConfig::default())
        .resolve_phase1(source)
        .unwrap()
        .resolved_ast
}

fn check(source: &str, expected: Option<&str>) {
    let doc = resolve(source);
    for profile in [ValidationProfile::Core, ValidationProfile::Hypervisor] {
        let result = TypeChecker::new().with_profile(profile).validate(&doc);
        match expected {
            Some(code) => {
                let err = result.expect_err(source).to_string();
                assert!(err.starts_with(code), "{profile:?}: {source}: {err}");
            }
            None => result.unwrap_or_else(|err| panic!("{profile:?}: {source}: {err}")),
        }
    }
}

fn compute(source: &str) -> ExecutionContext {
    let doc = resolve(source);
    TypeChecker::new().validate(&doc).unwrap();
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    let mut ctx = ExecutionContext::new(1000);
    engine.execute(&mut ctx).unwrap();
    ctx
}

#[test]
fn merged_policy_hash_binds_version_and_order_but_not_input_values() {
    let source = r#"@vars
  ready: true
@policy
  allow: [{id: "x", op: "message_emit", when: {all: [false]}}, {op: "message_emit", when: false}]
  deny: [{id: "x", op: "message_emit", unless: false}]
@policy
  deny: [{op: "message_emit", when: false}, {id: "x", unless: true}]
  allow: [{id: "x", when: {all: [$ready]}}, {op: "message_emit", when: false}, {id: "y", op: "message_emit"}]
"#;
    let expected = json!({
        "allow":[{"id":"x","op":"message_emit","when":{"all":["$ready"]}},
            {"op":"message_emit","when":false},{"op":"message_emit","when":false},
            {"id":"y","op":"message_emit"}],
        "deny":[{"id":"x","op":"message_emit","unless":true},{"op":"message_emit","when":false}]
    });
    // ASCII keys and boolean/string values: sorted compact JSON is JCS here.
    let hash = |v: &Value| {
        format!(
            "sha256:{:x}",
            Sha256::digest(serde_json::to_vec(v).unwrap())
        )
    };
    let digest = hash(&json!({"policy_version":"1", "policy":expected}));
    assert_ne!(digest, hash(&expected));
    for text in [
        source.to_owned(),
        source.replace("ready: true", "ready: false"),
    ] {
        check(&text, None);
        let doc = resolve(&text);
        assert_eq!(
            effective_policy_json_for_document(&doc).unwrap().as_ref(),
            Some(&expected)
        );
        assert_eq!(
            policy_hash_for_document(&doc).unwrap().as_ref(),
            Some(&digest)
        );
        assert_eq!(compute(&text).policy_hash.as_ref(), Some(&digest));
    }
    let reversed = source.replace(
        r#"{op: "message_emit", when: false}, {id: "y", op: "message_emit"}"#,
        r#"{id: "y", op: "message_emit"}, {op: "message_emit", when: false}"#,
    );
    assert_ne!(compute(&reversed).policy_hash.as_ref(), Some(&digest));
    let absent = "@user\n  content: \"hello\"\n";
    assert!(compute(absent).policy_hash.is_none());
    assert!(policy_hash_for_document(&resolve(absent))
        .unwrap()
        .is_none());
}

#[test]
fn malformed_rules_cannot_hide_in_an_overlay() {
    for list in ["allow", "deny"] {
        for item in [
            r#"{id: "x", unexpected: true}"#,
            r#"{id: 2, op: "message_emit"}"#,
            r#"{id: null, op: "message_emit"}"#,
            r#"{op: "message_emit", effect: 1}"#,
            r#"{op: "message_emit", effect: "x.*.*"}"#,
            r#"{op: "message_emit", effect: "net*"}"#,
            r#"{op: "message_emit", effect: ".*"}"#,
            r#"{op: "message_emit", effect: ""}"#,
        ] {
            check(&format!("@policy\n  {list}: [{{id: \"x\", op: \"message_emit\"}}]\n@policy\n  {list}: [{item}]\n"), Some("F452"));
        }
    }
}

#[test]
fn policy_paths_check_the_selected_field_in_both_profiles() {
    for (expr, expected) in [
        ("$cfg.user.ready", None),
        ("{not: $cfg.user.ready}", None),
        ("$cfg.user.name", Some("F451")),
        ("$cfg", Some("F451")),
        ("$cfg.user.unknown", Some("F405")),
        ("$cfg.user.ready.field", Some("F405")),
        ("$unknown.ready", Some("F401")),
        ("$cfg.user.name |> trim()", Some("F452")),
        ("@input(type=\"bool\")", Some("F452")),
        ("{all: [false, @input(type=\"bool\")]}", Some("F452")),
        ("{any: [true, false |> unknown()]}", Some("F452")),
    ] {
        for field in ["when", "unless"] {
            check(&format!("@vars\n  cfg: {{user: {{ready: true, name: \"Ada\"}}}}\n@policy\n  deny: [{{op: \"message_emit\", {field}: {expr}}}]\n"), expected);
        }
    }
}

#[test]
fn typed_runtime_struct_fields_are_checked_before_compute() {
    for (expr, code) in [
        ("$who.ready", None),
        ("$who.name", Some("F451")),
        ("$who.missing", Some("F405")),
    ] {
        let source = format!("@vars\n  who: @input(type=\"struct {{ ready: bool, name: string }}\")\n@policy\n  allow: [{{op: \"message_emit\", when: {expr}}}]\n");
        let result = TypeChecker::new().validate(&resolve(&source));
        match code {
            Some(code) => assert!(result.unwrap_err().to_string().starts_with(code)),
            None => result.unwrap(),
        }
    }
}

#[test]
fn only_reachable_condition_references_require_resolution() {
    for (expr, expected) in [
        ("{any: [true, $missing]}", None),
        ("{all: [false, $cfg.missing]}", None),
        ("{all: [{not: {any: [false, true]}}, $missing]}", None),
        ("{any: [false, $missing]}", Some("F401")),
        ("{all: [true, $cfg.missing]}", Some("F405")),
        ("{any: [$missing, true]}", Some("F401")),
        ("{any: [true, {all: []}]}", Some("F452")),
    ] {
        check(&format!("@vars\n  cfg: {{ready: false}}\n@policy\n  deny: [{{op: \"message_emit\", when: {expr}}}]\n"), expected);
    }
}

#[test]
fn names_match_canonical_case_and_spelling_at_compile_time() {
    for (op, name) in [
        ("tool_call", "orders.reserve"),
        ("tool_expose", "Orders.Reserve"),
        ("tool_call", "Orders. reserve"),
        ("tool_call", "orders.*"),
        ("lens_call", "Trim"),
        ("message_emit", "User#1"),
        ("message_emit", "user#1 "),
    ] {
        let text = format!("@interface Orders\n  fn reserve() -> string (effect=\"write\")\n@user\n  content: \"ok\"\n@policy\n  deny: [{{op: \"{op}\", name: \"{name}\"}}]\n");
        let err = TypeChecker::new().validate(&resolve(&text)).unwrap_err();
        assert!(err.to_string().starts_with("F452"), "{name}: {err}");
    }
}

#[test]
fn guarded_rules_require_all_fields_and_a_matching_non_null_effect() {
    let source = r#"@vars
  cfg: {ready: true}
  frozen: false
@interface Orders
  fn reserve() -> string (effect="write")
  fn inspect() -> string (effect="read")
@policy
  allow: [{id: "grant", op: "tool_call", name: "Orders.reserve", effect: "write", when: $cfg.ready, unless: $frozen}]
"#;
    for (pattern, effect, name, ready, frozen, accepted) in [
        ("write", Some("write"), "Orders.reserve", true, false, true),
        ("write", Some("write"), "Orders.inspect", true, false, false),
        ("write", Some("write"), "orders.reserve", true, false, false),
        (
            "write",
            Some("write"),
            "Orders.reserve",
            false,
            false,
            false,
        ),
        ("write", Some("write"), "Orders.reserve", true, true, false),
        ("write", None, "Orders.reserve", true, false, false),
        (
            "x.store.*",
            Some("x.store.put"),
            "Orders.reserve",
            true,
            false,
            true,
        ),
        (
            "x.store.*",
            Some("x.storehouse.put"),
            "Orders.reserve",
            true,
            false,
            false,
        ),
        ("x.store.*", None, "Orders.reserve", true, false, false),
    ] {
        let text = source
            .replace("ready: true", &format!("ready: {ready}"))
            .replace("frozen: false", &format!("frozen: {frozen}"))
            .replace("effect: \"write\"", &format!("effect: \"{pattern}\""));
        let ctx = compute(&text);
        let event = decide(&ctx, name, effect);
        assert_eq!(event.decision == "allowed", accepted, "{text}");
        assert_eq!(event.policy_rule_id.as_deref(), accepted.then_some("grant"));
        assert_eq!(event.error_code.as_deref(), (!accepted).then_some("F454"));
    }
}

fn decide(
    ctx: &ExecutionContext,
    name: &str,
    effect: Option<&str>,
) -> fct_engine::ExecutionGuardDecision {
    ToolExecutor::new()
        .evaluate_tool_call_guard(
            &ToolInvocation {
                tool_name: name.into(),
                arguments: HashMap::new(),
                invocation_id: None,
            },
            ctx.effective_policy.as_ref(),
            Some(&ctx.variables),
            "exec",
            "test",
            effect,
        )
        .unwrap()
}

#[test]
fn standard_effects_are_disjoint_and_never_granted_by_default() {
    let effects = [
        "read",
        "write",
        "payment",
        "external",
        "filesystem",
        "network",
    ];
    for declared in effects {
        let src = format!("@interface Orders\n  fn reserve() -> string (effect=\"{declared}\")\n");
        let default = compute(&src);
        let event = decide(&default, "Orders.reserve", Some(declared));
        assert_eq!(event.error_code.as_deref(), Some("F454"));
        let ctx = compute(&format!("{src}@policy\n  allow: [{{op: \"tool_call\", name: \"Orders.*\", effect: \"{declared}\"}}]\n"));
        for actual in effects {
            let event = decide(&ctx, "Orders.reserve", Some(actual));
            assert_eq!(
                event.decision == "allowed",
                declared == actual,
                "{declared} vs {actual}"
            );
            assert_eq!(event.effect_class.as_deref(), Some(actual));
        }
    }
}
