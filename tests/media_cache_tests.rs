//! Appendix C: a Pure lookup must satisfy the same media contract as the Exec fill.
use fct_ast::{ScalarValue, ValueNode};
use fct_engine::{EngineError, ExecutionContext, ExecutionMode, RDagEngine};

const PREVIEW: &str = "2.2.0-alpha.11";
const PROFILE: &str = "local.default.v1";
const JPEG: &str = "image(format=jpeg, max_dim=128)";
const WAV: &str = "audio(format=wav, max_duration=128)";

fn asset(kind: &str, digit: &str) -> ValueNode {
    let s = |value: &str| ValueNode::String(value.into());
    let i = |n| ValueNode::Scalar(ScalarValue::Int(n));
    let (format, shape) = match kind {
        "image" => (
            "jpeg",
            ValueNode::Map([("width".into(), i(64)), ("height".into(), i(48))].into()),
        ),
        "audio" => ("wav", ValueNode::Map([("duration".into(), i(64))].into())),
        _ => unreachable!(),
    };
    ValueNode::Map(
        [
            ("kind".into(), s(kind)),
            ("format".into(), s(format)),
            (
                "digest".into(),
                ValueNode::Map(
                    [
                        ("algo".into(), s("sha256")),
                        ("value".into(), s(&digit.repeat(64))),
                    ]
                    .into(),
                ),
            ),
            ("shape".into(), shape),
        ]
        .into(),
    )
}

fn graph(edition: &str, declarations: &str, args: &str) -> RDagEngine {
    let name = if edition == PREVIEW {
        "x.fct.llm_call"
    } else {
        "llm_call"
    };
    let source = format!(
        r#"@meta
  facet_version: "{edition}"
{declarations}
  answer: "hello" |> {name}("fixture", {args})
@policy
  allow: [{{op: "lens_call", name: "{name}", effect: "external"}}]
@user
  content: $answer
"#
    );
    let doc = fct_parser::parse_document(&source).unwrap();
    fct_validator::validate_document(&doc).unwrap();
    let mut engine = RDagEngine::new();
    engine.build(&doc).unwrap();
    engine.validate().unwrap();
    engine
}

fn run(
    engine: &RDagEngine,
    inputs: &[(&str, ValueNode)],
    profile: &str,
    fill: Option<&ExecutionContext>,
) -> Result<ExecutionContext, EngineError> {
    let mode = if fill.is_some() {
        ExecutionMode::Pure
    } else {
        ExecutionMode::Exec
    };
    let mut ctx = ExecutionContext::new_with_mode(1000, mode);
    ctx.host_profile_id = profile.into();
    for (name, value) in inputs {
        ctx.set_input((*name).into(), value.clone());
    }
    if let Some(fill) = fill {
        ctx.lens_cache = fill.lens_cache.clone();
    }
    let outcome = engine.execute(&mut ctx);
    if let Some(fill) = fill {
        assert_eq!(fill.lens_cache, ctx.lens_cache);
        assert!(ctx.guard_decisions.is_empty());
        if outcome.is_ok() {
            assert_eq!(fill.variables["answer"], ctx.variables["answer"]);
        }
    } else if outcome.is_ok() {
        assert_eq!(ctx.lens_cache.len(), 1);
        assert_eq!(ctx.guard_decisions.len(), 1);
        assert_eq!(ctx.guard_decisions[0].decision, "allowed");
    }
    outcome.map(|_| ctx)
}

fn input(edition: &str, ty: &str, arg: &str) -> RDagEngine {
    graph(
        edition,
        &format!("@vars\n  media: @input(type=\"{ty}\")"),
        arg,
    )
}

