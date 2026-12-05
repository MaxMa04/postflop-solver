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
    match solve::solve_prepared(prepared, opts) {
        Ok(fields) => SpotOutput {
            value: with_id(&raw.spot_id, fields),
            is_error: false,
        },
        Err(fields) => SpotOutput {
            value: with_id(&raw.spot_id, fields),
            is_error: true,
        },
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
            "fits_uncompressed": mem_u <= limit_mb,
            "fits_compressed": mem_c <= limit_mb,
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
