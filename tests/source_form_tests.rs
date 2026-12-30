//! SPEC-09: normalized source, diagnostics and ordered resolution.
use fct_ast::{
    BodyNode, FacetBlock, FacetNode, KeyValueNode, MapKeyKind, ScalarValue, Span, ValueNode,
};
use fct_parser::{compute_document_hash, normalize_source, parse_document, parse_document_bytes};
use fct_resolver::{Resolver, ResolverConfig};
use fct_validator::{TypeChecker, ValidationProfile};
use sha2::{Digest, Sha256};
use std::fs;

fn entry(block: &FacetBlock, index: usize) -> &KeyValueNode {
    let BodyNode::KeyValue(kv) = &block.body[index] else {
        panic!("missing map entry")
    };
    kv
}

fn reject(source: &str, code: &str) {
    let err = parse_document(source).expect_err(source);
    assert!(err.starts_with(code), "{source:?}: {err}");
}

fn check_span(source: &str, span: &Span, text: &str, line: usize, column: usize) {
    assert_eq!((span.line, span.column), (line, column), "{text}");
    assert_eq!(&source[span.start..span.end], text);
}

#[test]
fn normalized_bytes_determine_document_spans_and_sha256_before_resolution() {
    let expected = "# Caf\u{e9}\n@user\n  content: \"\u{e9}\"\n";
    let input = "# Cafe\u{301}\r\n@user\r  content: \"e\u{301}\"\r\n";
    assert_eq!(normalize_source(input), expected);
    assert_eq!(
        compute_document_hash(input),
        format!("{:x}", Sha256::digest(expected.as_bytes()))
    );
    let doc = parse_document_bytes(input.as_bytes()).unwrap();
    assert_eq!(doc, parse_document(expected).unwrap());
    let output = Resolver::new(ResolverConfig::default())
        .resolve_phase1(input)
        .unwrap();
    assert_eq!(output.resolved_source_form, expected);
    assert_eq!(output.resolved_ast, doc);
    check_span(expected, &doc.span, expected, 1, 1);
    let FacetNode::User(user) = &doc.blocks[0] else {
        panic!()
    };
    check_span(expected, &user.span, "@user\n  content: \"\u{e9}\"\n", 2, 1);
    check_span(expected, &entry(user, 0).span, "content: \"\u{e9}\"", 3, 3);
}

#[test]
fn invalid_utf8_and_raw_tabs_never_reach_the_ast() {
    for bytes in [
        &b"@user\n  content: \"\xff\"\n"[..],
        b"# \xc3",
        b"\xed\xa0\x80",
    ] {
        assert!(parse_document_bytes(bytes).unwrap_err().starts_with("F003"));
    }
    for source in [
        "#\tcomment\n",
        "@vars\n\tbad: 0\n",
        "@user\r\n  content: \"a\tb\"\r\n",
    ] {
        reject(source, "F002");
    }
}

#[test]
fn ascii_identifiers_preserve_case_digits_and_leading_underscore() {
    let doc = parse_document("@vars\n  _A9: {X_0: true}\n  a: $_A9.X_0\n  A: false\n").unwrap();
    let FacetNode::Vars(vars) = &doc.blocks[0] else {
        panic!()
    };
    assert_eq!(entry(vars, 0).key, "_A9");
    assert_eq!(entry(vars, 1).key, "a");
    assert_eq!(entry(vars, 1).value, ValueNode::Variable("_A9.X_0".into()));
    assert_eq!(entry(vars, 2).key, "A");
}

#[test]
fn invalid_identifiers_fail_in_headers_keys_paths_and_calls() {
    for bad in ["9name", "dash-name", "\u{e9}", "a\u{03b2}"] {
        for source in [
            format!("@{bad}\n  x: 0\n"),
            format!("@vars\n  {bad}: 0\n"),
            format!("@vars\n  x: {{{bad}: 0}}\n"),
            format!("@vars\n  x: ${bad}\n"),
            format!("@vars\n  x: \"x\" |> {bad}()\n"),
            format!("@user({bad}=true)\n  content: \"x\"\n"),
        ] {
            reject(&source, "F003");
        }
    }
    reject("@vars\n  x: $ok.\u{e9}\n", "F003");
}

