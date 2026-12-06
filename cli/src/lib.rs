//! Library side of the `postflop` command-line tool: reads spots in the JSON format of
//! `SPOT_SCHEMA.md`, builds the game tree, solves it with `postflop-solver` and reports the
//! decision node.

pub mod prepare;
pub mod solve;
pub mod spot;

use prepare::{Prepared, TreeOptions};
use serde_json::{json, Map, Value};
use solve::SolveOptions;
use spot::{RawSpot, RawSpotKind};

/// Outcome of one spot, as written to the output.
pub struct SpotOutput {
    pub value: Value,
    pub is_error: bool,
}

fn with_id(spot_id: &str, fields: Map<String, Value>) -> Value {
    let mut obj = Map::new();
    obj.insert("spot_id".into(), json!(spot_id));
    obj.extend(fields);
    Value::Object(obj)
}

fn error_output(spot_id: &str, errors: Vec<String>) -> SpotOutput {
    let mut fields = Map::new();
    fields.insert("error".into(), json!(errors.join("; ")));
    if errors.len() > 1 {
        fields.insert("errors".into(), json!(errors));
    }
    SpotOutput {
        value: with_id(spot_id, fields),
        is_error: true,
    }
}

fn skipped_output(spot_id: &str) -> SpotOutput {
    let mut fields = Map::new();
    fields.insert("skipped".into(), json!("no solver block"));
    SpotOutput {
        value: with_id(spot_id, fields),
        is_error: false,
    }
}

fn prepare_raw(raw: &RawSpot, tree: &TreeOptions) -> Result<Option<Prepared>, SpotOutput> {
    match &raw.kind {
        RawSpotKind::NoSolver => Ok(None),
        RawSpotKind::Invalid(e) => Err(error_output(&raw.spot_id, vec![e.clone()])),
        RawSpotKind::Solver(v) => prepare::prepare(v, tree)
            .map(Some)
            .map_err(|errors| error_output(&raw.spot_id, errors)),
    }
}

/// Solves one spot.
pub fn solve_spot(raw: &RawSpot, tree: &TreeOptions, opts: &SolveOptions) -> SpotOutput {
    let prepared = match prepare_raw(raw, tree) {
        Ok(Some(p)) => p,
        Ok(None) => return skipped_output(&raw.spot_id),
        Err(out) => return out,
    };
    let started = std::time::Instant::now();
    let mut solved = solve::solve_prepared(prepared, opts, false);
    if solved.hero_unreached && opts.lock_hero_line {
        if let Ok(Some(prepared)) = prepare_raw(raw, tree) {
            let locked = solve::solve_prepared(prepared, opts, true);
            if locked.is_error {
                // keep the unlocked result, which still has a valid strategy
                let reason = locked.fields["error"].as_str().unwrap_or("?").to_string();
                let warnings = solved.fields.entry("warnings").or_insert_with(|| json!([]));
                if let Some(list) = warnings.as_array_mut() {
                    list.push(json!(format!("--lock-hero-line re-solve failed: {reason}")));
                }
            } else {
                solved = locked;
            }
            // report the time of both solves
            let seconds = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
            solved.fields.insert("seconds".into(), json!(seconds));
        }
    }
    SpotOutput {
        value: with_id(&raw.spot_id, solved.fields),
        is_error: solved.is_error,
    }
}

/// Validates one spot without solving it.
pub fn check_spot(raw: &RawSpot, tree: &TreeOptions, max_memory_gb: f64) -> SpotOutput {
    let p = match prepare_raw(raw, tree) {
        Ok(Some(p)) => p,
        Ok(None) => return skipped_output(&raw.spot_id),
        Err(mut out) => {
            if let Some(obj) = out.value.as_object_mut() {
                obj.insert("ok".into(), json!(false));
            }
            return out;
        }
    };
    let (mem_u, mem_c) = solve::memory_estimate_mb(&p.game);
    let limit_mb = max_memory_gb * 1024.0;
    let mut fields = Map::new();
    fields.insert("ok".into(), json!(true));
    fields.insert(
        "memory_mb".into(),
        json!({
            "uncompressed": mem_u,
            "compressed": mem_c,
            "fits_uncompressed": solve::expected_peak_mb(mem_u) <= limit_mb,
            "fits_compressed": solve::expected_peak_mb(mem_c) <= limit_mb,
        }),
    );
    fields.insert(
        "hands".into(),
        json!({
            "oop": p.game.private_cards(0).len(),
            "ip": p.game.private_cards(1).len(),
        }),
    );
    fields.insert(
        "line".into(),
        json!(p
            .line
            .iter()
            .map(|&a| prepare::action_label(a))
            .collect::<Vec<_>>()),
    );
    fields.insert(
        "node".into(),
        solve::node_json(
            p.hero,
            p.starting_pot,
            p.decision_commitments,
            &p.decision_actions,
        ),
    );
    if !p.inserted.is_empty() {
        fields.insert("inserted_sizes".into(), json!(p.inserted));
    }
    if !p.warnings.is_empty() {
        fields.insert("warnings".into(), json!(p.warnings));
    }
    SpotOutput {
        value: with_id(&raw.spot_id, fields),
        is_error: false,
    }
}
