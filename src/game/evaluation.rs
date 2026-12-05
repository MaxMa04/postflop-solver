use super::*;
use crate::sliceop::*;
use std::mem::MaybeUninit;

/// Maximum number of private hands of a player (all two-card combinations).
const MAX_PRIVATE_HANDS: usize = 52 * 51 / 2;

/// Returns the reach of the opponent hand identical to the player's hand (`same_i`, or `u16::MAX`
/// when the opponent has no identical hand) without a branch.
///
/// # Safety
/// `cfreach` must not be empty, and `same_i` must be `u16::MAX` or a valid index.
#[inline]
unsafe fn same_hand_reach(cfreach: &[f32], same_i: u16) -> f64 {
    let reach = *cfreach.get_unchecked((same_i as usize).min(cfreach.len() - 1));
    if same_i == u16::MAX {
        0.0
    } else {
        reach as f64
    }
}

/// Sums the reach of the opponent hands `indices` (`cfreach`), in total (returned) and per card
/// (`cfreach_minus`, which must be zero).
///
/// The hands are sorted by their first card, so consecutive hands mostly share `c1`: its reach is
/// summed in a register and added to `cfreach_minus` once per run, which avoids a store-to-load
/// dependency between consecutive iterations. Zero reach is skipped for the same reason.
#[inline]
fn sum_reach_by_card(
    cfreach_minus: &mut [f64; 52],
    indices: &[u16],
    cards: &[(Card, Card)],
    cfreach: &[f32],
) -> f64 {
    let mut cfreach_sum = 0.0;
    let mut run_card = 0;
    let mut run_sum = 0.0;
    for &i in indices {
        unsafe {
            let cfreach_i = *cfreach.get_unchecked(i as usize);
            if cfreach_i != 0.0 {
                let (c1, c2) = *cards.get_unchecked(i as usize);
                let cfreach_i = cfreach_i as f64;
                cfreach_sum += cfreach_i;
                if c1 != run_card {
                    *cfreach_minus.get_unchecked_mut(run_card as usize) += run_sum;
                    run_card = c1;
                    run_sum = 0.0;
                }
                run_sum += cfreach_i;
                *cfreach_minus.get_unchecked_mut(c2 as usize) += cfreach_i;
            }
        }
    }
    cfreach_minus[run_card as usize] += run_sum;
    cfreach_sum
}

#[inline]
fn min(x: f64, y: f64) -> f64 {
    if x < y {
        x
    } else {
        y
    }
}

