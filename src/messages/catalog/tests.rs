use std::assert_matches;
use templates::Problem;

use super::*;

impl Messages<'static> {
    pub(crate) fn sample() -> Self {
        Self::embedded("test")
    }
}

#[test]
fn every_message_renders_with_its_declared_arguments() {
    let catalog = compile(YAML).expect("embedded game messages");
    for &(name, names) in MESSAGES {
        let values: Vec<_> = names
            .iter()
            .map(|name| format!("값-{name}{{nickname}}"))
            .collect();
        let args: Vec<_> = names
            .iter()
            .copied()
            .zip(values.iter().map(String::as_str))
            .collect();
        let params: Vec<templates::LegacyParam<'_>> = names
            .iter()
            .zip(&values)
            .map(|(&name, value)| (name, value as &dyn std::fmt::Display))
            .collect();
        let text = Messages::sample().render(name, &args).unwrap();
        let entry = catalog
            .bundle()
            .entries
            .iter()
            .find(|entry| entry.key.name == name)
            .unwrap();
        let expected = templates::fill_legacy(&entry.body, &params);
        assert_eq!(text, expected, "{name}");
    }
}

#[test]
fn rejects_bad_placeholders_and_catalog_drift_before_rendering() {
    for (source, replacement, problem) in [
        (
            "{nickname}님 「{guess}」",
            "{nickname}님 「{Guess}」",
            Problem::Unknown("Guess".into()),
        ),
        (
            "{nickname}님 「{guess}」",
            "{nickname}님",
            Problem::Omitted("guess".into()),
        ),
        (
            "{nickname}님 「{guess}」",
            "{nickname}님 「{guess」",
            Problem::Syntax,
        ),
        ("    wrong_guess:", "    renamed:", Problem::UnknownKey),
    ] {
        let edited = YAML.replacen(source, replacement, 1);
        let Err(Error::Template(templates::Error::Template {
            problem: actual, ..
        })) = compile(&edited)
        else {
            panic!("expected a template error for {replacement}");
        };
        assert_eq!(
            std::mem::discriminant(&actual),
            std::mem::discriminant(&problem)
        );
    }
}

#[test]
fn malformed_trees_cannot_shadow_a_message() {
    for yaml in [
        "toon: {a: 1}",
        "toon: {a: [b]}",
        "toon: {a: x, a: y}",
        "toon: {a.b: x, a: {b: y}}",
        "toon: {a: {}}",
        "toon: {a: x}\nextra: y",
    ] {
        assert_matches!(
            compile(yaml),
            Err(Error::Yaml(_) | Error::Entry(_)),
            "{yaml}"
        );
    }
}

#[test]
fn embedded_values_and_long_webhook_names_are_not_reparsed_or_cut_off() {
    let name = "가".repeat(350_000);
    let text = Messages::sample()
        .render(
            "answer.wrong_guess",
            &[("nickname", &name), ("guess", "{nickname}")],
        )
        .unwrap();
    assert_eq!(text, format!("{name}님 「{{nickname}}」는 정답이 아닙니다"));
}
