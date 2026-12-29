use fct_parser::parse_document;
use fct_validator::{TypeChecker, ValidationProfile};

fn validate_with_profile(source: &str, profile: ValidationProfile) -> Result<(), String> {
    let doc = parse_document(source)?;
    let mut checker = TypeChecker::new().with_profile(profile);
    checker.validate(&doc).map_err(|e| e.to_string())
}

#[test]
fn lens_arguments_are_checked_as_expressions_not_attributes() {
    let ok = "@vars\n  x: \"hello\" |> default(value=$later |> trim())\n  later: \" ok \"\n";
    validate_with_profile(ok, ValidationProfile::Hypervisor).unwrap();
    assert!(validate_with_profile(ok, ValidationProfile::Core)
        .unwrap_err()
        .contains("F801"));
    for (arg, code) in [
        ("1 |> trim()", "F451"),
        ("value=[{x: false |> uppercase()}]", "F451"),
        ("value=\"x\" |> no_such_lens()", "F802"),
        ("@input(type=\"string\") |> trim()", "F452"),
        ("value=[@input(type=\"string\")]", "F452"),
        ("\"x\" |> trim(),", "F003"),
        ("value=\"a\", value=\"b\"", "F003"),
    ] {
        let source = format!("@vars\n  x: \"hello\" |> default({arg})\n");
        let err = validate_with_profile(&source, ValidationProfile::Hypervisor).unwrap_err();
        assert!(err.contains(code), "{arg}: {err}");
    }
    for (source, code) in [
        (
            "@user\n  content: \"ok\" |> default(value=$missing |> trim())\n",
            "F401",
        ),
        (
            "@user(when=true |> default(false))\n  content: \"ok\"\n",
            "F003",
        ),
    ] {
        let err = validate_with_profile(source, ValidationProfile::Hypervisor).unwrap_err();
        assert!(err.contains(code), "{source}: {err}");
    }
}

#[test]
fn deeply_nested_lens_and_composite_arguments_fail_without_stack_exhaustion() {
    for (open, close) in [("\"a\" |> default(", ")"), ("[{k: ", "}]")] {
        let source = format!(
            "@vars\n  answer: {}0{}\n",
            open.repeat(256),
            close.repeat(256)
        );
        assert!(parse_document(&source).unwrap_err().contains("F003"));
    }
}

#[test]
fn core_profile_rejects_interface() {
    let source = r#"
@interface WeatherAPI
  fn get(city: string) -> string
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("F801"));
    assert!(error.contains("@interface"));
}

#[test]
fn core_profile_rejects_test_block() {
    let source = r#"
@test(name="basic")
  assert: []
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("F801"));
    assert!(error.contains("@test"));
}

#[test]
fn core_profile_rejects_non_literal_vars() {
    let source = r#"
@vars
  a: "x"
  b: $a
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("F801"));
    assert!(error.contains("@vars.b"));
}

#[test]
fn core_profile_accepts_literal_vars() {
    let source = r#"
@vars
  a: "x"
  b: 42
  c: {k: "v"}
  d: [1, 2, 3]
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_ok(), "core should allow literal-only vars");
}

#[test]
fn core_profile_rejects_input_directive_in_vars() {
    let source = r#"
@vars
  q: @input(type="string")
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("F801"));
    assert!(error.contains("@vars.q"));
}

#[test]
fn core_profile_rejects_pipeline_in_vars() {
    let source = r#"
@vars
  greeting: "Hello" |> trim()
"#;

    let result = validate_with_profile(source, ValidationProfile::Core);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.contains("F801"));
    assert!(error.contains("@vars.greeting"));
}
