//! Input format: spots (one JSON object per line, a JSON array, or a single JSON object) and the
//! `solver` block described in `SPOT_SCHEMA.md`.

use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The `solver` block of a spot. All amounts are big blinds.
#[derive(Debug, Clone, Deserialize)]
pub struct SolverBlock {
    pub start_street: String,
    pub board: String,
    pub oop_range: String,
    pub ip_range: String,
    pub starting_pot_bb: f64,
    pub effective_stack_bb: f64,
    #[serde(default)]
    pub rake_rate: f64,
    #[serde(default)]
    pub rake_cap_bb: f64,
    pub bet_sizes: BTreeMap<String, StreetSizes>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    pub hero: String,
    pub hero_hand: String,
}

/// Bet and raise sizes of both players on one street, plus optional donk sizes (turn/river only).
#[derive(Debug, Clone, Deserialize)]
pub struct StreetSizes {
    pub oop: PlayerSizes,
    pub ip: PlayerSizes,
    #[serde(default)]
    pub donk: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlayerSizes {
    #[serde(default)]
    pub bet: String,
    #[serde(default)]
    pub raise: String,
}

/// One action of `history`. `amount_bb` is the player's total commitment on the street
/// ("raise to"); it is required for bet and raise, optional for allin and ignored otherwise.
#[derive(Debug, Clone, Deserialize)]
pub struct HistoryEntry {
    pub player: String,
    pub action: String,
    #[serde(default)]
    pub amount_bb: Option<f64>,
}

const SOLVER_KEYS: &[&str] = &[
    "spot_id",
    "start_street",
    "board",
    "oop_range",
    "ip_range",
    "starting_pot_bb",
    "effective_stack_bb",
    "rake_rate",
    "rake_cap_bb",
    "bet_sizes",
    "history",
    "hero",
    "hero_hand",
];

impl SolverBlock {
    /// Deserializes a solver block. Unknown keys are not an error (the format may grow), but they
    /// are reported as warnings so that typos such as `rake_cap` do not silently fall back to a
    /// default.
    pub fn from_value(value: &Value) -> Result<(Self, Vec<String>), String> {
        let block: SolverBlock = serde_json::from_value(value.clone())
            .map_err(|e| format!("invalid solver block: {e}"))?;
        let mut warnings = Vec::new();
        if let Some(obj) = value.as_object() {
            for key in obj.keys() {
                if !SOLVER_KEYS.contains(&key.as_str()) {
                    warnings.push(format!("unknown key `{key}` in solver block ignored"));
                }
            }
        }
        Ok((block, warnings))
    }
}

/// One entry of the input file.
#[derive(Debug, Clone, PartialEq)]
pub struct RawSpot {
    pub spot_id: String,
    pub kind: RawSpotKind,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RawSpotKind {
    /// A solver block to work on.
    Solver(Value),
    /// The spot has `"solver": null`.
    NoSolver,
    /// The entry could not be interpreted.
    Invalid(String),
}

/// Splits the input text into spots.
///
/// Accepted layouts: JSON Lines (one object per line), a JSON array of objects, a single
/// (possibly pretty-printed) object, or several concatenated objects. Each object is either a full
/// spot (it has a `solver` field) or a bare solver block (it has `start_street`). If the text is
/// not valid as a whole, it is read line by line and each broken line becomes an `Invalid` entry,
/// so one bad line does not stop a batch.
pub fn parse_spots(text: &str) -> Vec<RawSpot> {
    let trimmed = text.trim_start();
    if trimmed.starts_with('[') {
        return match serde_json::from_str::<Vec<Value>>(text) {
            Ok(values) => values
                .into_iter()
                .enumerate()
                .map(|(i, v)| classify(v, i + 1))
                .collect(),
            Err(e) => vec![RawSpot {
                spot_id: "input".to_string(),
                kind: RawSpotKind::Invalid(format!("invalid JSON array: {e}")),
            }],
        };
    }

    let stream: Result<Vec<Value>, _> = serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .collect();
    match stream {
        Ok(values) => values
            .into_iter()
            .enumerate()
            .map(|(i, v)| classify(v, i + 1))
            .collect(),
        Err(_) => text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
            .map(|(i, line)| match serde_json::from_str::<Value>(line) {
                Ok(v) => classify(v, i + 1),
                Err(e) => RawSpot {
                    spot_id: format!("line-{}", i + 1),
                    kind: RawSpotKind::Invalid(format!("invalid JSON on line {}: {e}", i + 1)),
                },
            })
            .collect(),
    }
}

fn classify(value: Value, position: usize) -> RawSpot {
    let Value::Object(obj) = value else {
        return RawSpot {
            spot_id: format!("spot-{position}"),
            kind: RawSpotKind::Invalid("expected a JSON object".to_string()),
        };
    };
    let spot_id = spot_id_of(&obj).unwrap_or_else(|| format!("spot-{position}"));
    let kind = if let Some(solver) = obj.get("solver") {
        match solver {
            Value::Null => RawSpotKind::NoSolver,
            Value::Object(_) => RawSpotKind::Solver(solver.clone()),
            _ => RawSpotKind::Invalid("`solver` must be an object or null".to_string()),
        }
    } else if obj.contains_key("start_street") {
        RawSpotKind::Solver(Value::Object(obj))
    } else {
        RawSpotKind::Invalid(
            "neither a spot (no `solver` field) nor a solver block (no `start_street` field)"
                .to_string(),
        )
    };
    RawSpot { spot_id, kind }
}

fn spot_id_of(obj: &Map<String, Value>) -> Option<String> {
    match obj.get("spot_id")? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block() -> Value {
        json!({
            "start_street": "river",
            "board": "KsTd7c4h2s",
            "oop_range": "QQ",
            "ip_range": "KK,98s",
            "starting_pot_bb": 10.0,
            "effective_stack_bb": 100.0,
            "bet_sizes": {"river": {"oop": {"bet": "", "raise": ""}, "ip": {"bet": "100%", "raise": ""}}},
            "history": [{"player": "oop", "action": "check"}],
            "hero": "ip",
            "hero_hand": "9s8s"
        })
    }

    #[test]
    fn jsonl_with_full_spot_bare_block_and_null_solver() {
        let full = json!({"spot_id": "1-river", "rank": 1, "solver": block()});
        let mut bare = block();
        bare["spot_id"] = json!("bare");
        let skipped = json!({"spot_id": "2-preflop", "solver": null});
        let text = format!("{full}\n\n{bare}\n{skipped}\n");

        let spots = parse_spots(&text);
        assert_eq!(spots.len(), 3);
        assert_eq!(spots[0].spot_id, "1-river");
        assert_eq!(spots[0].kind, RawSpotKind::Solver(block()));
        assert_eq!(spots[1].spot_id, "bare");
        assert!(matches!(spots[1].kind, RawSpotKind::Solver(_)));
        assert_eq!(spots[2].spot_id, "2-preflop");
        assert_eq!(spots[2].kind, RawSpotKind::NoSolver);
    }

    #[test]
    fn pretty_printed_single_object_and_array() {
        let pretty =
            serde_json::to_string_pretty(&json!({"spot_id": "a", "solver": block()})).unwrap();
        let spots = parse_spots(&pretty);
        assert_eq!(spots.len(), 1);
        assert_eq!(spots[0].spot_id, "a");

        let array = json!([{"spot_id": "x", "solver": null}, block()]).to_string();
        let spots = parse_spots(&array);
        assert_eq!(spots.len(), 2);
        assert_eq!(spots[0].kind, RawSpotKind::NoSolver);
        assert_eq!(spots[1].spot_id, "spot-2");
    }

    #[test]
    fn broken_line_does_not_stop_the_batch() {
        let text = format!(
            "{}\n{{not json\n{}\n",
            json!({"spot_id": "ok1", "solver": null}),
            json!({"spot_id": "ok2", "solver": block()})
        );
        let spots = parse_spots(&text);
        assert_eq!(spots.len(), 3);
        assert_eq!(spots[0].spot_id, "ok1");
        assert_eq!(spots[1].spot_id, "line-2");
        assert!(matches!(spots[1].kind, RawSpotKind::Invalid(_)));
        assert_eq!(spots[2].spot_id, "ok2");
    }

    #[test]
    fn unrecognized_object_is_invalid() {
        let spots = parse_spots(r#"{"spot_id": "x", "foo": 1}"#);
        assert!(matches!(spots[0].kind, RawSpotKind::Invalid(_)));
    }

    #[test]
    fn solver_block_defaults_and_unknown_keys() {
        let mut v = block();
        v["rake_cap"] = json!(3.0); // typo of rake_cap_bb
        let (b, warnings) = SolverBlock::from_value(&v).unwrap();
        assert_eq!(b.rake_rate, 0.0);
        assert_eq!(b.rake_cap_bb, 0.0);
        assert_eq!(b.history.len(), 1);
        assert_eq!(b.history[0].amount_bb, None);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("rake_cap"));
    }

    #[test]
    fn missing_required_field_is_an_error() {
        let mut v = block();
        v.as_object_mut().unwrap().remove("hero_hand");
        let err = SolverBlock::from_value(&v).unwrap_err();
        assert!(err.contains("hero_hand"), "{err}");
    }
}
