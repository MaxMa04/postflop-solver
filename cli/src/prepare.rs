//! Turns a solver block into a game tree: chip scaling, bet sizes, rake, and the `history` line
//! (inserting history sizes that the configured bet sizes do not produce).

use crate::spot::{HistoryEntry, SolverBlock};
use postflop_solver::*;
use serde_json::Value;

/// The library works with integer chips. 1 bb = 100 chips gives a resolution of 0.01 bb.
pub const CHIPS_PER_BB: f64 = 100.0;

/// A history amount matches an existing tree action if it is within this many chips (0.01 bb).
/// Anything further away is inserted into the tree with its exact amount; nothing is ever snapped
/// to a different size.
pub const AMOUNT_TOLERANCE_CHIPS: f64 = 1.0;

pub const PLAYER_NAMES: [&str; 2] = ["oop", "ip"];

/// Tree-building knobs that are not part of the spot format.
#[derive(Debug, Clone, Copy)]
pub struct TreeOptions {
    pub add_allin_threshold: f64,
    pub force_allin_threshold: f64,
    pub merging_threshold: f64,
}

impl Default for TreeOptions {
    fn default() -> Self {
        Self {
            add_allin_threshold: 1.5,
            force_allin_threshold: 0.15,
            merging_threshold: 0.1,
        }
    }
}

/// A spot ready to be solved.
pub struct Prepared {
    /// Game with the tree built, memory not yet allocated.
    pub game: PostFlopGame,
    /// Tree actions from the root to the decision node (one per `history` entry).
    pub line: Vec<Action>,
    /// Available actions at the decision node.
    pub decision_actions: Vec<Action>,
    /// Street commitments `[oop, ip]` in chips at the decision node.
    pub decision_commitments: [i32; 2],
    pub hero: usize,
    pub hero_hand: (Card, Card),
    pub starting_pot: i32,
    pub effective_stack: i32,
    /// History sizes that were not produced by `bet_sizes` and had to be added to the tree.
    pub inserted: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn to_chips(bb: f64) -> i32 {
    (bb * CHIPS_PER_BB).round() as i32
}

pub fn to_bb(chips: f64) -> f64 {
    chips / CHIPS_PER_BB
}

/// Formats a chip amount as bb without trailing zeros ("7.5", "78.19", "10").
pub fn fmt_bb(chips: i32) -> String {
    let s = format!("{:.2}", to_bb(chips as f64));
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Action name as used in the spot format: fold, check, call, bet, raise, allin.
pub fn action_name(action: Action) -> &'static str {
    match action {
        Action::Fold => "fold",
        Action::Check => "check",
        Action::Call => "call",
        Action::Bet(_) => "bet",
        Action::Raise(_) => "raise",
        Action::AllIn(_) => "allin",
        Action::None | Action::Chance(_) => "none",
    }
}

/// The bb amount shown for an action: the player's total street commitment after the action
/// (`call_to` is the amount being called), `None` for fold and check.
pub fn action_amount(action: Action, call_to: i32) -> Option<i32> {
    match action {
        Action::Bet(a) | Action::Raise(a) | Action::AllIn(a) => Some(a),
        Action::Call => Some(call_to),
        _ => None,
    }
}

/// Unique label of an action, used as key in strategy maps ("check", "bet 7.5", "allin 78.19").
pub fn action_label(action: Action) -> String {
    match action {
        Action::Bet(a) | Action::Raise(a) | Action::AllIn(a) => {
            format!("{} {}", action_name(action), fmt_bb(a))
        }
        _ => action_name(action).to_string(),
    }
}

fn parse_street(s: &str) -> Result<(BoardState, usize), String> {
    match s {
        "flop" => Ok((BoardState::Flop, 3)),
        "turn" => Ok((BoardState::Turn, 4)),
        "river" => Ok((BoardState::River, 5)),
        _ => Err(format!(
            "start_street must be flop, turn or river, got `{s}`"
        )),
    }
}

/// Parses concatenated cards such as "Qd2dAs8s" (whitespace is ignored).
pub fn parse_cards(s: &str) -> Result<Vec<Card>, String> {
    let mut chars = s.chars().filter(|c| !c.is_whitespace()).peekable();
    let mut cards = Vec::new();
    while chars.peek().is_some() {
        let card = card_from_chars(&mut chars).map_err(|e| format!("invalid cards `{s}`: {e}"))?;
        if cards.contains(&card) {
            return Err(format!("duplicate card in `{s}`"));
        }
        cards.push(card);
    }
    Ok(cards)
}

fn parse_player(s: &str) -> Result<usize, String> {
    match s {
        "oop" => Ok(0),
        "ip" => Ok(1),
        _ => Err(format!("player must be `oop` or `ip`, got `{s}`")),
    }
}

/// Converts constant sizes ("Nc", "NcMr") from bb to chips; other sizes pass through unchanged.
fn scale_size_string(s: &str) -> Result<String, String> {
    let mut out = Vec::new();
    for token in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        let lower = token.to_ascii_lowercase();
        if let Some(pos) = lower.find('c') {
            let (num, rest) = lower.split_at(pos);
            let bb: f64 = num
                .parse()
                .map_err(|_| format!("invalid constant size `{token}`"))?;
            out.push(format!("{}{}", to_chips(bb), rest));
        } else {
            out.push(token.to_string());
        }
    }
    Ok(out.join(","))
}

