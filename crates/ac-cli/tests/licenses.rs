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
