//! Solving a prepared spot and reading the decision node.

use crate::prepare::*;
use postflop_solver::*;
use serde_json::{json, Map, Value};
use std::time::Instant;

#[derive(Debug, Clone, Copy)]
pub struct SolveOptions {
    pub max_iterations: u32,
    /// Stop once exploitability is at or below this percentage of the starting pot.
    pub target_exploitability_pct: f64,
    pub max_memory_gb: f64,
    pub compress: bool,
    /// Print exploitability checks to stderr.
    pub verbose: bool,
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            max_iterations: 1000,
            target_exploitability_pct: 0.3,
            max_memory_gb: 8.0,
            compress: false,
            verbose: false,
        }
    }
}

const MB: f64 = 1024.0 * 1024.0;

fn round(x: f64, digits: i32) -> f64 {
    let f = 10f64.powi(digits);
    // `+ 0.0` turns -0.0 into 0.0
    (x * f).round() / f + 0.0
}

fn bb(chips: f64) -> f64 {
    round(to_bb(chips), 4)
}

fn freq(x: f64) -> f64 {
    round(x, 4)
}

/// Memory estimate in MB as `(uncompressed, compressed)`.
pub fn memory_estimate_mb(game: &PostFlopGame) -> (f64, f64) {
    let (u, c) = game.memory_usage();
    (round(u as f64 / MB, 1), round(c as f64 / MB, 1))
}

/// Node description shared by `check` and `solve`: player, pot, amount to call and actions.
pub fn node_json(
    player: usize,
    starting_pot: i32,
    commitments: [i32; 2],
    actions: &[Action],
) -> Value {
    let opponent = player ^ 1;
    let call_to = commitments[opponent];
    let actions: Vec<Value> = actions
        .iter()
        .map(|&a| {
            json!({
                "name": action_name(a),
                "amount_bb": action_amount(a, call_to).map(|c| bb(c as f64)),
            })
        })
        .collect();
    json!({
        "player": PLAYER_NAMES[player],
        "pot_bb": bb((starting_pot + commitments[0] + commitments[1]) as f64),
        "to_call_bb": bb((commitments[opponent] - commitments[player]).max(0) as f64),
        "actions": actions,
    })
}

