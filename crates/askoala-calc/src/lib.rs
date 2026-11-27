//! Inline calculator and unit converter fused directly into the root search
//! via [`RootSource`]. Typing an arithmetic expression or unit/base conversion
//! immediately surfaces the answer at the top of search results; pressing Enter
//! copies it to the clipboard.

mod expr;
mod units;

use askoala_core::{
    provider::{ActionOutcome, FormOutcome},
    view::{Action, ActionKind, FormValues},
};
use askoala_launch::{RootEntry, RootSource};

const PREFIX: &str = "calc:";

#[derive(Default)]
pub struct Calculator;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Calculation {
    pub display: String,
    pub copy_value: String,
    pub subtitle: String,
    pub kind: &'static str,
}

/// Evaluates `input` as either a unit/base conversion or a math expression.
#[must_use]
pub fn calculate(input: &str) -> Option<Calculation> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if let Some(conversion) = units::convert(input) {
        return Some(Calculation {
            display: conversion.display,
            copy_value: conversion.copy_value,
            subtitle: conversion.subtitle,
            kind: conversion.kind,
        });
    }
    let (value, triggered) = expr::evaluate(input)?;
    if !triggered {
        return None;
    }
    let formatted = format_number(value);
    Some(Calculation {
        display: formatted.clone(),
        copy_value: formatted,
        subtitle: input.to_owned(),
        kind: "Calculator",
    })
}

/// Formats `value` cleanly, stripping IEEE-754 trailing dust (`0.1 + 0.2` → `0.3`).
#[must_use]
pub fn format_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let abs = value.abs();
    if !(1e-9..1e15).contains(&abs) {
        return format!("{value:.6e}");
    }
    // Round to 10 significant decimal places to eliminate binary float artifacts.
    let rounded = (value * 1e10).round() / 1e10;
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        return format!("{rounded:.0}");
    }
    let text = format!("{rounded:.10}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

impl RootSource for Calculator {
    fn prefix(&self) -> &str {
        PREFIX
    }

    fn version(&self) -> u64 {
        0
    }

    fn entries(&self) -> Vec<RootEntry> {
        Vec::new()
    }

    fn argument_entries(&self, input: &str) -> Vec<RootEntry> {
        let Some(calc) = calculate(input) else {
            return Vec::new();
        };
        vec![RootEntry {
            key: format!("{PREFIX}result"),
            name: calc.display.clone(),
            subtitle: Some(calc.subtitle.clone()),
            icon: None,
            glyph: Some("=".to_owned()),
            terms: Vec::new(),
            accessory: calc.kind.to_owned(),
            actions: vec![
                Action {
                    id: "copy".to_owned(),
                    title: "Copy Answer".to_owned(),
                    kind: ActionKind::CopyText {
                        text: calc.copy_value,
                    },
                },
                Action {
                    id: "copy-full".to_owned(),
                    title: "Copy Expression & Answer".to_owned(),
                    kind: ActionKind::CopyText {
                        text: format!("{} = {}", calc.subtitle, calc.display),
                    },
                },
            ],
        }]
    }

    fn invoke(&self, _key: &str, _action_id: &str) -> ActionOutcome {
        ActionOutcome::KeepOpen
    }

    fn submit(&self, _form_id: &str, _values: &FormValues) -> FormOutcome {
        FormOutcome::done(ActionOutcome::KeepOpen)
    }
}

#[cfg(test)]
mod tests {
    use super::calculate;

    fn ans(input: &str) -> String {
        calculate(input)
            .unwrap_or_else(|| panic!("expected result for {input:?}"))
            .display
    }

    #[test]
    fn evaluates_arithmetic_functions_and_percentages() {
        assert_eq!(ans("1 + 2 * 3"), "7");
        assert_eq!(ans("(1 + 2) * 3"), "9");
        assert_eq!(ans("0.1 + 0.2"), "0.3");
        assert_eq!(ans("2^10"), "1024");
        assert_eq!(ans("2**3**2"), "512");
        assert_eq!(ans("100 + 20%"), "120");
        assert_eq!(ans("200 - 15%"), "170");
        assert_eq!(ans("20% * 500"), "100");
        assert_eq!(ans("sqrt(144) + abs(-5)"), "17");
        assert_eq!(ans("2pi"), "6.2831853072");
        assert_eq!(ans("1,000 * 12"), "12000");
        assert_eq!(ans("0xff"), "255");
        assert_eq!(ans("0b1010 + 5"), "15");
    }

    #[test]
    fn ignores_plain_app_queries_and_bare_numbers() {
        assert!(calculate("firefox").is_none());
        assert!(calculate("e").is_none());
        assert!(calculate("42").is_none());
        assert!(calculate("1 / 0").is_none());
    }

    #[test]
    fn converts_units_and_bases() {
        assert_eq!(ans("10 km to m"), "10000 m");
        assert_eq!(ans("100 c to f"), "212 °F");
        assert_eq!(ans("32°F to °C"), "0 °C");
        assert_eq!(ans("1 gb to mb"), "1024 MB");
        assert_eq!(ans("1 gib to mib"), "1024 MiB");
        assert_eq!(ans("1 平方米转平方毫米"), "1000000 mm²");
        assert_eq!(ans("1 m2 to cm2"), "10000 cm²");
        assert_eq!(ans("1 立方米转立方厘米"), "1000000 cm³");
        assert_eq!(ans("1 立方米转立方毫米"), "1000000000 mm³");
        assert_eq!(ans("1 m3 to l"), "1000 L");
        assert_eq!(ans("2 kg to 斤"), "4 斤");
        assert_eq!(ans("10公里转米"), "10000 m");
        assert_eq!(ans("(1 + 1) h to min"), "120 min");
        assert_eq!(ans("255 to hex"), "0xff");
        assert_eq!(ans("0xff to dec"), "255");
        assert_eq!(ans("10 to bin"), "0b1010");
        // Mismatched categories are rejected.
        assert!(calculate("10 km to kg").is_none());
    }
}
