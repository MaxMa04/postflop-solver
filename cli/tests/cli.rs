//! End-to-end tests: run the `postflop` binary on spots and check its JSON output.

use postflop_solver::*;
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

/// Runs `postflop <args> -` with `input` on stdin; returns (exit code, output lines as JSON).
fn run(args: &[&str], input: &str) -> (i32, Vec<Value>) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_postflop"))
        .args(args)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to start postflop");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines = stdout
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad JSON {l}: {e}")))
        .collect();
    (output.status.code().unwrap(), lines)
}

fn jsonl(spots: &[Value]) -> String {
    spots.iter().map(|s| s.to_string() + "\n").collect()
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("not a number: {v}"))
}

fn assert_close(actual: &Value, expected: f64, tol: f64, what: &str) {
    let a = f(actual);
    assert!(
        (a - expected).abs() <= tol,
        "{what}: got {a}, expected {expected} ± {tol}"
    );
}

/// Toy river spot with a known equilibrium (the classic polarized-vs-bluff-catcher game).
///
/// Board Ks Td 7c 4h 2s: rainbow apart from two spades, so no flush is possible, and no straight
/// is possible for any hand in the ranges.
/// - OOP holds only QQ (6 combos): a pure bluff-catcher. OOP has no bet size, so it can only check.
/// - IP holds KK (3 combos, top set: always best) and 98s (4 combos, nine high: always worst).
/// - No card of one range appears in the other (no blockers), stack 100 bb vs pot 10 bb, so the
///   all-in thresholds add no extra actions; IP's only bet is pot size (10 bb), no raises.
///
/// Facing a pot-sized bet B = P, OOP risks P to win 2P, so IP bluffs until bluffs : value = 1 : 2
/// (1/3 of the betting range is air): with 3 value combos IP bets 1.5 of the 4 air combos, i.e.
/// 37.5% of 98s, and bets 4.5 / 7 = 64.29% of its whole range. IP's bluff is indifferent when OOP
/// folds P / (P + B) = 50%, so OOP calls 50%. EVs (fold = 0 convention): QQ calling is
/// indifferent (EV 0), equity vs the betting range 1/3; KK betting wins 0.5 * 2P + 0.5 * P = 15 bb
/// against 10 bb for checking; 98s checking and bluffing are both worth 0.
fn toy(history: Value, hero: &str, hand: &str) -> Value {
    json!({
        "start_street": "river",
        "board": "KsTd7c4h2s",
        "oop_range": "QQ",
        "ip_range": "KK,98s",
        "starting_pot_bb": 10.0,
        "effective_stack_bb": 100.0,
        "rake_rate": 0.0,
        "rake_cap_bb": 0.0,
        "bet_sizes": {"river": {"oop": {"bet": "", "raise": ""}, "ip": {"bet": "100%", "raise": ""}}},
        "history": history,
        "hero": hero,
        "hero_hand": hand,
    })
}

const TOY_ARGS: &[&str] = &[
    "solve",
    "--target-exploitability",
    "0.01",
    "--max-iterations",
    "5000",
];

