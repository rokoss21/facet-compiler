//! SPEC-09: §6 source nodes and the separate, compact execution view.
use fct_ast::{
    source::{BodyNode, FacetDocument, FacetNode, KeyValueNode, ValueNode},
    MapKeyKind, ScalarValue, Span, PREVIEW_VERSION,
};
use fct_parser::{normalize_source, parse_document, parse_document_located};
use std::{fs, process::Command};

fn entry(doc: &FacetDocument, block: usize, key: usize) -> &KeyValueNode {
    let FacetNode::Block(b) = &doc.blocks[block] else {
        panic!("expected block")
    };
    let BodyNode::KeyValue(kv) = &b.body[key] else {
        panic!("expected entry")
    };
    kv
}

fn check(source: &str, span: &Span, expected: &str) {
    assert_eq!(&source[span.start..span.end], expected);
    let prefix = &source[..span.start];
    assert_eq!(span.line, prefix.matches('\n').count() + 1);
    assert_eq!(
        span.column,
        prefix.rsplit('\n').next().unwrap().chars().count() + 1
    );
}

#[test]
fn normalized_spans_distinguish_repeated_literals_keys_and_paths() {
    let raw="@meta\r\n  \"x.demo.id\": \"e\u{301}\"\r\n@vars\r  data: { z: [\"e\u{301}\", -1, 1.5, false, null, \"e\u{301}\"], a: $cfg.item.name, z: [] }\r\n";
    let source = normalize_source(raw);
    let doc = parse_document_located(raw).unwrap();
    assert_eq!(doc, parse_document_located(&source).unwrap());
    check(&source, &doc.span, &source);
    let meta = entry(&doc, 0, 0);
    assert_eq!(meta.key_kind, MapKeyKind::String);
    check(&source, &meta.span, "\"x.demo.id\": \"\u{e9}\"");
    let ValueNode::Map { entries, span } = &entry(&doc, 1, 0).value else {
        panic!()
    };
    check(
        &source,
        span,
        source.split_once("data: ").unwrap().1.trim_end(),
    );
    assert_eq!(
        entries.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
        ["z", "a", "z"]
    );
    assert!(entries.iter().all(|e| e.key_kind == MapKeyKind::Identifier));
    check(&source, &entries[2].span, "z: []");
    let ValueNode::List { items, span } = &entries[0].value else {
        panic!()
    };
    check(
        &source,
        span,
        "[\"\u{e9}\", -1, 1.5, false, null, \"\u{e9}\"]",
    );
    for (index, literal, expected) in [
        (1, "-1", ScalarValue::Int(-1)),
        (2, "1.5", ScalarValue::Float(1.5)),
        (3, "false", ScalarValue::Bool(false)),
        (4, "null", ScalarValue::Null),
    ] {
        let ValueNode::Scalar { value, span } = &items[index] else {
            panic!()
        };
        assert_eq!(value, &expected);
        check(&source, span, literal);
    }
    for i in [0, 5] {
        let ValueNode::String { value, span } = &items[i] else {
            panic!()
        };
        assert_eq!(value, "\u{e9}");
        check(&source, span, "\"\u{e9}\"");
        assert_eq!(
            span.start,
            if i == 0 {
                source.find("[\"").unwrap() + 1
            } else {
                source.rfind("\"\u{e9}\"").unwrap()
            }
        );
    }
    let ValueNode::Variable(reference) = &entries[1].value else {
        panic!()
    };
    assert_eq!(reference.name, "cfg");
    assert_eq!(reference.path_segments, ["item", "name"]);
    check(&source, &reference.span, "$cfg.item.name");
    let fct_ast::FacetNode::Vars(vars) = &parse_document(raw).unwrap().blocks[1] else {
        panic!()
    };
    let fct_ast::BodyNode::KeyValue(data) = &vars.body[0] else {
        panic!()
    };
    let fct_ast::ValueNode::Map(map) = &data.value else {
        panic!()
    };
    assert_eq!(
        map.keys().map(String::as_str).collect::<Vec<_>>(),
        ["z", "a"]
    );
    assert_eq!(map["z"], fct_ast::ValueNode::List(vec![]));
    assert_eq!(
        map["a"],
        fct_ast::ValueNode::Variable("cfg.item.name".into())
    );
}

