//! `licenses`.

mod support;

use support::{Sandbox, stdout};

#[test]
fn licenses_prints_bsd3_and_notices() {
    let output = Sandbox::new().run(&["licenses"]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert!(
        text.starts_with("BSD 3-Clause License"),
        "{}",
        &text[..80.min(text.len())]
    );
    let notices = text
        .find("third-party notices")
        .or_else(|| text.find("cargo xtask notices"));
    assert!(
        notices.is_some(),
        "the notices (or the placeholder) follow the license"
    );
}

#[test]
fn licenses_include_ui_notices_when_ui_built() {
    // The binary embeds ui/dist when it was built (else a placeholder page without notices).
    let dist = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../ui/dist/THIRD-PARTY-NOTICES-UI.txt");
    if !dist.is_file() {
        eprintln!("ui/dist not built: nothing to check");
        return;
    }
    let output = Sandbox::new().run(&["licenses"]);
    assert!(output.status.success());
    let text = stdout(&output);
    let ui = text.find("aircurtain UI third-party notices");
    assert!(ui.is_some(), "the UI notices are printed");
    assert!(text.contains("== svelte "), "svelte's license is listed");
    assert!(ui > text.find("BSD 3-Clause License"));
}