/// Solves the spot and returns the result fields (without `spot_id`), or an error object.
pub fn solve_prepared(
    prepared: Prepared,
    opts: &SolveOptions,
) -> Result<Map<String, Value>, Map<String, Value>> {
    let Prepared {
        mut game,
        line,
        hero,
        hero_hand,
        starting_pot,
        inserted,
        warnings,
        ..
    } = prepared;
    let start = Instant::now();

    let (mem_u, mem_c) = memory_estimate_mb(&game);
    let memory_mb = if opts.compress { mem_c } else { mem_u };
    if memory_mb > opts.max_memory_gb * 1024.0 {
        let mut err = Map::new();
        err.insert(
            "error".into(),
            json!(format!(
                "estimated memory {memory_mb} MB exceeds --max-memory-gb {} (compressed estimate: {mem_c} MB)",
                opts.max_memory_gb
            )),
        );
        err.insert("memory_mb".into(), json!(memory_mb));
        return Err(err);
    }

    game.allocate_memory(opts.compress);

    // Same loop as `postflop_solver::solve`, but it also reports the number of iterations.
    let target = (starting_pot as f64 * opts.target_exploitability_pct / 100.0) as f32;
    let mut exploitability = compute_exploitability(&game);
    let mut iterations = 0;
    for t in 0..opts.max_iterations {
        if exploitability <= target {
            break;
        }
        solve_step(&game, t);
        iterations = t + 1;
        if iterations % 10 == 0 || iterations == opts.max_iterations {
            exploitability = compute_exploitability(&game);
            if opts.verbose {
                eprintln!(
                    "  iteration {iterations}: exploitability {:.4}% of pot",
                    exploitability as f64 / starting_pot as f64 * 100.0
                );
            }
        }
    }
    finalize(&mut game);

    // walk to the decision node
    game.back_to_root();
    for &action in &line {
        let index = game
            .available_actions()
            .iter()
            .position(|&a| a == action)
            .ok_or_else(|| {
                let mut err = Map::new();
                err.insert(
                    "error".into(),
                    json!(format!(
                        "internal: {} missing from the solved tree",
                        action_label(action)
                    )),
                );
                err
            })?;
        game.play(index);
    }
    game.cache_normalized_weights();

    let player = game.current_player();
    if player != hero || game.is_terminal_node() || game.is_chance_node() {
        let mut err = Map::new();
        err.insert(
            "error".into(),
            json!(format!(
                "hero ({}) is not the player to act at the decision node",
                PLAYER_NAMES[hero]
            )),
        );
        return Err(err);
    }

    let actions = game.available_actions();
    let hands = game.private_cards(hero).to_vec();
    let n = hands.len();
    let hero_index = hands.iter().position(|&h| h == hero_hand).unwrap();
    let strategy = game.strategy();
    let ev = game.expected_values_detail(hero);
    let equity = game.equity(hero);
    let weights = game.normalized_weights(hero).to_vec();
    let labels: Vec<String> = actions.iter().map(|&a| action_label(a)).collect();

    // hero hand
    let hero_reached = weights[hero_index] > 0.0;
    let mut hero_strategy = Map::new();
    let mut hero_ev = Map::new();
    let mut hero_ev_total = 0.0;
    for (a, label) in labels.iter().enumerate() {
        let s = strategy[a * n + hero_index] as f64;
        let e = ev[a * n + hero_index] as f64;
        hero_strategy.insert(label.clone(), json!(freq(s)));
        hero_ev.insert(label.clone(), json!(bb(e)));
        hero_ev_total += s * e;
    }
    let reach = {
        let initial = game.card_config().range[hero].get_weight_by_cards(hero_hand.0, hero_hand.1);
        game.weights(hero)[hero_index] as f64 / initial as f64
    };
    let mut hero_json = Map::new();
    hero_json.insert("hand".into(), json!(hole_to_string(hero_hand).unwrap()));
    hero_json.insert("strategy".into(), Value::Object(hero_strategy));
    if hero_reached {
        hero_json.insert("ev_bb".into(), Value::Object(hero_ev));
        hero_json.insert("ev_total_bb".into(), json!(bb(hero_ev_total)));
        hero_json.insert("equity".into(), json!(freq(equity[hero_index] as f64)));
    } else {
        hero_json.insert("ev_bb".into(), Value::Null);
        hero_json.insert("ev_total_bb".into(), Value::Null);
        hero_json.insert("equity".into(), Value::Null);
        hero_json.insert(
            "note".into(),
            json!("the solved strategy never takes this line with the hero hand (reach 0), so the library cannot report its EV and equity at this node"),
        );
    }
    hero_json.insert("reach".into(), json!(freq(reach)));

    // whole range of the player to act
    let total_weight: f64 = weights.iter().map(|&w| w as f64).sum();
    let mut range_strategy = Map::new();
    let mut range_ev_by_action = Map::new();
    let mut range_ev_total = 0.0;
    for (a, label) in labels.iter().enumerate() {
        let mut weighted = 0.0;
        let mut weighted_ev = 0.0;
        for i in 0..n {
            let w = weights[i] as f64;
            let s = strategy[a * n + i] as f64;
            weighted += w * s;
            weighted_ev += w * s * ev[a * n + i] as f64;
        }
        range_strategy.insert(label.clone(), json!(freq(weighted / total_weight)));
        range_ev_by_action.insert(
            label.clone(),
            if weighted > 0.0 {
                json!(bb(weighted_ev / weighted))
            } else {
                Value::Null
            },
        );
        range_ev_total += weighted_ev;
    }
    let range_equity: f64 = weights
        .iter()
        .zip(&equity)
        .map(|(&w, &e)| w as f64 * e as f64)
        .sum::<f64>()
        / total_weight;

    let commitments = game.total_bet_amount();
    let mut out = Map::new();
    out.insert(
        "exploitability_pct".into(),
        json!(round(
            exploitability as f64 / starting_pot as f64 * 100.0,
            4
        )),
    );
    out.insert("exploitability_bb".into(), json!(bb(exploitability as f64)));
    out.insert("iterations".into(), json!(iterations));
    out.insert("memory_mb".into(), json!(memory_mb));
    out.insert("compressed".into(), json!(opts.compress));
    out.insert(
        "seconds".into(),
        json!(round(start.elapsed().as_secs_f64(), 3)),
    );
    out.insert(
        "line".into(),
        json!(line.iter().map(|&a| action_label(a)).collect::<Vec<_>>()),
    );
    out.insert(
        "node".into(),
        node_json(player, starting_pot, commitments, &actions),
    );
    out.insert("hero".into(), Value::Object(hero_json));
    out.insert(
        "range".into(),
        json!({
            "combos": round(game.weights(hero).iter().map(|&w| w as f64).sum::<f64>(), 2),
            "strategy": range_strategy,
            "ev_bb": range_ev_by_action,
            "ev_total_bb": bb(range_ev_total / total_weight),
            "equity": freq(range_equity),
        }),
    );
    if !inserted.is_empty() {
        out.insert("inserted_sizes".into(), json!(inserted));
    }
    if !warnings.is_empty() {
        out.insert("warnings".into(), json!(warnings));
    }
    Ok(out)
}