#[test]
fn import_input_pipeline_and_each_argument_have_their_own_range() {
    let source = r#"@import "base.facet"
@vars
  q: @input(type="string", default="  q  ") |> trim() |> replace("q", replacement="x")
@user(when=$flags.enabled)
  content: $q
"#;
    let doc = parse_document_located(source).unwrap();
    let FacetNode::Import(import) = &doc.blocks[0] else {
        panic!()
    };
    assert_eq!(import.path, "base.facet");
    check(source, &import.span, "@import \"base.facet\"\n");
    let ValueNode::Pipeline(p) = &entry(&doc, 1, 0).value else {
        panic!()
    };
    check(
        source,
        &p.span,
        source
            .lines()
            .nth(2)
            .unwrap()
            .strip_prefix("  q: ")
            .unwrap(),
    );
    let ValueNode::Directive(d) = p.initial.as_ref() else {
        panic!()
    };
    assert_eq!(d.name, "input");
    check(source, &d.span, r#"@input(type="string", default="  q  ")"#);
    let ValueNode::String { span, .. } = &d.args["default"] else {
        panic!()
    };
    check(source, span, r#""  q  ""#);
    check(source, &p.lenses[0].span, "trim()");
    let call = &p.lenses[1];
    check(source, &call.span, r#"replace("q", replacement="x")"#);
    for (value, token) in [
        (&call.args[0], "\"q\""),
        (&call.kwargs["replacement"], "\"x\""),
    ] {
        let ValueNode::String { span, .. } = value else {
            panic!()
        };
        check(source, span, token);
    }
    let FacetNode::Block(user) = &doc.blocks[2] else {
        panic!()
    };
    let ValueNode::Variable(flag) = &user.attributes["when"] else {
        panic!()
    };
    check(source, &flag.span, "$flags.enabled");
    check(
        source,
        &user.span,
        "@user(when=$flags.enabled)\n  content: $q\n",
    );
}

#[test]
fn policy_lists_retain_block_and_inline_entry_order() {
    let source = r#"@policy
  deny:
    - id: "first"
      op: "message_emit"
      when: { all: [true, $flags.stop] }
    - { op: "message_emit", id: "last" }
"#;
    let doc = parse_document_located(source).unwrap();
    let ValueNode::List { items, span } = &entry(&doc, 0, 0).value else {
        panic!()
    };
    check(
        source,
        span,
        &source[source.find("- id").unwrap()..source.trim_end().len()],
    );
    let ValueNode::Map { entries, span } = &items[0] else {
        panic!()
    };
    check(
        source,
        span,
        "id: \"first\"\n      op: \"message_emit\"\n      when: { all: [true, $flags.stop] }",
    );
    check(source, &entries[1].span, "op: \"message_emit\"");
    let ValueNode::Map { entries, .. } = &entries[2].value else {
        panic!()
    };
    check(source, &entries[0].span, "all: [true, $flags.stop]");
    let ValueNode::Map { entries, span } = &items[1] else {
        panic!()
    };
    check(source, span, r#"{ op: "message_emit", id: "last" }"#);
    assert_eq!(entries[0].key, "op");
    assert_eq!(entries[1].key, "id");
}

#[test]
fn located_parser_does_not_bypass_source_restrictions() {
    for (source, code) in [
        ("@vars\n  x: { \"k\": 1, k: 2 }\n", "F452"),
        ("@vars\n  x: $data.0\n", "F452"),
        ("@user(when={{flag}})\n  content: \"no\"\n", "F402"),
        ("@vars\n  x: [true,]\n", "F003"),
    ] {
        let error = parse_document_located(source).unwrap_err();
        assert!(error.starts_with(code), "{error}");
        assert_eq!(error, parse_document(source).unwrap_err());
    }
}

#[test]
fn inspect_exposes_expanded_source_without_changing_merged_blocks() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("base.facet"),
        "@vars\r\n  z: \"e\u{301}\"\r\n  a: 3",
    )
    .unwrap();
    for version in ["2.1.3", PREVIEW_VERSION] {
        let source=format!("@meta\n  facet_version: \"{version}\"\n@import \"base.facet\"\n@vars\n  z: \"new\"\n@user\n  content: $z\n");
        fs::write(dir.path().join("main.facet"), &source).unwrap();
        let expanded = source.replace("@import \"base.facet\"", "@vars\n  z: \"\u{e9}\"\n  a: 3");
        let run = |extra: &[&str]| {
            let output = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
                .current_dir(dir.path())
                .args(["inspect", "--input", "main.facet", "--pure"])
                .args(extra)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let view: serde_json::Value = serde_json::from_slice(&run(&[])).unwrap();
        let ast = &view["ast"];
        let syntax = &ast["syntax"];
        assert_eq!(syntax["blocks"].as_array().unwrap().len(), 4);
        for (i, token) in [(1, "\"\u{e9}\""), (2, "\"new\"")] {
            let value = &syntax["blocks"][i]["content"]["body"][0]["KeyValue"]["value"];
            let span: Span = serde_json::from_value(value["span"].clone()).unwrap();
            check(&expanded, &span, token);
        }
        let vars = &ast["blocks"][1]["content"]["body"];
        assert_eq!(vars[0]["KeyValue"]["key"], "z");
        assert_eq!(vars[0]["KeyValue"]["value"]["value"], "new");
        assert_eq!(vars[1]["KeyValue"]["key"], "a");
        run(&["--ast", "view.json"]);
        let file: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.path().join("view.json")).unwrap()).unwrap();
        assert_eq!(ast, &file);
    }
}