#[test]
fn toy_river_matches_analytic_equilibrium() {
    let check = json!([{"player": "oop", "action": "check"}]);
    let check_bet = json!([
        {"player": "oop", "action": "check"},
        {"player": "ip", "action": "bet", "amount_bb": 10.0}
    ]);
    let spots = [
        json!({"spot_id": "oop-catcher", "solver": toy(check_bet, "oop", "QcQd")}),
        json!({"spot_id": "ip-air", "solver": toy(check.clone(), "ip", "9s8s")}),
        json!({"spot_id": "ip-value", "solver": toy(check, "ip", "KhKd")}),
    ];
    let (code, out) = run(TOY_ARGS, &jsonl(&spots));
    assert_eq!(code, 0, "{out:?}");
    assert_eq!(out.len(), 3);
    let tol = 0.02;

    // OOP bluff-catcher facing the pot-sized bet: call 50%, EV 0, equity 1/3
    let r = &out[0];
    assert!(f(&r["exploitability_pct"]) <= 0.01, "{r}");
    assert_eq!(r["node"]["player"], "oop");
    assert_eq!(r["node"]["pot_bb"], json!(20.0));
    assert_eq!(r["node"]["to_call_bb"], json!(10.0));
    assert_close(
        &r["hero"]["strategy"]["call"],
        0.5,
        tol,
        "OOP call frequency",
    );
    assert_close(
        &r["hero"]["strategy"]["fold"],
        0.5,
        tol,
        "OOP fold frequency",
    );
    assert_close(
        &r["range"]["strategy"]["call"],
        0.5,
        tol,
        "OOP range call frequency",
    );
    assert_close(&r["hero"]["ev_bb"]["call"], 0.0, 0.1, "QQ call EV");
    assert_eq!(r["hero"]["ev_bb"]["fold"], json!(0.0));
    assert_close(
        &r["hero"]["equity"],
        1.0 / 3.0,
        0.01,
        "QQ equity vs betting range",
    );
    assert_close(&r["range"]["combos"], 6.0, 1e-6, "OOP combos");

    // IP air: bluff 1.5 of 4 combos; the whole range bets 4.5 of 7 combos
    let r = &out[1];
    assert_eq!(r["node"]["player"], "ip");
    assert_close(
        &r["hero"]["strategy"]["bet 10"],
        0.375,
        tol,
        "98s bluff frequency",
    );
    assert_close(
        &r["range"]["strategy"]["bet 10"],
        4.5 / 7.0,
        tol,
        "IP bet frequency",
    );
    assert_close(&r["hero"]["ev_bb"]["check"], 0.0, 0.1, "98s check EV");
    assert_close(&r["hero"]["ev_bb"]["bet 10"], 0.0, 0.1, "98s bluff EV");
    assert_close(&r["hero"]["equity"], 0.0, 1e-6, "98s equity");

    // IP value: always bet, EV 15 bb vs 10 bb for checking
    let r = &out[2];
    assert_close(
        &r["hero"]["strategy"]["bet 10"],
        1.0,
        tol,
        "KK bet frequency",
    );
    assert_close(&r["hero"]["ev_bb"]["bet 10"], 15.0, 0.1, "KK bet EV");
    assert_close(&r["hero"]["ev_bb"]["check"], 10.0, 0.01, "KK check EV");
    assert_close(&r["hero"]["equity"], 1.0, 1e-6, "KK equity");
}

#[test]
fn rake_and_rake_cap_reduce_showdown_value() {
    // KK checking back wins the 10 bb pot at showdown minus rake: min(5% * 10, cap)
    let cases = [
        (0.0, 0.0, 10.0),
        (0.05, 0.2, 9.8),
        (0.05, 0.0, 9.5),
        (0.05, 3.0, 9.5),
    ];
    let spots: Vec<Value> = cases
        .iter()
        .map(|&(rate, cap, _)| {
            let mut s = toy(json!([{"player": "oop", "action": "check"}]), "ip", "KhKd");
            s["rake_rate"] = json!(rate);
            s["rake_cap_bb"] = json!(cap);
            s
        })
        .collect();
    let (code, out) = run(TOY_ARGS, &jsonl(&spots));
    assert_eq!(code, 0, "{out:?}");
    for (r, &(rate, cap, expected)) in out.iter().zip(&cases) {
        assert_close(
            &r["hero"]["ev_bb"]["check"],
            expected,
            0.01,
            &format!("KK check EV with rake {rate} cap {cap}"),
        );
    }
}

fn turn_spot(history: Value, hero: &str, hand: &str) -> Value {
    json!({
        "start_street": "turn",
        "board": "Qd2dAs8s",
        "oop_range": "QQ+,AKs,AKo,A5s",
        "ip_range": "JJ-TT,AQs+,KQs",
        "starting_pot_bb": 45.8,
        "effective_stack_bb": 78.19,
        "rake_rate": 0.05,
        "rake_cap_bb": 3.0,
        "bet_sizes": {
            "turn":  {"oop": {"bet": "50%,100%,a", "raise": "2.5x,a"}, "ip": {"bet": "50%,100%,a", "raise": "2.5x,a"}},
            "river": {"oop": {"bet": "50%,100%,a", "raise": "2.5x,a"}, "ip": {"bet": "50%,100%,a", "raise": "2.5x,a"}}
        },
        "history": history,
        "hero": hero,
        "hero_hand": hand,
    })
}

