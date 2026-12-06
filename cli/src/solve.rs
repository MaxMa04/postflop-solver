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
    /// If the hero hand never reaches the decision node, solve again with the hand locked to
    /// hero's own actions in `history`.
    pub lock_hero_line: bool,
}

impl Default for SolveOptions {
    fn default() -> Self {
        Self {
            max_iterations: 1000,
            target_exploitability_pct: 0.3,
            max_memory_gb: 8.0,
            compress: false,
            verbose: false,
            lock_hero_line: false,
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

/// Process peak in MB to expect for a spot whose library estimate is `estimate_mb`; the memory
/// guard compares this with the limit.
///
/// Measured with `/usr/bin/time -l` on the bench spots and a batch of 100 real spots (1 to 12
/// threads): one spot peaks at its estimate plus about 1 % and 5 to 20 MB (process, thread
/// buffers); in a batch, the allocator keeps up to about 5 % more cached from earlier spots
/// (smaller blocks such as the node arena).
pub fn expected_peak_mb(estimate_mb: f64) -> f64 {
    round(estimate_mb * 1.05 + 32.0, 1)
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

fn error_map(message: String) -> Map<String, Value> {
    let mut err = Map::new();
    err.insert("error".into(), json!(message));
    err
}

/// Plays `line` from the root and returns the action indices; the game ends at the last node.
fn play_line(game: &mut PostFlopGame, line: &[Action]) -> Result<Vec<usize>, String> {
    game.back_to_root();
    let mut indices = Vec::with_capacity(line.len());
    for &action in line {
        let index = game
            .available_actions()
            .iter()
            .position(|&a| a == action)
            .ok_or_else(|| format!("internal: {} missing from the tree", action_label(action)))?;
        game.play(index);
        indices.push(index);
    }
    Ok(indices)
}

/// Locks the hero hand to the actions hero took in `line` (before solving), so that the hand
/// reaches the decision node even if the equilibrium would never play it this way. Returns the
/// number of locked nodes.
fn lock_hero_line(
    game: &mut PostFlopGame,
    line: &[Action],
    hero: usize,
    hero_index: usize,
) -> Result<usize, String> {
    let indices = play_line(game, line)?;
    let num_hands = game.private_cards(hero).len();
    let mut locked = 0;
    for (k, &taken) in indices.iter().enumerate() {
        // players alternate on one street, OOP first
        if k % 2 != hero {
            continue;
        }
        game.apply_history(&indices[..k]);
        let mut strategy = vec![0.0; game.available_actions().len() * num_hands];
        strategy[taken * num_hands + hero_index] = 1.0;
        game.lock_current_strategy(&strategy);
        locked += 1;
    }
    game.back_to_root();
    Ok(locked)
}

/// Share of the player's start-of-street range (in weighted combos) that reaches the current node.
fn reach_fraction(game: &PostFlopGame, player: usize) -> f64 {
    let range = &game.card_config().range[player];
    let (mut now, mut initial) = (0.0, 0.0);
    for (&(c1, c2), &w) in game.private_cards(player).iter().zip(game.weights(player)) {
        now += w as f64;
        initial += range.get_weight_by_cards(c1, c2) as f64;
    }
    if initial > 0.0 {
        now / initial
    } else {
        0.0
    }
}

/// An opponent reach below this share of the range gets a convergence warning.
const LOW_REACH: f64 = 1e-3;

/// With `--lock-hero-line`, warn when the forced hero combo is more than this share of the hero
/// range at the decision node.
const LOCKED_SHARE_WARNING: f64 = 0.05;

/// Result of one solve: the output fields (without `spot_id`).
pub struct Solved {
    pub fields: Map<String, Value>,
    pub is_error: bool,
    /// The hero hand never reaches the decision node (its EV and equity are undefined).
    pub hero_unreached: bool,
}

/// Solves the spot. With `lock`, the hero hand is first locked to hero's actions in `history`.
pub fn solve_prepared(prepared: Prepared, opts: &SolveOptions, lock: bool) -> Solved {
    match solve_inner(prepared, opts, lock) {
        Ok((fields, hero_unreached)) => Solved {
            fields,
            is_error: false,
            hero_unreached,
        },
        Err((fields, hero_unreached)) => Solved {
            fields,
            is_error: true,
            hero_unreached,
        },
    }
}

type Inner = Result<(Map<String, Value>, bool), (Map<String, Value>, bool)>;

fn solve_inner(prepared: Prepared, opts: &SolveOptions, lock: bool) -> Inner {
    let fail = |message: String| (error_map(message), false);
    let Prepared {
        mut game,
        line,
        hero,
        hero_hand,
        starting_pot,
        inserted,
        mut warnings,
        ..
    } = prepared;
    let start = Instant::now();
    let opponent = hero ^ 1;
    let hero_index = game
        .private_cards(hero)
        .iter()
        .position(|&h| h == hero_hand)
        .ok_or_else(|| fail("internal: hero hand missing from the game".into()))?;

    let (mem_u, mem_c) = memory_estimate_mb(&game);
    let memory_mb = if opts.compress { mem_c } else { mem_u };
    let peak_mb = expected_peak_mb(memory_mb);
    if peak_mb > opts.max_memory_gb * 1024.0 {
        let mut err = error_map(format!(
            "estimated memory {memory_mb} MB (expected peak {peak_mb} MB) exceeds --max-memory-gb {} (compressed estimate: {mem_c} MB)",
            opts.max_memory_gb
        ));
        err.insert("memory_mb".into(), json!(memory_mb));
        return Err((err, false));
    }

    game.allocate_memory(opts.compress);

    let locked = if lock {
        lock_hero_line(&mut game, &line, hero, hero_index).map_err(fail)?
    } else {
        0
    };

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

    play_line(&mut game, &line).map_err(fail)?;
    game.cache_normalized_weights();
    if game.is_terminal_node() || game.is_chance_node() || game.current_player() != hero {
        return Err(fail(format!(
            "hero ({}) is not the player to act at the decision node",
            PLAYER_NAMES[hero]
        )));
    }

    let actions = game.available_actions();
    let commitments = game.total_bet_amount();
    let reach = [reach_fraction(&game, 0), reach_fraction(&game, 1)];
    let mut node = node_json(hero, starting_pot, commitments, &actions);
    node["reach"] = json!({"oop": freq(reach[0]), "ip": freq(reach[1])});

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
        "line".into(),
        json!(line.iter().map(|&a| action_label(a)).collect::<Vec<_>>()),
    );
    if lock {
        out.insert("hero_line_locked_nodes".into(), json!(locked));
    }
    out.insert("node".into(), node);

    let opponent_name = PLAYER_NAMES[opponent];
    let unreached = if reach[opponent] == 0.0 {
        Some(format!(
            "{opponent_name} never takes this line in the solved strategy (reach 0), so the decision \
             node is never reached and its strategy is undefined; restrict {opponent_name}'s \
             bet_sizes to the sizes actually used in history, or revisit the ranges"
        ))
    } else if reach[hero] == 0.0 {
        Some(format!(
            "{} never takes this line with any hand in the solved strategy (reach 0); rerun with \
             --lock-hero-line to force the hero hand onto the line",
            PLAYER_NAMES[hero]
        ))
    } else {
        None
    };
    if let Some(message) = unreached {
        out.insert(
            "seconds".into(),
            json!(round(start.elapsed().as_secs_f64(), 3)),
        );
        let mut err = error_map(message);
        err.extend(out);
        return Err((err, reach[opponent] > 0.0));
    }
    if reach[opponent] < LOW_REACH {
        warnings.push(format!(
            "{opponent_name} reaches this node with only {:.3}% of its range; the strategy here \
             may be poorly converged",
            reach[opponent] * 100.0
        ));
    }

    let n = game.private_cards(hero).len();
    let strategy = game.strategy();
    let ev = game.expected_values_detail(hero);
    let equity = game.equity(hero);
    let weights = game.normalized_weights(hero).to_vec();
    let labels: Vec<String> = actions.iter().map(|&a| action_label(a)).collect();

    // hero hand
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
    let hero_reach = game.weights(hero)[hero_index] as f64
        / game.card_config().range[hero].get_weight_by_cards(hero_hand.0, hero_hand.1) as f64;
    if locked > 0 {
        let hero_weights = game.weights(hero);
        let share =
            hero_weights[hero_index] as f64 / hero_weights.iter().map(|&w| w as f64).sum::<f64>();
        if share > LOCKED_SHARE_WARNING {
            warnings.push(format!(
                "the locked hero hand is {:.0}% of the {} range at this node, so the opponent's \
                 strategy adapts to it; results can differ noticeably from the unlocked equilibrium",
                share * 100.0,
                PLAYER_NAMES[hero]
            ));
        }
    }
    let hero_unreached = weights[hero_index] <= 0.0;
    let mut hero_json = Map::new();
    hero_json.insert("hand".into(), json!(hole_to_string(hero_hand).unwrap()));
    hero_json.insert("strategy".into(), Value::Object(hero_strategy));
    if !hero_unreached {
        hero_json.insert("ev_bb".into(), Value::Object(hero_ev));
        hero_json.insert("ev_total_bb".into(), json!(bb(hero_ev_total)));
        hero_json.insert("equity".into(), json!(freq(equity[hero_index] as f64)));
    } else {
        hero_json.insert("ev_bb".into(), Value::Null);
        hero_json.insert("ev_total_bb".into(), Value::Null);
        hero_json.insert("equity".into(), Value::Null);
        hero_json.insert(
            "note".into(),
            json!(
                "the solved strategy never plays the hero hand this way (reach 0), so the library \
                   cannot report its EV and equity here (the strategy is still valid); \
                   --lock-hero-line re-solves with the hand forced onto the line"
            ),
        );
    }
    hero_json.insert("reach".into(), json!(freq(hero_reach)));

    // whole range of the player to act, weighted by how often each combo reaches the node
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
    out.insert(
        "seconds".into(),
        json!(round(start.elapsed().as_secs_f64(), 3)),
    );
    Ok((out, hero_unreached))
}