#[test]
fn strings_and_scalar_kinds_survive_nested_literals() {
    let doc = parse_document(
        r#"@vars
  x: ["\"\\\n\t\r\u00E9", true, false, null, -41, 0, -1.25E+2, 3.0e-1, 2e3]
"#,
    )
    .unwrap();
    let FacetNode::Vars(vars) = &doc.blocks[0] else {
        panic!()
    };
    let ValueNode::List(values) = &entry(vars, 0).value else {
        panic!()
    };
    assert_eq!(values[0], ValueNode::String("\"\\\n\t\r\u{e9}".into()));
    assert_eq!(
        values[1..],
        [
            ScalarValue::Bool(true),
            ScalarValue::Bool(false),
            ScalarValue::Null,
            ScalarValue::Int(-41),
            ScalarValue::Int(0),
            ScalarValue::Float(-125.0),
            ScalarValue::Float(0.3),
            ScalarValue::Float(2000.0)
        ]
        .map(ValueNode::Scalar)
    );
}

#[test]
fn malformed_escapes_and_unclosed_strings_are_syntax_errors() {
    for bad in [
        r#""\q""#,
        r#""\u123""#,
        r#""\u0zz0""#,
        r#""\uD800""#,
        r#""unfinished"#,
        "\"line\nbreak\"",
    ] {
        reject(&format!("@vars\n  s: {bad}\n"), "F003");
    }
}

#[test]
fn invalid_or_nonfinite_scalars_do_not_coerce_to_literals() {
    for bad in [
        "True", "nil", "TRUE", "false1", "nullx", "+1", "--1", ".5", "1.", "1e", "1.0e-", "NaN",
        "Infinity", "1.0e9999",
    ] {
        reject(&format!("@vars\n  s: [{bad}]\n"), "F003");
    }
}

#[test]
fn attribute_grammar_keeps_atoms_distinct_from_expressions() {
    let doc = parse_document(
        "@user(a=\"ok\", b=-1, c=1.5, d=true, e=null, when=$cfg.ready)\n  content: \"ok\"\n",
    )
    .unwrap();
    let FacetNode::User(block) = &doc.blocks[0] else {
        panic!()
    };
    assert_eq!(
        block.attributes.values().cloned().collect::<Vec<_>>(),
        vec![
            ValueNode::String("ok".into()),
            ValueNode::Scalar(ScalarValue::Int(-1)),
            ValueNode::Scalar(ScalarValue::Float(1.5)),
            ValueNode::Scalar(ScalarValue::Bool(true)),
            ValueNode::Scalar(ScalarValue::Null),
            ValueNode::Variable("cfg.ready".into())
        ]
    );
}

#[test]
fn attributes_reject_input_collections_and_pipelines_before_profile_checks() {
    for value in [
        "@input(type=\"bool\")",
        "@input(type=\"bool\") |> default(false)",
        "[1]",
        "{}",
        "$v |> trim()",
    ] {
        reject(&format!("@user(when={value})\n  content: \"ok\"\n"), "F003");
        reject(
            &format!("@interface A\n  fn run() -> string (effect={value})\n"),
            "F003",
        );
    }
}

#[test]
fn only_attribute_strings_trigger_interpolation_diagnostics() {
    parse_document("# @user(when=\"{{unused}}\")\n@user\n  content: \"@label({{text}})\"\n")
        .unwrap();
    for value in ["before){{x}}", "\\u007b\\u007bx", "x}}"] {
        reject(
            &format!("@system(id=\"{value}\")\n  content: \"ok\"\n"),
            "F402",
        );
    }
}

