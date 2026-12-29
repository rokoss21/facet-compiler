use fct_parser::parse_document;
use fct_resolver::{Resolver, ResolverConfig};
use fct_validator::validate_document;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_temp_subdir(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(".tmp_{}_{}", prefix, nanos)
}

#[test]
fn nested_relative_imports_stay_local_and_reproducible() {
    use std::process::Command;
    let dir = std::env::temp_dir().join(unique_temp_subdir("nested_ok"));
    let root = dir.join("root");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("main.facet"), "@import \"sub/first.facet\"\n").unwrap();
    fs::write(root.join("sub/first.facet"), "@import \"leaf.facet\"\n").unwrap();
    fs::write(root.join("sub/leaf.facet"), "@user\n  content: \"ok\"\n").unwrap();
    for base in [&dir, &root] {
        fs::write(
            base.join("leaf.facet"),
            "@user\n  content: \"wrong root\"\n",
        )
        .unwrap();
    }
    let mut first = None;
    for marker in ["untrusted_one", "untrusted_two"] {
        for cmd in ["build", "run"] {
            let mut cli = Command::new(env!("CARGO_BIN_EXE_facet-fct"));
            cli.current_dir(&dir).env("FACET_UNTRUSTED", marker).args([
                cmd,
                "--input",
                "root/main.facet",
            ]);
            if cmd == "run" {
                cli.args(["--format", "json", "--pure"]);
            }
            let result = cli.output().unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(!String::from_utf8_lossy(&result.stdout).contains(marker));
            if cmd == "run" {
                let request: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
                assert_eq!(
                    request["messages"],
                    serde_json::json!([{"role":"user","content":"ok"}])
                );
                assert_eq!(
                    first.get_or_insert_with(|| result.stdout.clone()),
                    &result.stdout
                );
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn compile_and_run_limit_imports_to_the_same_hermetic_root() {
    use std::process::Command;
    let dir = std::env::temp_dir().join(unique_temp_subdir("boundary"));
    let allowed = dir.join("root");
    fs::create_dir_all(allowed.join("modules")).unwrap();
    fs::write(
        allowed.join("modules/ok.facet"),
        "@user\n  content: \"ok\"\n",
    )
    .unwrap();
    let outside = dir.join("outside.facet");
    fs::write(&outside, "@user\n  content: \"DENIED_SENTINEL\"\n").unwrap();
    let mut cases = vec![
        ("modules/ok.facet".to_string(), true),
        ("../outside.facet".to_string(), false),
        ("https://example.invalid/never.facet".to_string(), false),
        (outside.to_string_lossy().replace('\\', "/"), false),
    ];
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, allowed.join("linked.facet")).unwrap();
        cases.push(("linked.facet".to_string(), false));
    }
    let mut canonical = None;
    for (path, accepted) in cases.drain(..) {
        fs::write(allowed.join("main.facet"), format!("@import \"{path}\"\n")).unwrap();
        for cmd in ["build", "run"] {
            for value in ["env_a", "env_b"] {
                let mut cli = Command::new(env!("CARGO_BIN_EXE_facet-fct"));
                cli.current_dir(&dir).env("FACET_UNTRUSTED", value).args([
                    cmd,
                    "--input",
                    "root/main.facet",
                ]);
                if cmd == "run" {
                    cli.args(["--format", "json", "--pure"]);
                }
                let output = cli.output().unwrap();
                assert_eq!(output.status.success(), accepted, "{path}: {output:?}");
                let stdout = String::from_utf8(output.stdout).unwrap();
                let stderr = String::from_utf8(output.stderr).unwrap();
                for marker in [value, "DENIED_SENTINEL"] {
                    assert!(!stdout.contains(marker) && !stderr.contains(marker));
                }
                if !accepted {
                    assert!(stderr.contains("F601"), "{cmd}: {stderr}");
                    assert!(!allowed.join("execution.json").exists());
                } else if cmd == "run" {
                    assert_eq!(canonical.get_or_insert(stdout.clone()), &stdout);
                    let request: serde_json::Value = serde_json::from_str(&stdout).unwrap();
                    assert_eq!(request["messages"][0]["content"], "ok");
                    fs::remove_file(allowed.join("execution.json")).unwrap();
                }
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn import_cycle_is_detected_as_f602() {
    let dir_name = unique_temp_subdir("facet_cycle");
    let root = std::env::current_dir().unwrap().join(&dir_name);
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("a.facet"), "@import \"b.facet\"\n").unwrap();
    fs::write(root.join("b.facet"), "@import \"a.facet\"\n").unwrap();

    let source = format!("@import \"{}/a.facet\"\n", dir_name);
    let doc = parse_document(&source).unwrap();
    let result = validate_document(&doc);

    let _ = fs::remove_dir_all(&root);

    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("F602"), "expected F602, got: {}", msg);
}

#[test]
fn filename_circular_without_cycle_is_allowed() {
    let dir_name = unique_temp_subdir("facet_no_cycle");
    let root = std::env::current_dir().unwrap().join(&dir_name);
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("circular.facet"), "@vars\n  value: \"ok\"\n").unwrap();

    let source = format!("@import \"{}/circular.facet\"\n", dir_name);
    let doc = parse_document(&source).unwrap();
    let result = validate_document(&doc);

    let _ = fs::remove_dir_all(&root);

    assert!(
        result.is_ok(),
        "unexpected validation error: {:?}",
        result.err()
    );
}

#[test]
fn url_import_is_rejected_as_f601() {
    let source = "@import \"https://example.com/a.facet\"\n";
    let doc = parse_document(source).unwrap();
    let result = validate_document(&doc);

    assert!(result.is_err());
    let msg = result.unwrap_err().to_string();
    assert!(msg.contains("F601"), "expected F601, got: {}", msg);
}

#[test]
fn vars_singleton_merge_preserves_first_insertion_order() {
    let dir_name = unique_temp_subdir("facet_vars_singleton");
    let root = std::env::current_dir().unwrap().join(&dir_name);
    fs::create_dir_all(&root).unwrap();

    fs::write(root.join("module.facet"), "@vars\n  y: \"imported\"\n").unwrap();

    let source = format!(
        "@vars\n  x: \"root\"\n@import \"{}/module.facet\"\n@vars\n  z: \"tail\"\n  x: \"override\"\n",
        dir_name
    );
    let doc = parse_document(&source).unwrap();

    let cwd = std::env::current_dir().unwrap();
    let mut resolver = Resolver::new(ResolverConfig {
        allowed_roots: vec![cwd.clone()],
        base_dir: cwd,
    });
    let resolved = resolver.resolve(doc).unwrap();

    let _ = fs::remove_dir_all(&root);

    let vars_blocks: Vec<_> = resolved
        .blocks
        .iter()
        .filter_map(|node| match node {
            fct_ast::FacetNode::Vars(block) => Some(block),
            _ => None,
        })
        .collect();

    assert_eq!(
        vars_blocks.len(),
        1,
        "expected merged singleton @vars block"
    );

    let keys: Vec<_> = vars_blocks[0]
        .body
        .iter()
        .filter_map(|item| match item {
            fct_ast::BodyNode::KeyValue(kv) => Some(kv.key.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(keys, vec!["x", "y", "z"]);

    let x_value = vars_blocks[0]
        .body
        .iter()
        .find_map(|item| match item {
            fct_ast::BodyNode::KeyValue(kv) if kv.key == "x" => Some(&kv.value),
            _ => None,
        })
        .expect("x should exist");
    assert_eq!(x_value, &fct_ast::ValueNode::String("override".to_string()));
}