#[test]
fn schema_example_and_history_with_raise() {
    let spots = [
        // the example of SPOT_SCHEMA.md: OOP shoves the turn, IP holds TT
        json!({
            "spot_id": "339977058-turn",
            "rank": 1,
            "solver": turn_spot(json!([{"player": "oop", "action": "bet", "amount_bb": 78.19}]), "ip", "TdTh"),
        }),
        // OOP bets 50% (tree size), IP raises to 55 bb (not in the tree: inserted), OOP decides
        json!({
            "spot_id": "raise-line",
            "solver": turn_spot(json!([
                {"player": "oop", "action": "bet", "amount_bb": 22.9},
                {"player": "ip", "action": "raise", "amount_bb": 55.0}
            ]), "oop", "AhKh"),
        }),
    ];
    let (code, out) = run(&["solve", "--max-iterations", "200"], &jsonl(&spots));
    assert_eq!(code, 0, "{out:?}");

    let r = &out[0];
    assert_eq!(r["spot_id"], "339977058-turn");
    assert_eq!(r["line"], json!(["allin 78.19"]));
    assert_eq!(r["node"]["player"], "ip");
    assert_eq!(
        r["node"]["actions"],
        json!([{"name": "fold", "amount_bb": null}, {"name": "call", "amount_bb": 78.19}])
    );
    assert_eq!(r["node"]["pot_bb"], json!(123.99)); // 45.8 + 78.19
    assert_eq!(r["node"]["to_call_bb"], json!(78.19));
    let s = &r["hero"]["strategy"];
    assert_close(
        &json!(f(&s["fold"]) + f(&s["call"])),
        1.0,
        1e-3,
        "strategy sums to 1",
    );
    let eq = f(&r["hero"]["equity"]);
    assert!((0.0..=1.0).contains(&eq));
    assert!(r.get("inserted_sizes").is_none());

    let r = &out[1];
    assert_eq!(r["line"], json!(["bet 22.9", "raise 55"]));
    assert_eq!(r["inserted_sizes"], json!(["history[1]: raise 55"]));
    assert_eq!(r["node"]["player"], "oop");
    assert_eq!(r["node"]["to_call_bb"], json!(32.1));
    let labels: Vec<&str> = r["hero"]["strategy"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(labels, ["fold", "call", "allin 78.19"]);
}

#[test]
fn batch_skips_null_solver_and_survives_errors() {
    let input = format!(
        "{}\n{}\n{{broken\n{}\n",
        json!({"spot_id": "preflop", "solver": null}),
        json!({"spot_id": "bad-hero", "solver": toy(json!([{"player": "oop", "action": "check"}]), "ip", "AcAd")}),
        json!({"spot_id": "good", "solver": toy(json!([{"player": "oop", "action": "check"}]), "ip", "KhKd")}),
    );
    let (code, out) = run(&["solve"], &input);
    assert_eq!(code, 1, "a failed spot makes the exit code 1");
    assert_eq!(out.len(), 4);
    assert_eq!(
        out[0],
        json!({"spot_id": "preflop", "skipped": "no solver block"})
    );
    assert_eq!(out[1]["spot_id"], "bad-hero");
    assert!(out[1]["error"]
        .as_str()
        .unwrap()
        .contains("not in the ip range"));
    assert_eq!(out[2]["spot_id"], "line-3");
    assert!(out[2]["error"].is_string());
    assert_eq!(out[3]["spot_id"], "good");
    assert!(out[3]["hero"]["strategy"].is_object());
}

#[test]
fn memory_guard_skips_large_spots() {
    let spot = toy(json!([{"player": "oop", "action": "check"}]), "ip", "KhKd");
    let (code, out) = run(
        &["solve", "--max-memory-gb", "0.00000001"],
        &spot.to_string(),
    );
    assert_eq!(code, 1);
    assert!(out[0]["error"]
        .as_str()
        .unwrap()
        .contains("exceeds --max-memory-gb"));
    assert!(f(&out[0]["memory_mb"]) > 0.0);
}

#[test]
fn memory_guard_counts_the_overhead_over_the_estimate() {
    // the toy estimate is far below 16 MB, but the expected peak (estimate + 5 % + 32 MB) is not
    let spot = toy(json!([{"player": "oop", "action": "check"}]), "ip", "KhKd");
    let (code, out) = run(&["solve", "--max-memory-gb", "0.015625"], &spot.to_string());
    assert_eq!(code, 1);
    assert!(f(&out[0]["memory_mb"]) < 16.0);
    assert!(out[0]["error"].as_str().unwrap().contains("expected peak"));

    let (_, out) = run(&["check", "--max-memory-gb", "0.015625"], &spot.to_string());
    assert_eq!(out[0]["memory_mb"]["fits_uncompressed"], json!(false));
    let (_, out) = run(&["check", "--max-memory-gb", "0.04"], &spot.to_string());
    assert_eq!(out[0]["memory_mb"]["fits_uncompressed"], json!(true));
}

#[test]
fn check_validates_without_solving() {
    let spots = [
        json!({"spot_id": "ok", "solver": turn_spot(json!([{"player": "oop", "action": "bet", "amount_bb": 78.19}]), "ip", "TdTh")}),
        json!({"spot_id": "not-hero-turn", "solver": turn_spot(json!([]), "ip", "TdTh")}),
        json!({"spot_id": "skip", "solver": null}),
    ];
    let (code, out) = run(&["check"], &jsonl(&spots));
    assert_eq!(code, 1);
    assert_eq!(out[0]["ok"], json!(true));
    assert!(f(&out[0]["memory_mb"]["uncompressed"]) > 0.0);
    assert_eq!(out[0]["memory_mb"]["fits_uncompressed"], json!(true));
    assert_eq!(out[0]["node"]["player"], "ip");
    assert_eq!(out[1]["ok"], json!(false));
    assert!(out[1]["error"]
        .as_str()
        .unwrap()
        .contains("not the player to act"));
    assert_eq!(out[2]["skipped"], "no solver block");
}

#[test]
fn unreached_opponent_line_is_an_error() {
    // IP holds only air (98s) against OOP's bluff-catchers: betting can only lose, so IP never
    // bets and the node after "check, bet 10" is never reached
    let mut spot = toy(
        json!([
            {"player": "oop", "action": "check"},
            {"player": "ip", "action": "bet", "amount_bb": 10.0}
        ]),
        "oop",
        "QcQd",
    );
    spot["ip_range"] = json!("98s");
    let (code, out) = run(TOY_ARGS, &spot.to_string());
    assert_eq!(code, 1);
    let r = &out[0];
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .contains("ip never takes this line"),
        "{r}"
    );
    assert_eq!(r["node"]["reach"]["ip"], json!(0.0));
    assert!(r.get("hero").is_none());
}

