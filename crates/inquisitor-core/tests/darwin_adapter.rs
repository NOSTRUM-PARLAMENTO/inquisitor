use darwin_core::genome_v2::GenomeAdapter;
use darwin_core::guard::check_adapter;
use darwin_core::Code;
use inquisitor_core::darwin_adapter::{InquisitorAdapter, INQUISITOR_CONFIG};
use serde_json::{json, Value};

fn sample_profile() -> Value {
    json!({
        "protectedBranches": ["main", "master"],
        "githubAccount": "dakuar",
        "allowedEmails": ["me@dakuar.com"],
        "pushRemote": "origin",
        "requireHumanMerge": true,
        "seats": {
            "planner": { "harness": "claude", "model": "Opus 5.5", "family": "Anthropic" },
            "validator": { "harness": "antigravity", "model": "Gemini 4 Neon", "family": "Google" }
        },
        "policies": [
            {
                "name": "batchCommit",
                "origin": "plugin",
                "roles": ["planner", "validator"],
                "defaults": ["planner"]
            },
            {
                "name": "autoCacheTests",
                "origin": "plugin",
                "roles": ["validator"],
                "defaults": ["validator"]
            }
        ]
    })
}

#[test]
fn d13_04_inquisitor_adapter_read_express_validate_and_allowlist() {
    let adapter = InquisitorAdapter;
    let base = sample_profile();
    let (mut genome, _niche) = adapter.read(&base).unwrap();
    let h0 = genome.hash();
    assert_eq!(h0.len(), 64);
    assert!(adapter.validate(&genome, &base));

    // Toggle a mutable policy default and verify expression + guard pass.
    genome
        .expr
        .get_mut("batchCommit")
        .unwrap()
        .insert("validator".to_string());
    assert_ne!(genome.hash(), h0);
    assert!(adapter.validate(&genome, &base));

    let expressed = adapter.express(&genome, &base).unwrap();
    let breaches = check_adapter(
        &adapter,
        &[INQUISITOR_CONFIG.to_string()],
        &base,
        &expressed,
    );
    assert!(breaches.is_empty(), "esperaba 0 breaches: {breaches:?}");
}

#[test]
fn d13_04_inquisitor_adapter_blocks_immutable_paths_and_security_keys() {
    let adapter = InquisitorAdapter;
    let base = sample_profile();

    // Immutable path and non-allowlisted path must fail with Code::Immutable / Code::Allow.
    let path_breaches = check_adapter(
        &adapter,
        &[
            "crates/inquisitor-core/src/repo.rs".into(),
            ".parlamento/rules.wasm".into(),
            "README.md".into(),
        ],
        &base,
        &base,
    );
    let codes: Vec<Code> = path_breaches.iter().map(|b| b.e).collect();
    assert_eq!(codes, vec![Code::Immutable, Code::Immutable, Code::Allow]);

    // Mutating protectedBranches or githubAccount must fail with Code::Slot("frame").
    let mut tampered = base.clone();
    tampered["protectedBranches"] = json!([]);
    tampered["githubAccount"] = json!("attacker");
    let frame_breaches = check_adapter(
        &adapter,
        &[INQUISITOR_CONFIG.to_string()],
        &base,
        &tampered,
    );
    assert!(
        frame_breaches
            .iter()
            .any(|b| b.e == Code::Slot && b.at == "frame"),
        "esperaba E_SLOT en frame: {frame_breaches:?}"
    );

    // Secret leak in a seat slot must fail with Code::Leak.
    let mut leaky = base.clone();
    leaky["seats"]["planner"]["model"] = json!(format!("{}{}", "ghp_", "abcdef1234567890abcdef1234567890abcd"));
    let leak_breaches = check_adapter(&adapter, &[INQUISITOR_CONFIG.to_string()], &base, &leaky);
    assert!(
        leak_breaches.iter().any(|b| b.e == Code::Leak),
        "esperaba E_LEAK: {leak_breaches:?}"
    );
}

#[test]
fn inq_01_core_inquisitor_json_loads_with_agent_config() {
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    let cfg_path = repo_root.join(".inquisitor.json");
    if !cfg_path.is_file() {
        return;
    }
    let cfg = inquisitor_core::config::load_config(&[repo_root]).unwrap();
    assert!(cfg.protected_branches.iter().any(|b| b == "main"));
    assert_eq!(cfg.github_account.as_deref(), Some("dakuar"));
}
