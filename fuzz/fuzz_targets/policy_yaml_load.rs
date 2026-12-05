//! Loading a policy (YAML parse, variable expansion, compilation of every rule) must
//! never panic: any input is either a policy or a diagnostic.
#![no_main]

use std::path::Path;

use ac_engine::policy::{compiled, expand, load};
use indexmap::IndexMap;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(mut doc) = load::load_str(text, "fuzz.yaml") else {
        return;
    };
    let _ = doc.semantic();
    let overrides = IndexMap::new();
    let env = expand::ExpandEnv {
        workspace: Path::new("C:/work"),
        ctx_overrides: &overrides,
        env: &|name| (name == "TENANT").then(|| "t1".to_owned()),
    };
    let Ok(ctx) = expand::expand(&mut doc, "fuzz.yaml", &env) else {
        return;
    };
    for locked in [false, true] {
        let _ = compiled::compile(&doc, ctx.clone(), "fuzz.yaml", locked);
    }
});