#[test]
fn nested_inline_collections_are_literals_in_both_profiles() {
    let source = "@meta\n  facet_version: \"2.2.0-alpha.11\"\n@vars\n  cfg: {tags: [\"a\", \"b\"], opts: {count: 3}, empty: []}\n@user\n  content: \"ok\"\n";
    let doc = parse_document(source).unwrap();
    for profile in [ValidationProfile::Core, ValidationProfile::Hypervisor] {
        TypeChecker::new()
            .with_profile(profile)
            .validate(&doc)
            .unwrap();
    }
    let FacetNode::Vars(vars) = &doc.blocks[1] else {
        panic!()
    };
    let ValueNode::Map(cfg) = &entry(vars, 0).value else {
        panic!()
    };
    assert_eq!(
        cfg["tags"],
        ValueNode::List(vec![
            ValueNode::String("a".into()),
            ValueNode::String("b".into())
        ])
    );
    assert_eq!(cfg["empty"], ValueNode::List(vec![]));
    let ValueNode::Map(opts) = &cfg["opts"] else {
        panic!()
    };
    assert_eq!(opts["count"], ValueNode::Scalar(ScalarValue::Int(3)));
}

#[test]
fn trailing_commas_fail_at_any_inline_depth() {
    for value in [
        "[1,]",
        "{x: true, }",
        "[{k: 0,}]",
        "{a: [1,\n    # no next element\n  ]}",
        "[{},\n  ]",
    ] {
        reject(&format!("@vars\n  x: {value}\n"), "F003");
    }
}

#[test]
fn normalized_ranges_end_at_the_node_and_not_the_end_of_the_document() {
    let source = "@import \"a.facet\"\n@meta\n  \"note\": \"\u{e9}\"\n@vars\n  x: @input(type=\"string\") |> trim() |> uppercase()\n  opts:\n    ok: true\n@user\n  content: $x\n";
    let doc = parse_document(&source.replace('\u{e9}', "e\u{301}").replace('\n', "\r\n")).unwrap();
    let [FacetNode::Import(import), FacetNode::Meta(meta), FacetNode::Vars(vars), FacetNode::User(_)] =
        doc.blocks.as_slice()
    else {
        panic!()
    };
    check_span(source, &import.span, "@import \"a.facet\"\n", 1, 1);
    let note = entry(meta, 0);
    assert_eq!(note.key_kind, MapKeyKind::String);
    check_span(source, &note.span, "\"note\": \"\u{e9}\"", 3, 3);
    let x = entry(vars, 0);
    assert_eq!(x.key_kind, MapKeyKind::Identifier);
    check_span(
        source,
        &x.span,
        "x: @input(type=\"string\") |> trim() |> uppercase()",
        5,
        3,
    );
    let ValueNode::Pipeline(pipeline) = &x.value else {
        panic!()
    };
    check_span(
        source,
        &pipeline.span,
        "@input(type=\"string\") |> trim() |> uppercase()",
        5,
        6,
    );
    let ValueNode::Directive(input) = pipeline.initial.as_ref() else {
        panic!()
    };
    check_span(source, &input.span, "@input(type=\"string\")", 5, 6);
    check_span(source, &pipeline.lenses[0].span, "trim()", 5, 31);
    check_span(source, &pipeline.lenses[1].span, "uppercase()", 5, 41);
    check_span(source, &entry(vars, 1).span, "opts:\n    ok: true\n", 6, 3);
}

