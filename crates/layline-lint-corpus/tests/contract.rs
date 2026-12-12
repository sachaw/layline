//! The corpus is compiled under the contract `layline-codegen` ships, and silences none of it.

use layline_codegen::emit::LINT_CONTRACT;

#[test]
fn the_manifest_sets_the_lints_of_the_contract() {
    let manifest = include_str!("../Cargo.toml");
    let lints = manifest
        .split_once("[lints.rust]")
        .map(|(_, tables)| format!("[rust]{}", tables.replace("[lints.clippy]", "[clippy]")));
    assert_eq!(lints.as_deref().map(str::trim), Some(LINT_CONTRACT.trim()));
}

#[test]
fn no_generated_module_silences_a_lint() -> Result<(), layline_codegen::Error> {
    for (name, source) in layline_lint_corpus_models::sources()? {
        for silencer in ["#[allow", "#![allow", "#[expect", "#![expect"] {
            assert!(!source.contains(silencer), "`{name}` holds `{silencer}`");
        }
    }
    Ok(())
}