fn check_limits(kind: &str, ty: &str, equivalent: &str, arg: &str) {
    let inputs = [("media", asset(kind, "a"))];
    for edition in [PREVIEW, "2.2.0-alpha.10", "2.1.3"] {
        let first = run(&input(edition, ty, arg), &inputs, PROFILE, None).unwrap();
        run(
            &input(edition, equivalent, arg),
            &inputs,
            PROFILE,
            Some(&first),
        )
        .unwrap();
        let changed = input(edition, &ty.replace("128", "256"), arg);
        assert!(
            matches!(
                run(&changed, &inputs, PROFILE, Some(&first)),
                Err(EngineError::PureCacheMiss { .. })
            ),
            "{edition} reused {ty} after a limit change"
        );
        let second = run(&changed, &inputs, PROFILE, None).unwrap();
        assert_eq!(
            first.guard_decisions[0].input_hash,
            second.guard_decisions[0].input_hash
        );
        assert!(matches!(
            run(
                &input(edition, &ty.replace("128", "32"), arg),
                &inputs,
                PROFILE,
                Some(&first)
            ),
            Err(EngineError::InputValidationFailed { .. })
        ));
    }
}

#[test]
fn jpeg_cache_tracks_declared_dimensions() {
    check_limits(
        "image",
        JPEG,
        "image(max_dim=128,format=jpeg)",
        "picture=$media",
    );
}

#[test]
fn wav_cache_tracks_declared_duration() {
    check_limits(
        "audio",
        WAV,
        "audio(max_duration=128.0,format=wav)",
        "recording=$media",
    );
}

#[test]
fn semantic_digest_and_host_profile_partition_reused_media() {
    for (kind, ty) in [("image", JPEG), ("audio", WAV)] {
        let g = input(PREVIEW, ty, "items=[{asset: $media}]");
        let inputs = [("media", asset(kind, "a"))];
        let first = run(&g, &inputs, PROFILE, None).unwrap();
        run(&g, &inputs, PROFILE, Some(&first)).unwrap();
        for (digit, profile) in [("b", PROFILE), ("a", "local.default.v2")] {
            let other = [("media", asset(kind, digit))];
            assert!(matches!(
                run(&g, &other, profile, Some(&first)),
                Err(EngineError::PureCacheMiss { .. })
            ));
            let second = run(&g, &other, profile, None).unwrap();
            assert_ne!(
                first.guard_decisions[0].input_hash,
                second.guard_decisions[0].input_hash
            );
        }
    }
}

#[test]
fn appendix_c_and_f3_match_independent_rfc_0006_media_vectors() {
    for (kind, ty, arg, event, key) in [
        (
            "image",
            JPEG,
            "picture=$media",
            "0518b83f8ec2edec82bcd1d62e8e05bbfe9dcea9f64fa00fcc0e09f394832df1",
            "b377947277764ecaf7dd4b2cab317fac3f735e690f6ef08cd0e876a67017936c",
        ),
        (
            "audio",
            WAV,
            "recording=$media",
            "fe75e72c3da2fed5dfc7089015f998f7f0a6a80918fa615292215afde8884d8e",
            "4db725711df9aa38b5ecc0920c62985581046ec01c2905021f4ce8b6851eb91a",
        ),
    ] {
        let g = input(PREVIEW, ty, arg);
        let inputs = [("media", asset(kind, "a"))];
        let mut fill = run(&g, &inputs, PROFILE, None).unwrap();
        assert_eq!(
            fill.guard_decisions[0].input_hash,
            format!("sha256:{event}")
        );
        assert!(fill.lens_cache.contains_key(key));
        let result = fill.lens_cache.remove(key).unwrap();
        fill.lens_cache.insert(event.into(), result);
        assert!(matches!(
            run(&g, &inputs, PROFILE, Some(&fill)),
            Err(EngineError::PureCacheMiss { .. })
        ));
    }
}