#[test]
fn deep_merge_and_policy_rules_preserve_first_positions_not_last_writes() {
    let source = r#"@vars
  cfg: {z: 1, inner: {b: false, a: "A"}}
  second: true
@policy
  allow: [{id: "z", op: "message_emit", when: {all: [true, false]}}, {op: "message_emit"}]
@vars
  cfg: {inner: {b: true, c: "C"}, extra: 2}
  third: false
@policy
  allow: [{id: "z", name: "user#1"}, {id: "a", op: "message_emit"}]
"#;
    let doc = Resolver::new(ResolverConfig::default())
        .resolve_phase1(source)
        .unwrap()
        .resolved_ast;
    let [FacetNode::Vars(vars), FacetNode::Policy(policy)] = doc.blocks.as_slice() else {
        panic!()
    };
    assert_eq!(
        [0, 1, 2].map(|i| entry(vars, i).key.as_str()),
        ["cfg", "second", "third"]
    );
    let ValueNode::Map(cfg) = &entry(vars, 0).value else {
        panic!()
    };
    assert_eq!(cfg.keys().collect::<Vec<_>>(), ["z", "inner", "extra"]);
    let ValueNode::Map(inner) = &cfg["inner"] else {
        panic!()
    };
    assert_eq!(inner.keys().collect::<Vec<_>>(), ["b", "a", "c"]);
    assert_eq!(inner["b"], ValueNode::Scalar(ScalarValue::Bool(true)));
    let ValueNode::List(rules) = &entry(policy, 0).value else {
        panic!()
    };
    let [ValueNode::Map(first), ValueNode::Map(second), ValueNode::Map(last)] = rules.as_slice()
    else {
        panic!()
    };
    assert_eq!(
        first.keys().collect::<Vec<_>>(),
        ["id", "op", "when", "name"]
    );
    assert_eq!(first["name"], ValueNode::String("user#1".into()));
    let ValueNode::Map(cond) = &first["when"] else {
        panic!()
    };
    assert_eq!(
        cond["all"],
        ValueNode::List(vec![
            ValueNode::Scalar(ScalarValue::Bool(true)),
            ValueNode::Scalar(ScalarValue::Bool(false))
        ])
    );
    assert!(!second.contains_key("id"));
    assert_eq!(last["id"], ValueNode::String("a".into()));
}

#[test]
fn quoted_keys_remain_visible_to_validation_after_an_override() {
    for (first, second) in [("name", "\"name\""), ("\"name\"", "name")] {
        for facet in ["meta", "vars"] {
            let source = format!("@{facet}\n  {first}: 1\n@{facet}\n  {second}: 2\n");
            let doc = Resolver::new(ResolverConfig::default())
                .resolve_phase1(&source)
                .unwrap()
                .resolved_ast;
            let result = TypeChecker::new().validate(&doc);
            if facet == "meta" {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().to_string().starts_with("F452"));
            }
        }
    }
}

#[test]
fn repeatable_interfaces_tests_and_messages_survive_import_in_place() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut resolver = Resolver::new(ResolverConfig {
        base_dir: dir.to_owned(),
        allowed_roots: vec![dir.canonicalize().unwrap()],
    });
    let group = |name: &str| {
        format!("@interface {name}\n  fn lookup(id: int) -> string (effect=\"read\")\n@test \"{name}\"\n  assert: []\n@system\n  content: \"{name}\"\n@assistant\n  content: \"{name}\"\n")
    };
    let module = group("Middle");
    fs::write(dir.join("group.facet"), &module).unwrap();
    let raw = format!(
        "{}@import \"group.facet\"\n{}",
        group("First"),
        group("Last")
    );
    let output = resolver.resolve_phase1(&raw).unwrap();
    assert_eq!(
        output.resolved_source_form,
        format!("{}{module}{}", group("First"), group("Last"))
    );
    assert_eq!(output.resolved_ast.blocks.len(), 12);
    for (chunk, name) in output
        .resolved_ast
        .blocks
        .chunks_exact(4)
        .zip(["First", "Middle", "Last"])
    {
        let [FacetNode::Interface(api), FacetNode::Test(test), FacetNode::System(system), FacetNode::Assistant(assistant)] =
            chunk
        else {
            panic!()
        };
        assert_eq!(api.name, name);
        assert_eq!(test.name, name);
        for block in [system, assistant] {
            assert_eq!(entry(block, 0).value, ValueNode::String(name.into()));
        }
    }
    let parsed = parse_document(&module).unwrap();
    let FacetNode::Interface(api) = &parsed.blocks[0] else {
        panic!()
    };
    let signature = "fn lookup(id: int) -> string (effect=\"read\")\n";
    check_span(
        &module,
        &api.span,
        &format!("@interface Middle\n  {signature}"),
        1,
        1,
    );
    check_span(&module, &api.functions[0].span, signature, 2, 3);
    check_span(&module, &api.functions[0].params[0].span, "id: int", 2, 13);
}

