//! SPEC-09: §2 profile boundaries and the recommended §20 CLI forms.
use fct_ast::PREVIEW_VERSION;
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn invoke(dir: &Path, args: &[&str], failure: Option<&str>) -> Vec<u8> {
    let out = Command::new(env!("CARGO_BIN_EXE_facet-fct"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.success(),
        failure.is_none(),
        "{args:?}: {stderr}"
    );
    if let Some(message) = failure {
        assert!(stderr.contains(message), "{args:?}: {stderr}");
    }
    out.stdout
}

fn read_json(dir: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.join(name)).unwrap()).unwrap()
}

#[test]
fn same_imports_have_distinct_core_and_hypervisor_budget_boundaries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("base.facet"),
        r#"@vars
  opts: { enabled: true, text: "before", tags: ["a", "b"] }
@var_types
  enabled: "bool"
@vars
  enabled: true
@context
  budget: 7
@policy
  deny: [{op: "lens_call", name: "trim"}]
"#,
    )
    .unwrap();
    fs::write(
        dir.join("main.facet"),
        format!(
            "@meta\n  facet_version: \"{PREVIEW_VERSION}\"\n{}",
            r#"@import "base.facet"
@vars
  opts: { text: "hello" }
@user(when=$opts.enabled)
  content: $opts.text
  shrink: 1
@assistant
  content: "ok"
@system
  content: "go"
"#
        ),
    )
    .unwrap();
    let core: Value =
        serde_json::from_slice(&invoke(dir, &["core", "--input", "main.facet"], None)).unwrap();
    assert!(!dir.join("execution.json").exists());
    assert_eq!(core["metadata"]["profile"], "core");
    assert_eq!(core["metadata"]["budget_units"], 7);
    assert_eq!(core["metadata"]["policy_version"], "2");
    assert!(core["metadata"]["policy_hash"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert_eq!(
        core["messages"],
        json!([{"role":"system","content":"go"},{"role":"user","content":"hello"},{"role":"assistant","content":"ok"}])
    );
    let hyper: Value =
        serde_json::from_slice(&invoke(dir, &["run", "main.facet", "--pure"], None)).unwrap();
    assert_eq!(hyper["metadata"]["profile"], "hypervisor");
    for key in ["document_hash", "policy_hash", "budget_units"] {
        assert_eq!(hyper["metadata"][key], core["metadata"][key]);
    }
    assert_eq!(hyper["messages"][1]["content"], "hel");
    let artifact = read_json(dir, "execution.json");
    assert_eq!(
        artifact["metadata"]["policy_hash"],
        core["metadata"]["policy_hash"]
    );
    assert!(artifact["provenance"]["hash_chain"]["head"].is_string());
}

#[test]
fn positional_build_run_test_and_inspect_match_the_explicit_forms() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("case.facet"),
        format!(
            "@meta\n  facet_version: \"{PREVIEW_VERSION}\"\n{}",
            r#"@vars
  q: @input(type="string", default="hello") |> trim()
  text: $q |> uppercase()
@user
  content: $text
@test "query"
  input:
    q: "  ok "
  assert:
    - canonical.messages[0].content == "OK"
"#
        ),
    )
    .unwrap();
    fs::write(dir.join("data.json"), r#"{"q":"  order "}"#).unwrap();
    invoke(dir, &["core", "--input", "case.facet"], Some("F801"));
    invoke(dir, &["build", "case.facet"], None);
    assert!(!dir.join("execution.json").exists());
    for mode in ["--pure", "--exec"] {
        let out = invoke(
            dir,
            &["run", "case.facet", "--input", "data.json", mode],
            None,
        );
        let evidence = fs::read(dir.join("execution.json")).unwrap();
        let rendered: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(rendered["messages"][0]["content"], "ORDER");
        assert_eq!(rendered["metadata"]["mode"], &mode[2..]);
        assert_eq!(
            out,
            invoke(
                dir,
                &[
                    "run",
                    "--input",
                    "case.facet",
                    "--runtime-input",
                    "data.json",
                    mode
                ],
                None
            )
        );
        assert_eq!(evidence, fs::read(dir.join("execution.json")).unwrap());
    }
    let report: Value = serde_json::from_slice(&invoke(
        dir,
        &["test", "case.facet", "--output", "json"],
        None,
    ))
    .unwrap();
    assert_eq!(report["tests"][0]["status"], "passed");
    invoke(
        dir,
        &[
            "inspect",
            "case.facet",
            "--ast",
            "ast.json",
            "--dag",
            "dag.json",
            "--layout",
            "layout.json",
            "--policy",
            "policy.json",
        ],
        None,
    );
    let old: Value =
        serde_json::from_slice(&invoke(dir, &["inspect", "--input", "case.facet"], None)).unwrap();
    for view in ["ast", "dag", "layout", "policy"] {
        assert!(old[view].is_object());
        assert_eq!(old[view], read_json(dir, &format!("{view}.json")));
    }
    assert_eq!(old["dag"]["nodes"][1]["depends_on"], json!(["q"]));
}

#[test]
fn ambiguous_paths_are_rejected_before_artifact_creation() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("case.facet"), "@user\n  content: \"hello\"\n").unwrap();
    for cmd in ["build", "inspect", "test", "codegen"] {
        invoke(
            dir,
            &[cmd, "case.facet", "--input", "case.facet"],
            Some("cannot be used"),
        );
    }
    invoke(
        dir,
        &[
            "run",
            "case.facet",
            "--input",
            "one.json",
            "--runtime-input",
            "two.json",
        ],
        Some("cannot be used"),
    );
    invoke(dir, &["run"], Some("required"));
    invoke(
        dir,
        &["run", "case.facet", "--pure", "--exec"],
        Some("cannot be used"),
    );
    fs::write(dir.join("bad.facet"), "@user\n  content: [1,]\n").unwrap();
    invoke(dir, &["build", "bad.facet"], Some("F003"));
    assert!(!dir.join("execution.json").exists());
}

#[test]
fn codegen_supports_both_targets_without_implicit_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("api.facet"),
        "@interface Lookup\n  fn find(id: string) -> string (effect=\"read\")\n  fn health() -> string (effect=\"read\")\n  fn which(self: string) -> string (effect=\"read\")\n",
    )
    .unwrap();
    for (lang, target, part) in [
        (
            "python",
            "facet-sdk-python/__init__.py",
            "async def find(self, id: str) -> str:",
        ),
        (
            "ts",
            "facet-sdk-typescript/api.types.ts",
            "find(id: string): Promise<string>",
        ),
    ] {
        let args = ["codegen", "api.facet", "--lang", lang];
        invoke(dir, &args, None);
        let file = dir.join(target);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(part), "{text}");
        if lang == "python" {
            assert!(text.contains("async def health(self) -> str:"));
            assert!(text.contains("async def which(self_, self: str) -> str:"));
        } else {
            assert!(text.contains("health(): Promise<string>"));
            assert!(text.contains("which(self: string): Promise<string>"));
        }
        invoke(
            dir,
            &[
                "codegen",
                "--input",
                "api.facet",
                "--language",
                lang,
                "--output",
                "explicit",
            ],
            None,
        );
        assert_eq!(
            fs::read_to_string(dir.join("explicit").join(file.file_name().unwrap())).unwrap(),
            text
        );
        fs::write(&file, "preserve").unwrap();
        invoke(dir, &args, Some("--output"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "preserve");
    }
    invoke(
        dir,
        &["codegen", "api.facet", "--name", "../outside"],
        Some("single file name"),
    );
    assert!(!dir.join("outside.ts").exists());
}
