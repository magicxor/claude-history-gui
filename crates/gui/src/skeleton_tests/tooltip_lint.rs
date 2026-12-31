//! No tooltip and no error message of the agent forms shows command-line or
//! configuration syntax (`--flat`, `[agent] mode`): the agent options' CLI
//! help once was the tooltip text, and the CLI's errors were the forms'.
//! Checked in the sources: the literals given to `tooltip(..)`, the constants
//! with the tooltip texts, and every line of code of `deep_search/errors.rs`.

use std::path::Path;

use super::safety_lint::rust_files;

const SYNTAX: [&str; 5] = ["--", "[agent]", "[search]", "possible values", "invocation"];

/// The string literal right after each `marker`, with its line.
fn literals_after<'a>(text: &'a str, marker: &str) -> Vec<(usize, &'a str)> {
    text.match_indices(marker)
        .filter_map(|(at, _)| {
            let rest = &text[at + marker.len()..];
            let rest = rest
                .trim_start()
                .trim_start_matches("format!(")
                .trim_start();
            let literal = rest.strip_prefix('"')?;
            let line = text[..at].matches('\n').count() + 1;
            Some((line, &literal[..literal.find('"')?]))
        })
        .collect()
}

#[test]
fn tooltips_show_no_command_line_syntax() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let mut seen = 0;
    let mut violations = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read_to_string(&file).unwrap();
        let mut literals = literals_after(&text, "tooltip(");
        literals.extend(literals_after(&text, "Tooltip::new("));
        literals.extend(literals_after(&text, "TOOLTIP: &str ="));
        if rel == "deep_search/tips.rs" {
            literals.extend(literals_after(&text, ": &str ="));
        }
        seen += literals.len();
        for (line, literal) in literals {
            if SYNTAX.iter().any(|syntax| literal.contains(syntax)) {
                violations.push(format!("{rel}:{line}: {literal}"));
            }
        }
    }
    assert!(seen > 50, "found the tooltips ({seen})");
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}

#[test]
fn agent_form_errors_show_no_command_line_syntax() {
    let errors = include_str!("../deep_search/errors.rs");
    let code = errors
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"));
    let violations: Vec<&str> = code
        .filter(|line| SYNTAX.iter().any(|syntax| line.contains(syntax)))
        .collect();
    assert!(violations.is_empty(), "{}", violations.join("\n"));
}