#[test]
fn extension_calls_parse_before_profile_and_registry_checks() {
    for version in [fct_ast::FACET_VERSION, fct_ast::PREVIEW_VERSION] {
        let source = format!(
            "@meta\n  facet_version: \"{version}\"\n@vars\n  x: {{acme: {{trim: \"ok\"}}}}\n  y: $x.acme.trim |> x._Acme2.trim() |> trim()\n"
        );
        let doc = parse_document(&source).unwrap();
        let FacetNode::Vars(vars) = &doc.blocks[1] else {
            panic!()
        };
        let ValueNode::Pipeline(pipeline) = &entry(vars, 1).value else {
            panic!()
        };
        let call = &pipeline.lenses[0];
        assert_eq!(call.name, "x._Acme2.trim");
        check_span(&source, &call.span, "x._Acme2.trim()", 5, 22);
        assert_eq!(pipeline.lenses[1].name, "trim");
        for (profile, code) in [
            (ValidationProfile::Core, "F801"),
            (ValidationProfile::Hypervisor, "F802"),
        ] {
            let err = TypeChecker::new()
                .with_profile(profile)
                .validate(&doc)
                .unwrap_err();
            assert!(err.to_string().starts_with(code), "{err}");
        }
    }
}

#[test]
fn only_extension_positions_accept_qualified_identifiers() {
    for name in [
        "x.acme",
        "x..trim",
        "x.2host.trim",
        "x.host.2",
        "X.a.b",
        "a.b",
        "x.a.b.c",
        "x.h\u{f4}st.trim",
    ] {
        reject(&format!("@vars\n  a: \"ok\" |> {name}()\n"), "F003");
        reject(&format!("@{name}\n  a: 1\n"), "F003");
    }
    reject("@user(x.acme.when=true)\n  content: \"ok\"\n", "F003");
    reject(
        "@user(when=$x |> x.acme.allow())\n  content: \"ok\"\n",
        "F003",
    );
}

#[test]
fn unknown_extension_cardinality_is_not_merged_into_meta() {
    for name in ["x_acme_event", "x.acme.event"] {
        let source = format!("@meta\n  name: \"ok\"\n@{name}\n  name: \"overwrite\"\n");
        let result = Resolver::new(ResolverConfig::default()).resolve_phase1(&source);
        assert!(result
            .err()
            .expect("unknown extension")
            .to_string()
            .contains("F452"));
    }
}

#[test]
fn keyed_lists_deep_merge_matches_in_place_and_append_new_ids() {
    let text = r#"@vars(key="id")
  rows: [{id: "z", cfg: {n: 0, keep: true}}, {id: "b"}]
@vars
  rows: [{id: "z", cfg: {n: 1}}, {id: "a"}]
"#;
    let phase = Resolver::new(ResolverConfig::default())
        .resolve_phase1(text)
        .unwrap();
    let FacetNode::Vars(vars) = &phase.resolved_ast.blocks[0] else {
        panic!()
    };
    let ValueNode::List(rows) = &entry(vars, 0).value else {
        panic!()
    };
    let [ValueNode::Map(z), ValueNode::Map(b), ValueNode::Map(a)] = rows.as_slice() else {
        panic!()
    };
    assert_eq!(
        [&z["id"], &b["id"], &a["id"]],
        ["z", "b", "a"]
            .map(|s| ValueNode::String(s.into()))
            .each_ref()
    );
    let ValueNode::Map(cfg) = &z["cfg"] else {
        panic!()
    };
    assert_eq!(cfg["n"], ValueNode::Scalar(ScalarValue::Int(1)));
    assert_eq!(cfg["keep"], ValueNode::Scalar(ScalarValue::Bool(true)));
}