impl PostFlopGame {
    pub(super) fn evaluate_internal(
        &self,
        result: &mut [MaybeUninit<f32>],
        node: &PostFlopNode,
        player: usize,
        cfreach: &[f32],
    ) {
        let pot = (self.tree_config.starting_pot + 2 * node.amount) as f64;
        let half_pot = 0.5 * pot;
        let rake = min(pot * self.tree_config.rake_rate, self.tree_config.rake_cap);
        let amount_win = (half_pot - rake) / self.num_combinations;
        let amount_lose = -half_pot / self.num_combinations;

        let player_cards = &self.private_cards[player];
        let opponent_cards = &self.private_cards[player ^ 1];

        let mut cfreach_sum = 0.0;
        let mut cfreach_minus = [0.0; 52];

        result.iter_mut().for_each(|v| {
            v.write(0.0);
        });

        let result = unsafe { &mut *(result as *mut _ as *mut [f32]) };

        // someone folded
        if node.player & PLAYER_FOLD_FLAG == PLAYER_FOLD_FLAG {
            let folded_player = node.player & PLAYER_MASK;
            let payoff = if folded_player as usize != player {
                amount_win
            } else {
                amount_lose
            };

            let valid_indices = if node.river != NOT_DEALT {
                &self.valid_indices_river[card_pair_to_index(node.turn, node.river)]
            } else if node.turn != NOT_DEALT {
                &self.valid_indices_turn[node.turn as usize]
            } else {
                &self.valid_indices_flop
            };

            cfreach_sum = sum_reach_by_card(
                &mut cfreach_minus,
                &valid_indices[player ^ 1],
                opponent_cards,
                cfreach,
            );

            if cfreach_sum == 0.0 {
                return;
            }

            let player_indices = &valid_indices[player];
            let same_hand_index = &self.same_hand_index[player];
            for &i in player_indices {
                unsafe {
                    let (c1, c2) = *player_cards.get_unchecked(i as usize);
                    let same_i = *same_hand_index.get_unchecked(i as usize);
                    let cfreach_same = same_hand_reach(cfreach, same_i);
                    // inclusion-exclusion principle
                    let cfreach = cfreach_sum + cfreach_same
                        - *cfreach_minus.get_unchecked(c1 as usize)
                        - *cfreach_minus.get_unchecked(c2 as usize);
                    *result.get_unchecked_mut(i as usize) = (payoff * cfreach) as f32;
                }
            }
        }
        // showdown (optimized for no rake; 2-pass)
        else if rake == 0.0 {
            let pair_index = card_pair_to_index(node.turn, node.river);
            let hand_strength = &self.hand_strength[pair_index];
            let player_strength = &hand_strength[player];
            let opponent_strength = &hand_strength[player ^ 1];

            let valid_player_strength = &player_strength[1..player_strength.len() - 1];
            let mut i = 1;

            for &StrengthItem { strength, index } in valid_player_strength {
                unsafe {
                    while opponent_strength.get_unchecked(i).strength < strength {
                        let opponent_index = opponent_strength.get_unchecked(i).index as usize;
                        let cfreach_i = *cfreach.get_unchecked(opponent_index);
                        if cfreach_i != 0.0 {
                            let (c1, c2) = *opponent_cards.get_unchecked(opponent_index);
                            let cfreach_i_f64 = cfreach_i as f64;
                            cfreach_sum += cfreach_i_f64;
                            *cfreach_minus.get_unchecked_mut(c1 as usize) += cfreach_i_f64;
                            *cfreach_minus.get_unchecked_mut(c2 as usize) += cfreach_i_f64;
                        }
                        i += 1;
                    }
                    let (c1, c2) = *player_cards.get_unchecked(index as usize);
                    let cfreach = cfreach_sum
                        - cfreach_minus.get_unchecked(c1 as usize)
                        - cfreach_minus.get_unchecked(c2 as usize);
                    *result.get_unchecked_mut(index as usize) = (amount_win * cfreach) as f32;
                }
            }

            cfreach_sum = 0.0;
            cfreach_minus.fill(0.0);
            i = opponent_strength.len() - 2;

            for &StrengthItem { strength, index } in valid_player_strength.iter().rev() {
                unsafe {
                    while opponent_strength.get_unchecked(i).strength > strength {
                        let opponent_index = opponent_strength.get_unchecked(i).index as usize;
                        let cfreach_i = *cfreach.get_unchecked(opponent_index);
                        if cfreach_i != 0.0 {
                            let (c1, c2) = *opponent_cards.get_unchecked(opponent_index);
                            let cfreach_i_f64 = cfreach_i as f64;
                            cfreach_sum += cfreach_i_f64;
                            *cfreach_minus.get_unchecked_mut(c1 as usize) += cfreach_i_f64;
                            *cfreach_minus.get_unchecked_mut(c2 as usize) += cfreach_i_f64;
                        }
                        i -= 1;
                    }
                    let (c1, c2) = *player_cards.get_unchecked(index as usize);
                    let cfreach = cfreach_sum
                        - cfreach_minus.get_unchecked(c1 as usize)
                        - cfreach_minus.get_unchecked(c2 as usize);
                    *result.get_unchecked_mut(index as usize) += (amount_lose * cfreach) as f32;
                }
            }
        }
        // showdown (raked)
        else {
            let pair_index = card_pair_to_index(node.turn, node.river);
            let valid_indices = &self.valid_indices_river[pair_index];
            let amounts = (amount_win, amount_lose, -0.5 * rake / self.num_combinations);
            // The fused variant needs an extra pass over the player hands, the other one an extra
            // pass over the opponent hands: do the extra pass over the smaller range.
            if valid_indices[player].len() <= valid_indices[player ^ 1].len() {
                self.evaluate_showdown_raked::<false>(result, node, player, cfreach, amounts);
            } else {
                self.evaluate_showdown_raked::<true>(result, node, player, cfreach, amounts);
            }
        }
    }