#[test]
fn identical_assets_keep_distinct_constraints_by_argument_path() {
    let inputs = [("one", asset("image", "a")), ("two", asset("image", "a"))];
    let make = |other: u32, arg: &str| {
        graph(PREVIEW,&format!("@vars\n  one: @input(type=\"{JPEG}\")\n  two: @input(type=\"image(max_dim={other})\")\n  record: {{left: $one, right: $two}}\n  alias: $record.left"),arg)
    };
    let arg = "pictures=[{photo: $alias}, {photo: $record.right}]";
    let fill = run(&make(256, arg), &inputs, PROFILE, None).unwrap();
    run(
        &make(256, "pictures=[{photo: $one}, {photo: $two}]"),
        &inputs,
        PROFILE,
        Some(&fill),
    )
    .unwrap();
    for changed in [
        make(512, arg),
        make(256, "pictures=[{photo: $two}, {photo: $one}]"),
    ] {
        assert!(matches!(
            run(&changed, &inputs, PROFILE, Some(&fill)),
            Err(EngineError::PureCacheMiss { .. })
        ));
    }
    let selected = run(&make(256, "photo=$alias"), &inputs, PROFILE, None).unwrap();
    run(&make(512, "photo=$one"), &inputs, PROFILE, Some(&selected)).unwrap();
}

#[test]
fn nested_struct_map_list_and_nullable_inputs_bind_only_selected_media() {
    let make = |limit: u32, unused: u32| {
        input(PREVIEW,&format!("struct {{ clips: map<string,list<audio(max_duration={limit}) | null>>, photo: image(max_dim={unused}) }}"),"data=$media.clips")
    };
    let clips = ValueNode::Map(
        [(
            "a/b~c".into(),
            ValueNode::List(vec![
                asset("audio", "a"),
                ValueNode::Scalar(ScalarValue::Null),
            ]),
        )]
        .into(),
    );
    let inputs = [(
        "media",
        ValueNode::Map(
            [
                ("clips".into(), clips),
                ("photo".into(), asset("image", "a")),
            ]
            .into(),
        ),
    )];
    let fill = run(&make(128, 128), &inputs, PROFILE, None).unwrap();
    run(&make(128, 256), &inputs, PROFILE, Some(&fill)).unwrap();
    assert!(matches!(
        run(&make(256, 128), &inputs, PROFILE, Some(&fill)),
        Err(EngineError::PureCacheMiss { .. })
    ));
}

#[test]
fn var_types_and_lens_arguments_retain_constraints_after_wrapping() {
    let make = |ty: &str, arg: &str| {
        graph(
            PREVIEW,
            &format!(
                r#"@var_types
  photo: "{ty}"
@vars
  photo: {{kind: "image", format: "jpeg", shape: {{width: 64, height: 48}}, digest: {{algo: "sha256", value: "{}"}}}}"#,
                "a".repeat(64)
            ),
            arg,
        )
    };
    for arg in ["$photo", "picture=$photo |> ensure_list()"] {
        let fill = run(&make(JPEG, arg), &[], PROFILE, None).unwrap();
        assert!(
            matches!(
                run(&make("image(max_dim=256)", arg), &[], PROFILE, Some(&fill)),
                Err(EngineError::PureCacheMiss { .. })
            ),
            "{arg}"
        );
    }
}

#[test]
fn typed_media_without_semantic_digest_cannot_fill_or_hit_a_cache() {
    for (kind, ty) in [("image", JPEG), ("audio", WAV)] {
        let mut value = asset(kind, "a");
        let ValueNode::Map(ref mut obj) = value else {
            unreachable!()
        };
        obj.insert("digest".into(), ValueNode::Scalar(ScalarValue::Null));
        for mode in [ExecutionMode::Exec, ExecutionMode::Pure] {
            let mut ctx = ExecutionContext::new_with_mode(1000, mode);
            ctx.set_input("media".into(), value.clone());
            assert!(matches!(
                input(PREVIEW, ty, "item=$media").execute(&mut ctx),
                Err(EngineError::ConstraintViolation { .. })
            ));
            assert!(ctx.lens_cache.is_empty());
            assert!(!ctx.variables.contains_key("answer"));
        }
    }
}

