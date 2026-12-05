// Copyright 2026 Eduardo J. Barrios
// SPDX-License-Identifier: Apache-2.0

use semauri::{run_cli, Compiler};
use std::fs;

const SOURCE: &str = include_str!("../examples/ai_provider_text.suri");

#[test]
fn real_provider_examples_compile_without_secrets_and_keep_effects() {
    let compiler = Compiler::new();
    for name in ["openai/gpt-4o-mini", "anthropic/claude-sonnet-4-6",
        "gemini/gemini-2.5-flash", "ollama/llama3.2"] {
        let source = SOURCE.replace("ollama/llama3.2", name);
        compiler.hir(&source).unwrap();
        let effects = compiler.effect_analysis(&source).unwrap().effects();
        for effect in ["model_load", "network", "model_inference"] {
            assert!(effects.contains(&effect.to_string()), "{name}: {effects:?}");
        }
    }
}

#[test]
fn provider_network_effect_cannot_be_bypassed() {
    let path = std::env::temp_dir().join(format!("semauri-provider-denied-{}.suri", std::process::id()));
    fs::write(&path, SOURCE).unwrap();
    let result = run_cli(&["run".into(), path.to_string_lossy().into_owned(),
        "--allow".into(), "model_load".into(), "--allow".into(), "model_inference".into()]);
    fs::remove_file(path).unwrap();
    assert_eq!(result.status, 65, "{}", result.stderr);
    assert!(result.stderr.contains("network"), "{}", result.stderr);
}