    /// Raked showdown. The opponent hands are visited in strength order: `win` accumulates the
    /// ones weaker than the current strength, `tie` only the ones of exactly the current strength.
    /// When the strength increases, the tie group is moved into `win` and cleared, so no 52-element
    /// arrays are copied.
    ///
    /// The "lose" term needs the total reach. With `TOTAL_FIRST`, it is summed in a separate pass
    /// over the opponent hands first; otherwise `win` is completed to the total after the pass and
    /// the lose term is added in a second (gather-only) pass over the player hands.
    ///
    /// `result` must be zero-initialized.
    fn evaluate_showdown_raked<const TOTAL_FIRST: bool>(
        &self,
        result: &mut [f32],
        node: &PostFlopNode,
        player: usize,
        cfreach: &[f32],
        (amount_win, amount_lose, amount_tie): (f64, f64, f64),
    ) {
        let player_cards = &self.private_cards[player];
        let opponent_cards = &self.private_cards[player ^ 1];
        let same_hand_index = &self.same_hand_index[player];

        let pair_index = card_pair_to_index(node.turn, node.river);
        let hand_strength = &self.hand_strength[pair_index];
        let player_strength = &hand_strength[player];
        let opponent_strength = &hand_strength[player ^ 1];

        let valid_player_strength = &player_strength[1..player_strength.len() - 1];
        let opponent_end = opponent_strength.len() - 1;

        let mut cfreach_minus_total = [0.0; 52];
        let cfreach_sum_total = if TOTAL_FIRST {
            let indices = &self.valid_indices_river[pair_index][player ^ 1];
            sum_reach_by_card(&mut cfreach_minus_total, indices, opponent_cards, cfreach)
        } else {
            // any nonzero reach (also of hands blocked by the board, which only costs time)
            f64::from(u8::from(
                cfreach.iter().fold(0, |acc, &x| acc | x.to_bits()) != 0,
            ))
        };

        // all-zero reach: every counterfactual value is zero (already written)
        if cfreach_sum_total == 0.0 {
            return;
        }

        let mut cfreach_sum_win = 0.0;
        let mut cfreach_sum_tie = 0.0;
        let mut cfreach_minus_win = [0.0; 52];
        let mut cfreach_minus_tie = [0.0; 52];

        // values without the "lose" term (only used without `TOTAL_FIRST`)
        let mut partial = [MaybeUninit::<f64>::uninit(); MAX_PRIVATE_HANDS];
        let partial = &mut partial[..valid_player_strength.len()];

        let mut i = 1;
        let mut j = 1;
        let mut prev_strength = 0; // strength is always > 0

        macro_rules! add_opponent {
            ($k:expr, $sum:ident, $minus:ident) => {{
                let opponent_index = opponent_strength.get_unchecked($k).index as usize;
                let (c1, c2) = *opponent_cards.get_unchecked(opponent_index);
                let cfreach_k = *cfreach.get_unchecked(opponent_index);
                // skipping zero reach shortens the store-to-load dependency chains
                if cfreach_k != 0.0 {
                    let cfreach_k = cfreach_k as f64;
                    $sum += cfreach_k;
                    *$minus.get_unchecked_mut(c1 as usize) += cfreach_k;
                    *$minus.get_unchecked_mut(c2 as usize) += cfreach_k;
                }
            }};
        }

        macro_rules! flush_tie_group {
            () => {{
                while i < j {
                    let opponent_index = opponent_strength.get_unchecked(i).index as usize;
                    let (c1, c2) = *opponent_cards.get_unchecked(opponent_index);
                    let cfreach_i = *cfreach.get_unchecked(opponent_index);
                    if cfreach_i != 0.0 {
                        let cfreach_i = cfreach_i as f64;
                        cfreach_sum_win += cfreach_i;
                        *cfreach_minus_win.get_unchecked_mut(c1 as usize) += cfreach_i;
                        *cfreach_minus_win.get_unchecked_mut(c2 as usize) += cfreach_i;
                        *cfreach_minus_tie.get_unchecked_mut(c1 as usize) = 0.0;
                        *cfreach_minus_tie.get_unchecked_mut(c2 as usize) = 0.0;
                    }
                    i += 1;
                }
            }};
        }

        for (&StrengthItem { strength, index }, partial) in
            valid_player_strength.iter().zip(partial.iter_mut())
        {
            unsafe {
                if strength > prev_strength {
                    prev_strength = strength;
                    flush_tie_group!();
                    cfreach_sum_tie = 0.0;

                    while opponent_strength.get_unchecked(i).strength < strength {
                        add_opponent!(i, cfreach_sum_win, cfreach_minus_win);
                        i += 1;
                    }

                    j = i;
                    while opponent_strength.get_unchecked(j).strength == strength {
                        add_opponent!(j, cfreach_sum_tie, cfreach_minus_tie);
                        j += 1;
                    }
                }

                let (c1, c2) = *player_cards.get_unchecked(index as usize);
                let cfreach_win = cfreach_sum_win
                    - cfreach_minus_win.get_unchecked(c1 as usize)
                    - cfreach_minus_win.get_unchecked(c2 as usize);
                let cfreach_tie_only = cfreach_sum_tie
                    - cfreach_minus_tie.get_unchecked(c1 as usize)
                    - cfreach_minus_tie.get_unchecked(c2 as usize);
                let cfreach_tie = cfreach_win + cfreach_tie_only;
                let same_i = *same_hand_index.get_unchecked(index as usize);
                let cfreach_same = same_hand_reach(cfreach, same_i);

                let cfvalue_win_tie = amount_win * cfreach_win
                    + amount_tie * (cfreach_tie - cfreach_win + cfreach_same);
                if TOTAL_FIRST {
                    let cfreach_total = cfreach_sum_total
                        - cfreach_minus_total.get_unchecked(c1 as usize)
                        - cfreach_minus_total.get_unchecked(c2 as usize);
                    *result.get_unchecked_mut(index as usize) =
                        (cfvalue_win_tie + amount_lose * (cfreach_total - cfreach_tie)) as f32;
                } else {
                    partial.write(cfvalue_win_tie - amount_lose * cfreach_tie);
                }
            }
        }

        if TOTAL_FIRST {
            return;
        }

        // complete `win` to the total reach with the remaining (stronger) opponent hands
        unsafe {
            flush_tie_group!();
            while i < opponent_end {
                add_opponent!(i, cfreach_sum_win, cfreach_minus_win);
                i += 1;
            }
        }

        for (&StrengthItem { index, .. }, partial) in
            valid_player_strength.iter().zip(partial.iter())
        {
            unsafe {
                let (c1, c2) = *player_cards.get_unchecked(index as usize);
                let cfreach_total = cfreach_sum_win
                    - cfreach_minus_win.get_unchecked(c1 as usize)
                    - cfreach_minus_win.get_unchecked(c2 as usize);
                *result.get_unchecked_mut(index as usize) =
                    (partial.assume_init() + amount_lose * cfreach_total) as f32;
            }
        }
    }