#[test]
fn lock_hero_line_is_a_no_op_when_the_hand_reaches_the_node() {
    let spot = toy(
        json!([
            {"player": "oop", "action": "check"},
            {"player": "ip", "action": "bet", "amount_bb": 10.0}
        ]),
        "oop",
        "QcQd",
    );
    let mut args = TOY_ARGS.to_vec();
    args.push("--lock-hero-line");
    let (code, out) = run(&args, &spot.to_string());
    assert_eq!(code, 0);
    let r = &out[0];
    assert!(r.get("hero_line_locked_nodes").is_none(), "{r}");
    assert_eq!(r["hero"]["reach"], json!(1.0));
    assert_close(
        &r["hero"]["strategy"]["call"],
        0.5,
        0.02,
        "OOP call frequency",
    );
}

/// The spot of `examples/basic.rs`, solved once through the library exactly like the example
/// and once through the CLI with the same settings: the results must agree.
#[test]
fn basic_example_spot_agrees_with_library() {
    let oop_range = "66+,A8s+,A5s-A4s,AJo+,K9s+,KQo,QTs+,JTs,96s+,85s+,75s+,65s,54s";
    let ip_range = "QQ-22,AQs-A2s,ATo+,K5s+,KJo+,Q8s+,J8s+,T7s+,96s+,86s+,75s+,64s+,53s+";

    // library, as in examples/basic.rs
    let card_config = CardConfig {
        range: [oop_range.parse().unwrap(), ip_range.parse().unwrap()],
        flop: flop_from_str("Td9d6h").unwrap(),
        turn: card_from_str("Qc").unwrap(),
        river: NOT_DEALT,
    };
    let bet_sizes = BetSizeOptions::try_from(("60%, e, a", "2.5x")).unwrap();
    let tree_config = TreeConfig {
        initial_state: BoardState::Turn,
        starting_pot: 200,
        effective_stack: 900,
        rake_rate: 0.0,
        rake_cap: 0.0,
        flop_bet_sizes: [bet_sizes.clone(), bet_sizes.clone()],
        turn_bet_sizes: [bet_sizes.clone(), bet_sizes.clone()],
        river_bet_sizes: [bet_sizes.clone(), bet_sizes],
        turn_donk_sizes: None,
        river_donk_sizes: Some(DonkSizeOptions::try_from("50%").unwrap()),
        add_allin_threshold: 1.5,
        force_allin_threshold: 0.15,
        merging_threshold: 0.1,
    };
    let mut game =
        PostFlopGame::with_config(card_config, ActionTree::new(tree_config).unwrap()).unwrap();
    game.allocate_memory(false);
    let exploitability = solve(&mut game, 1000, 200.0 * 0.005, false);
    game.cache_normalized_weights();
    let equity = game.equity(0);
    let ev = game.expected_values(0);
    let weights = game.normalized_weights(0);
    let hand = holes_to_strings(game.private_cards(0)).unwrap()[0].clone();
    assert_eq!(hand, "5c4c");

    // CLI: 1 bb = 100 chips, so pot 2 bb / stack 9 bb are the same 200 / 900 chips
    let spot = json!({
        "spot_id": "basic-rs",
        "solver": {
            "start_street": "turn",
            "board": "Td9d6hQc",
            "oop_range": oop_range,
            "ip_range": ip_range,
            "starting_pot_bb": 2.0,
            "effective_stack_bb": 9.0,
            "bet_sizes": {
                "turn": {"oop": {"bet": "60%, e, a", "raise": "2.5x"}, "ip": {"bet": "60%, e, a", "raise": "2.5x"}},
                "river": {"oop": {"bet": "60%, e, a", "raise": "2.5x"}, "ip": {"bet": "60%, e, a", "raise": "2.5x"}, "donk": "50%"}
            },
            "history": [],
            "hero": "oop",
            "hero_hand": "5c4c"
        }
    });
    let (code, out) = run(
        &[
            "solve",
            "--target-exploitability",
            "0.5",
            "--max-iterations",
            "1000",
        ],
        &spot.to_string(),
    );
    assert_eq!(code, 0, "{out:?}");
    let r = &out[0];

    assert_eq!(
        r["node"]["actions"],
        json!([
            {"name": "check", "amount_bb": null},
            {"name": "bet", "amount_bb": 1.2},
            {"name": "bet", "amount_bb": 2.16},
            {"name": "allin", "amount_bb": 9.0}
        ])
    );
    // multithreaded float sums may differ in the last bits, hence small tolerances
    assert_close(
        &r["exploitability_bb"],
        exploitability as f64 / 100.0,
        1e-3,
        "exploitability",
    );
    assert_close(&r["hero"]["equity"], equity[0] as f64, 1e-3, "5c4c equity");
    assert_close(
        &r["hero"]["ev_total_bb"],
        ev[0] as f64 / 100.0,
        1e-3,
        "5c4c EV",
    );
    assert_close(
        &r["range"]["equity"],
        compute_average(&equity, weights) as f64,
        1e-3,
        "average equity",
    );
    assert_close(
        &r["range"]["ev_total_bb"],
        compute_average(&ev, weights) as f64 / 100.0,
        1e-3,
        "average EV",
    );
}
