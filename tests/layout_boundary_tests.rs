//! SPEC-09: verify the layout against byte boundaries, not an estimated token count.
use fct_ast::ValueNode;
use fct_engine::{Section, TokenBoxModel, Tokenizer};
use fct_std::LensRegistry;

#[test]
fn flexible_utf8_prefixes_respect_the_retained_minimum_and_never_overflow() {
    let registry = LensRegistry::new();
    let tokenizer = Tokenizer::new().unwrap();
    for text in ["", "abc", "\u{e9}", "a\u{20ac}b", "\u{10348}\u{e9}c"] {
        for min in 0..=text.len() + 1 {
            for available in 0..=text.len() + 1 {
                let fixed = Section::from_content(
                    "system#1".into(),
                    ValueNode::String("ok".into()),
                    &tokenizer,
                )
                .with_limits(0, 0.0, 0.0);
                let flexible = Section::from_content(
                    "user#1".into(),
                    ValueNode::String(text.into()),
                    &tokenizer,
                )
                .with_limits(min, 0.0, 1.0);
                let layout = TokenBoxModel::new(2 + available)
                    .allocate(vec![fixed, flexible], &registry)
                    .unwrap();
                let case = format!("text={text:?} min={min} available={available}");
                assert_eq!(layout.overflow, 0, "{case}");
                assert!(layout.total_size <= layout.budget, "{case}");
                assert!(!layout.sections[0].was_dropped);
                assert_eq!(
                    layout.sections[0].section.content,
                    ValueNode::String("ok".into())
                );
                let section = &layout.sections[1];
                let expected = (min.min(text.len())..=available)
                    .rev()
                    .find_map(|end| text.get(..end));
                assert_eq!(section.was_dropped, expected.is_none(), "{case}");
                assert_eq!(section.final_size, expected.map_or(0, str::len), "{case}");
                assert_eq!(layout.total_size, 2 + section.final_size);
                if let Some(prefix) = expected {
                    assert_eq!(
                        section.section.content,
                        ValueNode::String(prefix.into()),
                        "{case}"
                    );
                }
            }
        }
    }
}

#[test]
fn default_sections_are_critical_and_use_normalized_bytes_not_tokens() {
    let registry = LensRegistry::new();
    let text = "e\u{301}\r\n\u{20ac}";
    let units = "\u{e9}\n\u{20ac}".len();
    for encoding in ["first", "second"] {
        let tokenizer = Tokenizer::with_encoding(encoding).unwrap();
        assert_ne!(tokenizer.count_tokens(text), units);
        let content = ValueNode::String(text.into());
        for section in [
            Section::from_content("user#1".into(), content.clone(), &tokenizer),
            Section::new("user#1".into(), content.clone(), units),
        ] {
            assert_eq!(section.current_size, units);
            assert!(section.is_critical);
            let accepted =
                TokenBoxModel::with_tokenizer(units, Tokenizer::with_encoding(encoding).unwrap())
                    .allocate(vec![section.clone()], &registry)
                    .unwrap();
            assert_eq!(accepted.total_size, units);
            assert_eq!(accepted.sections[0].section.content, content);
            let err = TokenBoxModel::with_tokenizer(
                units - 1,
                Tokenizer::with_encoding(encoding).unwrap(),
            )
            .allocate(vec![section], &registry)
            .unwrap_err();
            assert!(err.to_string().contains("F901"), "{err}");
        }
    }
}

#[test]
fn infeasible_prefix_only_costs_a_whole_section_if_the_budget_still_overflows() {
    let registry = LensRegistry::new();
    let model = TokenBoxModel::new(3);
    let make = |name: &str, text: &str, min, priority| {
        Section::from_content(
            name.into(),
            ValueNode::String(text.into()),
            model.tokenizer(),
        )
        .with_limits(min, 0.0, 1.0)
        .with_priority(priority)
    };
    let low = make("low", "\u{e9}", 1, 1);
    let high = make("high", "ab", 0, 2);
    let fit = model.allocate(vec![low.clone(), high], &registry).unwrap();
    assert_eq!(fit.total_size, 3);
    assert!(!fit.sections[0].was_dropped);
    assert_eq!(
        fit.sections[1].section.content,
        ValueNode::String("a".into())
    );

    let high = make("high", "\u{e9}", 1, 2);
    let tight = model.allocate(vec![high, low], &registry).unwrap();
    assert_eq!(tight.total_size, 2);
    assert_eq!(tight.overflow, 0);
    assert!(!tight.sections[0].was_dropped);
    assert!(tight.sections[1].was_dropped);

    let first = make("first", "\u{e9}", 1, 1);
    let mut second = make("second", "\u{e9}", 1, 1);
    let tight = model
        .allocate(vec![first.clone(), second.clone()], &registry)
        .unwrap();
    assert!(tight.sections[0].was_dropped);
    assert!(!tight.sections[1].was_dropped);
    second.shrink = 2.0;
    let tight = model
        .allocate(vec![first.clone(), second.clone()], &registry)
        .unwrap();
    assert!(!tight.sections[0].was_dropped);
    assert!(tight.sections[1].was_dropped);
    second.shrink = 0.0;
    let tight = model.allocate(vec![second, first], &registry).unwrap();
    assert!(tight.sections[0].section.is_critical);
    assert!(!tight.sections[0].was_dropped);
    assert!(tight.sections[1].was_dropped);
}
