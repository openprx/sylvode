use super::profile::{AGY, CLAUDE, CODEX, GENERIC, McpProbe, OPENCODE, PRX, profile};

#[test]
fn a_profile_is_found_by_its_name() {
    assert_eq!(profile("claude").map(|p| p.name), Some("claude"));
    assert_eq!(profile("codex").map(|p| p.name), Some("codex"));
    assert_eq!(profile("opencode").map(|p| p.name), Some("opencode"));
    assert_eq!(profile("agy").map(|p| p.name), Some("agy"));
    assert_eq!(profile("prx").map(|p| p.name), Some("prx"));
    assert_eq!(profile("gemini").map(|p| p.name), Some(GENERIC.name));
    assert_eq!(profile("pi").map(|p| p.name), Some(GENERIC.name));
    assert!(profile("").is_none() && profile("Claude").is_none() && profile("bad-cli").is_none());
    for name in [
        "claude",
        "codex",
        "opencode",
        "agy",
        "prx",
        "gemini",
        "grok",
        "qwen",
        "kimi",
        "muse",
        "vibe",
        "mimo",
        "kiro",
        "trae",
        "rovodev",
        "openclaude",
        "pi",
    ] {
        assert!(profile(name).is_some_and(|p| p.tmux), "{name} supports tmux");
    }
}

#[test]
fn the_glyphs_and_markers_are_the_verified_ones() {
    assert_eq!(CLAUDE.prompt_glyphs, ['>', '\u{276f}']);
    assert_eq!(CODEX.prompt_glyphs, ['\u{203a}']);
    assert_eq!(OPENCODE.prompt_glyphs, ['>', '\u{276f}', '\u{203a}']);
    assert_eq!(AGY.prompt_glyphs, ['>', '\u{276f}', '\u{203a}']);
    assert_eq!(AGY.mcp_probe, Some(McpProbe::AgyMcpList));
    assert_eq!(PRX.name, "prx");
    assert!(PRX.tmux);
    assert_eq!(PRX.prompt_glyphs, ['\u{203a}', '>', '\u{276f}']);
    assert!(PRX.options_use_prompt_glyph);
    assert_eq!(PRX.footer_bypass, Some("完全自主"));
    assert_eq!(PRX.mcp_probe, None);
    assert!(CLAUDE.has_pasted_marker("[Sylvode task] id=1"));
    assert!(!CLAUDE.has_pasted_marker("[Pasted Content 1663 chars]"));
    assert!(CODEX.has_pasted_marker("[Sylvode task] id=1"));
    assert!(CODEX.has_pasted_marker("[Pasted Content 1663 chars]"));
    assert!(!CODEX.has_pasted_marker("run tests") && !CODEX.has_pasted_marker(""));
    assert!(OPENCODE.has_pasted_marker("[Sylvode task] id=1"));
    assert!(OPENCODE.has_pasted_marker("[Pasted text]"));
    assert!(AGY.has_pasted_marker("[Sylvode task] id=1"));
    assert!(AGY.has_pasted_marker("[Pasted text]"));
    assert!(PRX.has_pasted_marker("[Sylvode task] id=1"));
    assert!(PRX.has_pasted_marker("[Pasted text]"));
    assert!(!PRX.has_pasted_marker("run tests") && !PRX.has_pasted_marker(""));
}