#[test]
fn missing_keys_cannot_hide_in_either_side_of_a_keyed_merge() {
    for invalid in ["[1]", "[{other: 2}]", "[{id: \"a\"}, {}]"] {
        for source in [
            format!("@vars(key=\"id\")\n  rows: {invalid}\n"),
            format!("@vars\n  rows: {invalid}\n@vars(key=\"id\")\n  rows: []\n"),
            format!("@vars(key=\"id\")\n  rows: []\n@vars\n  rows: {invalid}\n"),
        ] {
            let result = Resolver::new(ResolverConfig::default()).resolve_phase1(&source);
            assert!(result.err().expect(&source).to_string().starts_with("F452"));
        }
    }
}

#[test]
fn invalid_imported_policy_key_is_not_a_missing_import() {
    let dir = tempfile::tempdir_in(".").unwrap();
    fs::write(
        dir.path().join("policy.facet"),
        "@policy\n  deny: [{\"op\": \"message_emit\"}]\n",
    )
    .unwrap();
    let source = format!(
        "@import \"{}/policy.facet\"\n",
        dir.path().file_name().unwrap().to_str().unwrap()
    );
    let err = TypeChecker::new()
        .validate(&parse_document(&source).unwrap())
        .unwrap_err();
    assert!(err.to_string().starts_with("F452"), "{err}");
}

#[test]
fn invalid_imported_keyed_row_is_a_constraint_error_not_a_missing_import() {
    let dir = tempfile::tempdir_in(".").unwrap();
    let module = dir.path().join("bad.facet");
    fs::write(&module, "@vars(key=\"id\")\n  rows: [{other: 2}]\n").unwrap();
    let source = format!(
        "@import \"{}/bad.facet\"\n",
        dir.path().file_name().unwrap().to_str().unwrap()
    );
    let err = TypeChecker::new()
        .validate(&parse_document(&source).unwrap())
        .unwrap_err();
    assert!(err.to_string().starts_with("F452"), "{err}");
}

#[test]
fn imports_preserve_surrounding_bytes_and_repeatable_blocks_in_encounter_order() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut resolver = Resolver::new(ResolverConfig {
        base_dir: dir.to_owned(),
        allowed_roots: vec![dir.canonicalize().unwrap()],
    });
    let before = "@user\n  content: \"first\"\n\n";
    let after = "\n@system\n  content: \"after\"\n@user\n  content: \"last\"";
    let middle = "@user\n  content: \"Caf\u{e9}\"";
    let leaf = dir.join("leaf.facet");
    fs::write(dir.join("parent.facet"), "@import \"leaf.facet\"\r\n\r\n").unwrap();
    for ending in ["", "\n", "\r\n\r\n\r\n"] {
        fs::write(
            &leaf,
            format!("@user\r\n  content: \"Cafe\u{301}\"{ending}"),
        )
        .unwrap();
        for path in ["leaf.facet", "parent.facet"] {
            let raw = format!("{before}@import \"{path}\"\n{after}");
            let output = resolver.resolve_phase1(&raw).unwrap();
            assert_eq!(
                output.resolved_source_form,
                format!("{before}{middle}\n{after}")
            );
            let ast = output.resolved_ast;
            let [FacetNode::User(a), FacetNode::User(b), FacetNode::System(c), FacetNode::User(d)] =
                ast.blocks.as_slice()
            else {
                panic!()
            };
            assert_eq!(
                [a, b, c, d].map(|block| entry(block, 0).value.clone()),
                ["first", "Caf\u{e9}", "after", "last"].map(|s| ValueNode::String(s.into()))
            );
            for end in ["", "\n"] {
                assert_eq!(
                    resolver
                        .resolve_source_form(&format!("{before}@import \"{path}\"{end}"))
                        .unwrap(),
                    format!("{before}{middle}\n")
                );
            }
        }
    }
    fs::write(leaf, "").unwrap();
    assert_eq!(
        resolver
            .resolve_source_form(&format!("{before}@import \"leaf.facet\""))
            .unwrap(),
        format!("{before}\n")
    );
}