fn bet_size_options(bet: &str, raise: &str) -> Result<BetSizeOptions, String> {
    let bet = scale_size_string(bet)?;
    let raise = scale_size_string(raise)?;
    BetSizeOptions::try_from((bet.as_str(), raise.as_str()))
}

const STREETS: [&str; 3] = ["flop", "turn", "river"];

/// Builds the game for a solver block and walks `history` to the decision node.
///
/// Returns every independent problem found before tree building, so `check` can report them all.
pub fn prepare(value: &Value, opts: &TreeOptions) -> Result<Prepared, Vec<String>> {
    let (block, mut warnings) = SolverBlock::from_value(value).map_err(|e| vec![e])?;
    let mut errors = Vec::new();

    let street = parse_street(&block.start_street)
        .map_err(|e| errors.push(e))
        .ok();

    let board = match parse_cards(&block.board) {
        Ok(board) => {
            if let Some((_, n)) = street {
                if board.len() != n {
                    errors.push(format!(
                        "board `{}` has {} cards, {} needs {n}",
                        block.board,
                        board.len(),
                        block.start_street
                    ));
                }
            }
            Some(board)
        }
        Err(e) => {
            errors.push(format!("board: {e}"));
            None
        }
    };
    let board_mask: u64 = board
        .as_ref()
        .map_or(0, |b| b.iter().fold(0, |m, &c| m | (1u64 << c)));

    let mut ranges: [Option<Range>; 2] = [None, None];
    for (player, text) in [&block.oop_range, &block.ip_range].into_iter().enumerate() {
        let name = PLAYER_NAMES[player];
        match text.parse::<Range>() {
            Ok(range) => {
                if range.get_hands_weights(board_mask).0.is_empty() {
                    errors.push(format!(
                        "{name}_range has no combos left after removing the board cards"
                    ));
                } else {
                    ranges[player] = Some(range);
                }
            }
            Err(e) => errors.push(format!("{name}_range: {e}")),
        }
    }

    let hero = parse_player(&block.hero)
        .map_err(|e| errors.push(format!("hero: {e}")))
        .ok();

    let hero_hand = match parse_cards(&block.hero_hand) {
        Ok(cards) if cards.len() == 2 => {
            let hand = (cards[0].min(cards[1]), cards[0].max(cards[1]));
            if board_mask & ((1u64 << hand.0) | (1u64 << hand.1)) != 0 {
                errors.push(format!(
                    "hero_hand `{}` shares a card with the board",
                    block.hero_hand
                ));
            } else if let Some((h, range)) = hero.and_then(|h| ranges[h].as_ref().map(|r| (h, r))) {
                if range.get_weight_by_cards(hand.0, hand.1) <= 0.0 {
                    errors.push(format!(
                        "hero_hand `{}` is not in the {} range (weight 0)",
                        block.hero_hand, PLAYER_NAMES[h]
                    ));
                }
            }
            Some(hand)
        }
        Ok(cards) => {
            errors.push(format!(
                "hero_hand must be exactly 2 cards, got {}",
                cards.len()
            ));
            None
        }
        Err(e) => {
            errors.push(format!("hero_hand: {e}"));
            None
        }
    };

    let mut amount = |name: &str, bb: f64| -> i32 {
        if !bb.is_finite() || bb <= 0.0 {
            errors.push(format!("{name} must be positive, got {bb}"));
            return 0;
        }
        let chips = bb * CHIPS_PER_BB;
        if (chips - chips.round()).abs() > 1e-6 {
            warnings.push(format!(
                "{name} {bb} rounded to {} bb",
                fmt_bb(chips.round() as i32)
            ));
        }
        chips.round() as i32
    };
    let starting_pot = amount("starting_pot_bb", block.starting_pot_bb);
    let effective_stack = amount("effective_stack_bb", block.effective_stack_bb);

    if !(0.0..=1.0).contains(&block.rake_rate) {
        errors.push(format!(
            "rake_rate must be between 0 and 1, got {}",
            block.rake_rate
        ));
    }
    if block.rake_cap_bb.is_nan() || block.rake_cap_bb < 0.0 {
        errors.push(format!(
            "rake_cap_bb must be >= 0, got {}",
            block.rake_cap_bb
        ));
    }
    let rake_cap = rake_cap_chips(
        block.rake_rate,
        block.rake_cap_bb,
        starting_pot,
        effective_stack,
    );

    let mut sizes: [[BetSizeOptions; 2]; 3] = Default::default();
    let mut donk: [Option<DonkSizeOptions>; 3] = [None, None, None];
    if let Some((state, _)) = street {
        for key in block.bet_sizes.keys() {
            match STREETS.iter().position(|s| s == key) {
                Some(i) if i < state as usize => warnings.push(format!(
                    "bet_sizes.{key} ignored: the tree starts on the {}",
                    block.start_street
                )),
                Some(_) => {}
                None => warnings.push(format!("unknown street `{key}` in bet_sizes ignored")),
            }
        }
        for (i, name) in STREETS.iter().enumerate().skip(state as usize) {
            let Some(street_sizes) = block.bet_sizes.get(*name) else {
                errors.push(format!(
                    "bet_sizes.{name} is missing (needed for every street from start_street on)"
                ));
                continue;
            };
            for (player, ps) in [&street_sizes.oop, &street_sizes.ip]
                .into_iter()
                .enumerate()
            {
                match bet_size_options(&ps.bet, &ps.raise) {
                    Ok(opts) => sizes[i][player] = opts,
                    Err(e) => {
                        errors.push(format!("bet_sizes.{name}.{}: {e}", PLAYER_NAMES[player]))
                    }
                }
            }
            if let Some(d) = &street_sizes.donk {
                if i == 0 {
                    errors.push(
                        "bet_sizes.flop.donk: donk sizes exist only for turn and river".into(),
                    );
                } else {
                    match scale_size_string(d).and_then(|d| DonkSizeOptions::try_from(d.as_str())) {
                        Ok(opts) => donk[i] = Some(opts),
                        Err(e) => errors.push(format!("bet_sizes.{name}.donk: {e}")),
                    }
                }
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }
    let (state, _) = street.unwrap();
    let board = board.unwrap();
    let hero = hero.unwrap();
    let hero_hand = hero_hand.unwrap();
    let [Some(oop_range), Some(ip_range)] = ranges else {
        unreachable!("range errors were reported above")
    };
    let [flop_sizes, turn_sizes, river_sizes] = sizes;
    let [_, turn_donk, river_donk] = donk;

    let config = TreeConfig {
        initial_state: state,
        starting_pot,
        effective_stack,
        rake_rate: block.rake_rate,
        rake_cap,
        flop_bet_sizes: flop_sizes,
        turn_bet_sizes: turn_sizes,
        river_bet_sizes: river_sizes,
        turn_donk_sizes: turn_donk,
        river_donk_sizes: river_donk,
        add_allin_threshold: opts.add_allin_threshold,
        force_allin_threshold: opts.force_allin_threshold,
        merging_threshold: opts.merging_threshold,
    };
    let mut tree = ActionTree::new(config).map_err(|e| vec![format!("tree config: {e}")])?;

    let walk = walk_history(
        &mut tree,
        &block.history,
        effective_stack,
        &block.start_street,
    )
    .map_err(|e| vec![e])?;
    warnings.extend(walk.warnings);

    if tree.is_terminal_node() {
        return Err(vec![
            "history ends the hand (fold, or call that closes the river); there is no decision left"
                .to_string(),
        ]);
    }
    if tree.is_chance_node() {
        return Err(vec![format!(
            "history closes the {} betting round; the decision must be on start_street",
            block.start_street
        )]);
    }
    let to_act = block.history.len() % 2;
    if to_act != hero {
        return Err(vec![format!(
            "hero ({}) is not the player to act after history; {} is",
            PLAYER_NAMES[hero], PLAYER_NAMES[to_act]
        )]);
    }
    let decision_actions = tree.available_actions().to_vec();

    let card_config = CardConfig {
        range: [oop_range, ip_range],
        flop: [board[0], board[1], board[2]],
        turn: board.get(3).copied().unwrap_or(NOT_DEALT),
        river: board.get(4).copied().unwrap_or(NOT_DEALT),
    };
    let game = PostFlopGame::with_config(card_config, tree).map_err(|e| vec![e])?;
    if !game.private_cards(hero).contains(&hero_hand) {
        return Err(vec![format!(
            "hero_hand `{}` is not among the {} hands of the game",
            block.hero_hand, PLAYER_NAMES[hero]
        )]);
    }

    Ok(Prepared {
        game,
        line: walk.line,
        decision_actions,
        decision_commitments: walk.commitments,
        hero,
        hero_hand,
        starting_pot,
        effective_stack,
        inserted: walk.inserted,
        warnings,
    })
}

/// Rake cap in chips. In the spot format `rake_cap_bb = 0` means "no cap", while the library
/// treats a cap of 0 as "no rake"; so "no cap" becomes the largest possible pot, which the rake
/// (a fraction of the pot) can never exceed.
pub fn rake_cap_chips(rake_rate: f64, rake_cap_bb: f64, starting_pot: i32, stack: i32) -> f64 {
    if rake_rate > 0.0 && rake_cap_bb == 0.0 {
        starting_pot as f64 + 2.0 * stack as f64
    } else {
        rake_cap_bb * CHIPS_PER_BB
    }
}

struct Walk {
    line: Vec<Action>,
    commitments: [i32; 2],
    inserted: Vec<String>,
    warnings: Vec<String>,
}

fn walk_history(
    tree: &mut ActionTree,
    history: &[HistoryEntry],
    stack: i32,
    street: &str,
) -> Result<Walk, String> {
    let mut walk = Walk {
        line: Vec::new(),
        commitments: [0, 0],
        inserted: Vec::new(),
        warnings: Vec::new(),
    };

    for (i, entry) in history.iter().enumerate() {
        let at = format!("history[{i}]");
        if tree.is_terminal_node() {
            return Err(format!("{at}: the hand is already over"));
        }
        if tree.is_chance_node() {
            return Err(format!(
                "{at}: the {street} betting round is already closed; history must stay on start_street"
            ));
        }
        let player = parse_player(&entry.player).map_err(|e| format!("{at}: {e}"))?;
        let expected = i % 2;
        if player != expected {
            return Err(format!(
                "{at}: {} cannot act here, it is {}'s turn",
                PLAYER_NAMES[player], PLAYER_NAMES[expected]
            ));
        }
        let opponent = player ^ 1;
        let facing = walk.commitments[opponent] - walk.commitments[player];
        let available = tree.available_actions().to_vec();
        let kind = entry.action.to_ascii_lowercase();

        if matches!(kind.as_str(), "fold" | "check" | "call") {
            if let Some(bb) = entry.amount_bb {
                let call_ok = kind == "call"
                    && (bb * CHIPS_PER_BB - walk.commitments[opponent] as f64).abs()
                        <= AMOUNT_TOLERANCE_CHIPS;
                if kind == "call" && !call_ok {
                    return Err(format!(
                        "{at}: call amount {bb} bb does not match the bet to call ({} bb street total)",
                        fmt_bb(walk.commitments[opponent])
                    ));
                }
                if kind != "call" {
                    walk.warnings
                        .push(format!("{at}: amount_bb is ignored for {kind}"));
                }
            }
        }

        let action = match kind.as_str() {
            "fold" | "call" if facing <= 0 => {
                return Err(format!(
                    "{at}: cannot {kind}, there is no bet to face (use check or bet)"
                ));
            }
            "check" if facing > 0 => {
                return Err(format!(
                    "{at}: cannot check facing a bet ({} bb to call)",
                    fmt_bb(facing)
                ));
            }
            "fold" => Action::Fold,
            "call" => Action::Call,
            "check" => Action::Check,
            "bet" if facing > 0 => {
                return Err(format!(
                    "{at}: `bet` while facing a bet of {} bb; use `raise`",
                    fmt_bb(walk.commitments[opponent])
                ));
            }
            "raise" if facing <= 0 => {
                return Err(format!("{at}: `raise` without a bet to raise; use `bet`"));
            }
            "bet" | "raise" | "allin" | "all-in" => {
                resolve_aggressive(tree, &available, entry, facing > 0, stack, &at, &mut walk)?
            }
            other => {
                return Err(format!(
                    "{at}: unknown action `{other}` (fold, check, call, bet, raise, allin)"
                ));
            }
        };

        if !tree.available_actions().contains(&action) {
            return Err(format!(
                "{at}: {} is not available here",
                action_label(action)
            ));
        }
        tree.play(action).map_err(|e| format!("{at}: {e}"))?;
        walk.line.push(action);
        match action {
            Action::Call => walk.commitments[player] = walk.commitments[opponent],
            Action::Bet(a) | Action::Raise(a) | Action::AllIn(a) => walk.commitments[player] = a,
            _ => {}
        }
    }
    Ok(walk)
}

/// Finds the tree action for a bet/raise/allin of the history, inserting it if necessary.
fn resolve_aggressive(
    tree: &mut ActionTree,
    available: &[Action],
    entry: &HistoryEntry,
    facing: bool,
    stack: i32,
    at: &str,
    walk: &mut Walk,
) -> Result<Action, String> {
    let kind = entry.action.to_ascii_lowercase();
    let is_allin = kind == "allin" || kind == "all-in";
    let target = match entry.amount_bb {
        Some(bb) if bb.is_finite() && bb > 0.0 => bb * CHIPS_PER_BB,
        Some(bb) => return Err(format!("{at}: amount_bb must be positive, got {bb}")),
        None if is_allin => stack as f64,
        None => {
            return Err(format!(
                "{at}: {kind} needs amount_bb (total on the street)"
            ))
        }
    };
    let target_bb = fmt_bb(target.round() as i32);

    if target > stack as f64 + AMOUNT_TOLERANCE_CHIPS {
        return Err(format!(
            "{at}: {kind} to {target_bb} bb exceeds the effective stack of {} bb",
            fmt_bb(stack)
        ));
    }

    let closest = available
        .iter()
        .filter_map(|&a| match a {
            Action::Bet(x) | Action::Raise(x) | Action::AllIn(x) => {
                Some((a, (x as f64 - target).abs()))
            }
            _ => None,
        })
        .filter(|&(_, d)| d <= AMOUNT_TOLERANCE_CHIPS)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((action, _)) = closest {
        return Ok(action);
    }

    let action = if (target - stack as f64).abs() <= AMOUNT_TOLERANCE_CHIPS {
        Action::AllIn(stack)
    } else if is_allin {
        return Err(format!(
            "{at}: allin to {target_bb} bb does not match the effective stack of {} bb",
            fmt_bb(stack)
        ));
    } else {
        let chips = target.round() as i32;
        if facing {
            Action::Raise(chips)
        } else {
            Action::Bet(chips)
        }
    };

    tree.add_action(action).map_err(|e| {
        format!(
            "{at}: cannot add {kind} to {target_bb} bb to the tree: {e} (amounts in chips, 1 bb = {CHIPS_PER_BB} chips)"
        )
    })?;
    walk.inserted
        .push(format!("{at}: {}", action_label(action)));
    Ok(action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn_spot() -> Value {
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
            "history": [{"player": "oop", "action": "bet", "amount_bb": 78.19}],
            "hero": "ip",
            "hero_hand": "TdTh"
        })
    }

    fn prep(v: &Value) -> Prepared {
        match prepare(v, &TreeOptions::default()) {
            Ok(p) => p,
            Err(e) => panic!("prepare failed: {e:?}"),
        }
    }

    fn prep_err(v: &Value) -> String {
        match prepare(v, &TreeOptions::default()) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.join("; "),
        }
    }

    #[test]
    fn chip_scaling() {
        assert_eq!(to_chips(45.8), 4580);
        assert_eq!(to_chips(78.19), 7819);
        assert_eq!(to_chips(0.01), 1);
        assert_eq!(fmt_bb(7819), "78.19");
        assert_eq!(fmt_bb(750), "7.5");
        assert_eq!(fmt_bb(1000), "10");

        let p = prep(&turn_spot());
        assert_eq!(p.starting_pot, 4580);
        assert_eq!(p.effective_stack, 7819);
        let cfg = p.game.tree_config();
        assert_eq!(cfg.starting_pot, 4580);
        assert_eq!(cfg.effective_stack, 7819);
    }

    #[test]
    fn schema_example_allin_is_found_in_tree() {
        let p = prep(&turn_spot());
        assert_eq!(p.line, vec![Action::AllIn(7819)]);
        assert!(p.inserted.is_empty());
        assert_eq!(p.decision_actions, vec![Action::Fold, Action::Call]);
        assert_eq!(p.decision_commitments, [7819, 0]);
        assert_eq!(p.hero, 1);
    }

    #[test]
    fn rake_handling() {
        let p = prep(&turn_spot());
        assert_eq!(p.game.tree_config().rake_rate, 0.05);
        assert_eq!(p.game.tree_config().rake_cap, 300.0);

        // rake_cap_bb = 0 means "no cap" in the spot format (library: cap 0 = no rake)
        let mut v = turn_spot();
        v["rake_cap_bb"] = json!(0.0);
        let cap = prep(&v).game.tree_config().rake_cap;
        assert!(
            cap >= 4580.0 + 2.0 * 7819.0,
            "cap {cap} must exceed any pot"
        );

        // no rake at all
        v["rake_rate"] = json!(0.0);
        assert_eq!(prep(&v).game.tree_config().rake_cap, 0.0);

        v["rake_rate"] = json!(1.5);
        assert!(prep_err(&v).contains("rake_rate"));
    }

    #[test]
    fn history_with_raise_inserts_exact_sizes() {
        let mut v = turn_spot();
        // OOP bets 50% pot (22.9 bb, in the tree), IP raises to 55 bb (not in the tree)
        v["history"] = json!([
            {"player": "oop", "action": "bet", "amount_bb": 22.9},
            {"player": "ip", "action": "raise", "amount_bb": 55.0}
        ]);
        v["hero"] = json!("oop");
        v["hero_hand"] = json!("AhAc");
        let p = prep(&v);
        assert_eq!(p.line, vec![Action::Bet(2290), Action::Raise(5500)]);
        assert_eq!(p.inserted, vec!["history[1]: raise 55".to_string()]);
        assert_eq!(p.decision_commitments, [2290, 5500]);
        assert!(p.decision_actions.contains(&Action::Call));
        assert!(p.decision_actions.contains(&Action::AllIn(7819)));
    }

    #[test]
    fn history_size_within_tolerance_uses_tree_size() {
        let mut v = turn_spot();
        // tree has 50% = 22.90 bb; 22.91 is within 0.01 bb
        v["history"] = json!([{"player": "oop", "action": "bet", "amount_bb": 22.91}]);
        let p = prep(&v);
        assert_eq!(p.line, vec![Action::Bet(2290)]);
        assert!(p.inserted.is_empty());

        // 22.95 is not: it is inserted exactly, never snapped
        v["history"] = json!([{"player": "oop", "action": "bet", "amount_bb": 22.95}]);
        let p = prep(&v);
        assert_eq!(p.line, vec![Action::Bet(2295)]);
        assert_eq!(p.inserted.len(), 1);
    }

    #[test]
    fn history_errors() {
        let mut v = turn_spot();
        v["history"] = json!([{"player": "oop", "action": "bet", "amount_bb": 90.0}]);
        assert!(prep_err(&v).contains("exceeds the effective stack"));

        v["history"] = json!([{"player": "ip", "action": "check"}]);
        assert!(prep_err(&v).contains("it is oop's turn"));

        v["history"] = json!([{"player": "oop", "action": "raise", "amount_bb": 10.0}]);
        assert!(prep_err(&v).contains("use `bet`"));

        v["history"] = json!([
            {"player": "oop", "action": "bet", "amount_bb": 22.9},
            {"player": "ip", "action": "check"}
        ]);
        assert!(prep_err(&v).contains("cannot check facing a bet"));

        v["history"] = json!([
            {"player": "oop", "action": "bet", "amount_bb": 22.9},
            {"player": "ip", "action": "raise", "amount_bb": 30.0}
        ]);
        let err = prep_err(&v);
        assert!(err.contains("cannot add raise to 30 bb"), "{err}");

        // hero is not the player to act
        v["history"] = json!([]);
        assert!(prep_err(&v).contains("not the player to act"));

        // the call closes the turn
        v["history"] = json!([
            {"player": "oop", "action": "bet", "amount_bb": 22.9},
            {"player": "ip", "action": "call"}
        ]);
        v["hero"] = json!("oop");
        v["hero_hand"] = json!("AhAc");
        assert!(prep_err(&v).contains("closes the turn betting round"));
    }

    #[test]
    fn card_and_range_validation_collects_all_errors() {
        let mut v = turn_spot();
        v["board"] = json!("Qd2dAs");
        v["oop_range"] = json!("QQ+,XYZ");
        v["hero_hand"] = json!("AsKs");
        let err = prep_err(&v);
        assert!(err.contains("needs 4"), "{err}");
        assert!(err.contains("oop_range"), "{err}");

        let mut v = turn_spot();
        v["hero_hand"] = json!("9c9d");
        assert!(prep_err(&v).contains("not in the ip range"));

        let mut v = turn_spot();
        v["hero_hand"] = json!("QdJd");
        assert!(prep_err(&v).contains("shares a card with the board"));

        let mut v = turn_spot();
        v["bet_sizes"].as_object_mut().unwrap().remove("river");
        assert!(prep_err(&v).contains("bet_sizes.river is missing"));
    }

    #[test]
    fn constant_sizes_are_bb() {
        assert_eq!(scale_size_string("50%, 2.5c, a").unwrap(), "50%,250c,a");
        assert_eq!(scale_size_string("2c3r").unwrap(), "200c3r");
        assert_eq!(scale_size_string("").unwrap(), "");
    }
}