    pub(super) fn evaluate_internal_bunching(
        &self,
        result: &mut [MaybeUninit<f32>],
        node: &PostFlopNode,
        player: usize,
        cfreach: &[f32],
    ) {
        let pot = (self.tree_config.starting_pot + 2 * node.amount) as f64;
        let half_pot = 0.5 * pot;
        let rake = min(pot * self.tree_config.rake_rate, self.tree_config.rake_cap);
        let amount_win = ((half_pot - rake) / self.bunching_num_combinations) as f32;
        let amount_lose = (-half_pot / self.bunching_num_combinations) as f32;
        let amount_tie = (-0.5 * rake / self.bunching_num_combinations) as f32;
        let opponent_len = self.private_cards[player ^ 1].len();

        // someone folded
        if node.player & PLAYER_FOLD_FLAG == PLAYER_FOLD_FLAG {
            let folded_player = node.player & PLAYER_MASK;
            let payoff = if folded_player as usize != player {
                amount_win
            } else {
                amount_lose
            };

            let indices = if node.river != NOT_DEALT {
                &self.bunching_num_river[player][card_pair_to_index(node.turn, node.river)]
            } else if node.turn != NOT_DEALT {
                &self.bunching_num_turn[player][node.turn as usize]
            } else {
                &self.bunching_num_flop[player]
            };

            result.iter_mut().zip(indices).for_each(|(r, &index)| {
                if index != 0 {
                    let slice = &self.bunching_arena[index..index + opponent_len];
                    r.write(payoff * inner_product(cfreach, slice));
                } else {
                    r.write(0.0);
                }
            });
        }
        // showdown
        else {
            let pair_index = card_pair_to_index(node.turn, node.river);
            let indices = &self.bunching_num_river[player][pair_index];
            let player_strength = &self.bunching_strength[pair_index][player];
            let opponent_strength = &self.bunching_strength[pair_index][player ^ 1];

            result
                .iter_mut()
                .zip(indices)
                .zip(player_strength)
                .for_each(|((r, &index), &strength)| {
                    if index != 0 {
                        r.write(inner_product_cond(
                            cfreach,
                            &self.bunching_arena[index..index + opponent_len],
                            opponent_strength,
                            strength,
                            amount_win,
                            amount_lose,
                            amount_tie,
                        ));
                    } else {
                        r.write(0.0);
                    }
                });
        }
    }
}