#[test]
fn media_limits_do_not_wrap_or_accept_nonfinite_numbers() {
    for (kind, ty, field, bad) in [
        ("image", JPEG, "width", ScalarValue::Int(4294967360)),
        ("image", JPEG, "height", ScalarValue::Int(4294967360)),
        ("audio", WAV, "duration", ScalarValue::Float(f64::NAN)),
    ] {
        let mut value = asset(kind, "a");
        let ValueNode::Map(ref mut obj) = value else {
            unreachable!()
        };
        obj.insert(
            "shape".into(),
            ValueNode::Map(
                [
                    ("width".into(), ValueNode::Scalar(ScalarValue::Int(64))),
                    ("height".into(), ValueNode::Scalar(ScalarValue::Int(48))),
                    (field.into(), ValueNode::Scalar(bad)),
                ]
                .into(),
            ),
        );
        let mut ctx = ExecutionContext::new_with_mode(1000, ExecutionMode::Exec);
        ctx.set_input("media".into(), value);
        assert!(
            matches!(
                input(PREVIEW, ty, "item=$media").execute(&mut ctx),
                Err(EngineError::InputValidationFailed { .. })
            ),
            "{field}"
        );
        assert!(ctx.guard_decisions.is_empty());
    }
    let doc =
        fct_parser::parse_document("@vars\n  clip: @input(type=\"audio(max_duration=1e999)\")\n")
            .unwrap();
    assert!(fct_validator::validate_document(&doc)
        .unwrap_err()
        .to_string()
        .contains("F452"));
}

#[test]
fn structural_lenses_preserve_only_returned_media_constraints() {
    let inputs = [("media", asset("image", "a"))];
    for arg in [
        "item=null |> default($media)",
        "item={photo: $media} |> values()",
        "item=[{photo: $media}] |> map(field=\"photo\")",
        "item=[null, $media] |> x.fct.filter(\"non_null\")",
        "item=[{label: \"b\", photo: $media}, {label: \"a\"}] |> sort_by(\"label\")",
    ] {
        let fill = run(&input(PREVIEW, JPEG, arg), &inputs, PROFILE, None).unwrap();
        assert!(
            matches!(
                run(
                    &input(PREVIEW, "image(max_dim=256)", arg),
                    &inputs,
                    PROFILE,
                    Some(&fill)
                ),
                Err(EngineError::PureCacheMiss { .. })
            ),
            "{arg}"
        );
    }
    let arg = "item=\"fixed\" |> default($media)";
    let fill = run(&input(PREVIEW, JPEG, arg), &inputs, PROFILE, None).unwrap();
    run(
        &input(PREVIEW, "image(max_dim=256)", arg),
        &inputs,
        PROFILE,
        Some(&fill),
    )
    .unwrap();
}

#[test]
fn typed_embedding_is_not_an_untyped_list_cache_entry() {
    let values = ValueNode::List(vec![ValueNode::Scalar(ScalarValue::Int(42))]);
    let inputs = [("media", values)];
    let fill = run(
        &input(PREVIEW, "embedding<size=1>", "vector=$media"),
        &inputs,
        PROFILE,
        None,
    )
    .unwrap();
    assert!(matches!(
        run(
            &input(PREVIEW, "list<int>", "vector=$media"),
            &inputs,
            PROFILE,
            Some(&fill)
        ),
        Err(EngineError::PureCacheMiss { .. })
    ));
}

