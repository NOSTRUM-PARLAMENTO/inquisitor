use std::collections::{BTreeMap, BTreeSet};

use darwin_core::genome::{Niche, Seat};
use darwin_core::genome_v2::{AgentGenome, GenomeAdapter};
use darwin_core::guard::{is_inert, Breach};
use darwin_core::{Code, Fault, Res};
use serde_json::{json, Value};

pub const INQUISITOR_CONFIG: &str = ".inquisitor.json";
pub const INQUISITOR_LOCI: &[&str] = &["planner", "validator"];

pub const INQUISITOR_ALLOW: &[&str] = &[INQUISITOR_CONFIG];
pub const INQUISITOR_IMMUTABLE: &[&str] = &[
    "crates/inquisitor-core/",
    "agents/inquisitor/src/",
    "crates/parlamento-guard/",
    "crates/darwin-core/",
    ".parlamento/rules/",
    ".parlamento/rules.wasm",
    ".parlamento/manifest.toml",
];

/// Second `GenomeAdapter` outside `crates/darwin-core` (`Plan 013` D13-04):
/// evolves bounded decision/policy slots of `.inquisitor.json` while keeping
/// `crates/inquisitor-core/`, `protectedBranches`, `githubAccount`, `allowedEmails`
/// and `pushRemote` strictly immutable.
///
/// Schema note (`Plan 030` INQ-01): `AgentConfig` currently deserializes only runtime
/// Git policy fields; live Darwin mutation against `core`'s `.inquisitor.json` requires
/// typing optional `seats`/`policies` fields in `AgentConfig` or storing them separately.
pub struct InquisitorAdapter;

impl GenomeAdapter for InquisitorAdapter {
    fn agent_id(&self) -> &'static str {
        "inquisitor"
    }

    fn allowlist(&self) -> &'static [&'static str] {
        INQUISITOR_ALLOW
    }

    fn immutable(&self) -> &'static [&'static str] {
        INQUISITOR_IMMUTABLE
    }

    fn read(&self, source: &Value) -> Res<(AgentGenome, Niche)> {
        let seats_obj = source
            .get("seats")
            .and_then(Value::as_object)
            .ok_or_else(|| Fault::new(Code::Genome, json!({ "at": "seats" })))?;
        let mut seats = BTreeMap::new();
        for &locus in INQUISITOR_LOCI {
            let raw = seats_obj
                .get(locus)
                .ok_or_else(|| Fault::new(Code::Genome, json!({ "at": format!("seats.{locus}") })))?;
            let field = |key: &str| {
                raw.get(key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| {
                        Fault::new(Code::Genome, json!({ "at": format!("seats.{locus}.{key}") }))
                    })
            };
            let seat = Seat {
                harness: field("harness")?,
                model: field("model")?,
                family: field("family")?,
            };
            seats.insert(locus.to_string(), seat);
        }

        let mut expr = BTreeMap::new();
        let mut roles = BTreeMap::new();
        if let Some(policies) = source.get("policies").and_then(Value::as_array) {
            for policy in policies {
                if policy.get("origin").and_then(Value::as_str) != Some("plugin") {
                    continue;
                }
                let name = policy
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Fault::new(Code::Genome, json!({ "at": "policies.name" })))?;
                let allowed = str_set(policy, "roles");
                let defaults = str_set(policy, "defaults");
                roles.insert(name.to_string(), allowed);
                expr.insert(name.to_string(), defaults);
            }
        }

        Ok((
            AgentGenome {
                seats,
                expr,
                colosseum: None,
                meta: None,
            },
            Niche { roles },
        ))
    }

    fn express(&self, genome: &AgentGenome, base: &Value) -> Res<Value> {
        if !genome.is_valid() {
            return Err(Fault::new(Code::Slot, json!({ "at": "inquisitor_genome" })));
        }
        let mut out = base.clone();
        let seats_obj = out
            .get_mut("seats")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| Fault::new(Code::Genome, json!({ "at": "seats" })))?;
        for &locus in INQUISITOR_LOCI {
            let seat = genome.seats.get(locus).ok_or_else(|| {
                Fault::new(Code::Genome, json!({ "at": format!("seats.{locus}") }))
            })?;
            seats_obj.insert(
                locus.to_string(),
                json!({
                    "harness": seat.harness,
                    "model": seat.model,
                    "family": seat.family,
                }),
            );
        }
        if let Some(policies) = out.get_mut("policies").and_then(Value::as_array_mut) {
            for policy in policies {
                if policy.get("origin").and_then(Value::as_str) != Some("plugin") {
                    continue;
                }
                let Some(name) = policy.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if let Some(defaults) = genome.expr.get(name) {
                    policy["defaults"] = json!(defaults.iter().collect::<Vec<_>>());
                }
            }
        }
        Ok(out)
    }

    fn validate(&self, genome: &AgentGenome, base: &Value) -> bool {
        if !genome.is_valid() {
            return false;
        }
        if !INQUISITOR_LOCI.iter().all(|l| genome.seats.contains_key(*l)) {
            return false;
        }
        let Ok(candidate) = self.express(genome, base) else {
            return false;
        };
        self.check_phenotype(base, &candidate).is_empty()
    }

    fn check_phenotype(&self, base: &Value, candidate: &Value) -> Vec<Breach> {
        let mut out = Vec::new();
        if frame(base) != frame(candidate) {
            out.push(Breach {
                e: Code::Slot,
                at: "frame".to_string(),
            });
        }
        if let Some(seats) = candidate.get("seats").and_then(Value::as_object) {
            for (locus, seat) in seats {
                for key in ["harness", "model", "family"] {
                    let value = seat.get(key).and_then(Value::as_str).unwrap_or_default();
                    let at = format!("seats.{locus}.{key}");
                    if parlamento_guard::contains_secret_content(value)
                        || parlamento_guard::contains_personal(value)
                    {
                        out.push(Breach { e: Code::Leak, at });
                    } else if !is_inert(value) {
                        out.push(Breach { e: Code::Slot, at });
                    }
                }
            }
        }
        for policy in candidate
            .get("policies")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = policy.get("name").and_then(Value::as_str).unwrap_or_default();
            let roles = str_vec(policy, "roles");
            for locus in str_vec(policy, "defaults") {
                if !INQUISITOR_LOCI.contains(&locus) || !roles.contains(&locus) {
                    out.push(Breach {
                        e: Code::Slot,
                        at: format!("policies.{name}.defaults.{locus}"),
                    });
                }
            }
        }
        out
    }
}

fn str_vec<'a>(value: &'a Value, key: &str) -> Vec<&'a str> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn str_set(value: &Value, key: &str) -> BTreeSet<String> {
    str_vec(value, key).into_iter().map(str::to_string).collect()
}

/// Blanks only mutable slots (`seats` and `policies[*].defaults` with `origin: "plugin"`).
/// Any change to `protectedBranches`, `githubAccount`, `allowedEmails`, `pushRemote`,
/// or `requireHumanMerge` alters the frame and is rejected by `check_phenotype`.
fn frame(profile: &Value) -> Value {
    let mut out = profile.clone();
    if let Some(seats) = out.get_mut("seats").and_then(Value::as_object_mut) {
        for &locus in INQUISITOR_LOCI {
            if let Some(seat) = seats.get_mut(locus) {
                *seat = Value::Null;
            }
        }
    }
    if let Some(policies) = out.get_mut("policies").and_then(Value::as_array_mut) {
        for policy in policies {
            if policy.get("origin").and_then(Value::as_str) == Some("plugin") {
                policy["defaults"] = Value::Null;
            }
        }
    }
    out
}