#[test]
fn bounded_media_input_keeps_cache_metadata_out_of_handler_and_gas() {
    use fct_std::{Lens, LensContext, LensResult, LensSignature, TrustLevel};
    use std::{
        collections::HashMap,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };
    struct Read(Arc<AtomicUsize>);
    impl Lens for Read {
        fn signature(&self) -> LensSignature {
            LensSignature {
                name: "x.test.read".into(),
                input_type: "image(format=jpeg)".into(),
                output_type: "string".into(),
                trust_level: TrustLevel::Bounded,
                deterministic: true,
            }
        }
        fn effect_class(&self) -> Option<&'static str> {
            Some("read")
        }
        fn gas_cost(
            &self,
            input: &ValueNode,
            args: &[ValueNode],
            named: &HashMap<String, ValueNode>,
        ) -> usize {
            assert_eq!(*input, asset("image", "a"));
            assert!(args.is_empty() && named.is_empty());
            1
        }
        fn execute(
            &self,
            input: ValueNode,
            args: Vec<ValueNode>,
            named: HashMap<String, ValueNode>,
            _: &LensContext,
        ) -> LensResult<ValueNode> {
            assert_eq!(input, asset("image", "a"));
            assert!(args.is_empty() && named.is_empty());
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(ValueNode::String("done".into()))
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut cache = HashMap::new();
    for (mode, limit) in [
        (ExecutionMode::Exec, 128),
        (ExecutionMode::Pure, 128),
        (ExecutionMode::Pure, 256),
    ] {
        let source=format!("@vars\n  answer: @input(type=\"image(max_dim={limit})\") |> x.test.read()\n@policy\n  allow: [{{op: \"lens_call\", name: \"x.test.read\", effect: \"read\"}}]\n");
        let doc = fct_parser::parse_document(&source).unwrap();
        let mut graph = RDagEngine::new();
        graph.build(&doc).unwrap();
        let mut ctx = ExecutionContext::new_with_mode(1000, mode);
        ctx.lens_registry
            .register(Box::new(Read(calls.clone())))
            .unwrap();
        ctx.set_input("answer".into(), asset("image", "a"));
        ctx.lens_cache = cache;
        let result = graph.execute(&mut ctx);
        if limit == 128 {
            result.unwrap();
            assert_eq!(ctx.variables["answer"], ValueNode::String("done".into()));
        } else {
            assert!(matches!(result, Err(EngineError::PureCacheMiss { .. })));
        }
        cache = ctx.lens_cache;
        assert_eq!(cache.len(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn versioned_asset_profiles_bind_cache_request_and_guard() {
    use fct_engine::{
        render::{RenderContext, Renderer},
        Section, TokenBoxModel,
    };
    let doc = fct_parser::parse_document(
        "@meta\n  facet_version: \"2.2.0-alpha.11\"\n@user\n  content: \"fixture\"\n",
    )
    .unwrap();
    let engine = input(PREVIEW, JPEG, "picture=$media");
    let render = |profile: &str, digit: &str| {
        let file = asset("image", digit);
        let ctx = run(&engine, &[("media", file.clone())], profile, None).unwrap();
        let content = ValueNode::List(vec![ValueNode::Map(
            [
                ("type".into(), ValueNode::String("image".into())),
                ("asset".into(), file),
            ]
            .into(),
        )]);
        let allocation = TokenBoxModel::new(4096)
            .allocate(
                vec![Section::new("user#1".into(), content, 128)],
                &ctx.lens_registry,
            )
            .unwrap();
        let trace = Renderer::new()
            .render_with_trace(
                &doc,
                &allocation,
                RenderContext {
                    host_profile_id: Some(ctx.host_profile_id.clone()),
                    ..Default::default()
                },
            )
            .unwrap();
        let payload = serde_json::to_value(trace.payload).unwrap();
        assert_eq!(payload["metadata"]["host_profile_id"], profile);
        assert_eq!(
            payload["messages"][0]["content"][0]["asset"]["digest"]["value"],
            digit.repeat(64)
        );
        assert!(!payload.to_string().contains("x.fct.media/1"));
        (
            ctx.lens_cache,
            ctx.guard_decisions[0].input_hash.clone(),
            trace.guard_decisions[0].input_hash.clone(),
        )
    };
    // A host changing normalization must rotate its ID even for a file
    // whose digest happens to coincide across both pipelines.
    let first = render("fixture.normalizer.v1", "a");
    assert_eq!(first, render("fixture.normalizer.v1", "a"));
    for digest in ["a", "b"] {
        let migrated = render("fixture.normalizer.v2", digest);
        assert_ne!(first.0, migrated.0);
        assert_ne!(first.1, migrated.1);
        assert_ne!(first.2, migrated.2);
    }
}
