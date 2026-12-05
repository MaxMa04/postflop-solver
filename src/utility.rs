use crate::interface::*;
use crate::mutex_like::*;
use crate::sliceop::*;
use std::mem::{self, MaybeUninit};
use std::ptr;

use crate::scratch::*;

#[cfg(feature = "rayon")]
use rayon::prelude::*;

/// Executes `op` for each child potentially in parallel.
#[cfg(feature = "rayon")]
#[inline]
pub(crate) fn for_each_child<T: GameNode, OP: Fn(usize) + Sync + Send>(node: &T, op: OP) {
    if node.enable_parallelization() {
        node.action_indices().into_par_iter().for_each(op);
    } else {
        node.action_indices().for_each(op);
    }
}

/// Executes `op` for each child.
#[cfg(not(feature = "rayon"))]
#[inline]
pub(crate) fn for_each_child<T: GameNode, OP: Fn(usize) + Sync + Send>(node: &T, op: OP) {
    node.action_indices().for_each(op);
}

#[cfg(feature = "rayon")]
pub(crate) fn into_par_iter(range: std::ops::Range<usize>) -> rayon::range::Iter<usize> {
    range.into_par_iter()
}

#[cfg(not(feature = "rayon"))]
pub(crate) fn into_par_iter(range: std::ops::Range<usize>) -> std::ops::Range<usize> {
    range
}

#[inline]
pub(crate) fn max(x: f32, y: f32) -> f32 {
    if x > y {
        x
    } else {
        y
    }
}

#[inline]
pub(crate) fn is_zero(x: f32) -> bool {
    x.to_bits() == 0
}

#[inline]
pub(crate) fn vec_memory_usage<T>(vec: &Vec<T>) -> u64 {
    vec.capacity() as u64 * mem::size_of::<T>() as u64
}

/// Computes the average with given weights.
#[inline]
pub fn compute_average(slice: &[f32], weights: &[f32]) -> f32 {
    let mut weight_sum = 0.0;
    let mut value_sum = 0.0;
    for (&v, &w) in slice.iter().zip(weights.iter()) {
        weight_sum += w as f64;
        value_sum += v as f64 * w as f64;
    }
    (value_sum / weight_sum) as f32
}

#[inline]
fn weighted_sum(values: &[f32], weights: &[f32]) -> f32 {
    let f = |sum: f64, (&v, &w): (&f32, &f32)| sum + v as f64 * w as f64;
    values.iter().zip(weights).fold(0.0, f) as f32
}

/// Obtains the maximum absolute value of the given slice.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
fn slice_absolute_max(slice: &[f32]) -> f32 {
    if slice.len() < 32 {
        slice.iter().fold(0.0, |a, x| max(a, x.abs()))
    } else {
        use std::arch::wasm32::*;

        unsafe {
            let slice_ptr = slice.as_ptr() as *const v128;
            let mut tmp: [v128; 4] = [
                f32x4_abs(v128_load(slice_ptr)),
                f32x4_abs(v128_load(slice_ptr.add(1))),
                f32x4_abs(v128_load(slice_ptr.add(2))),
                f32x4_abs(v128_load(slice_ptr.add(3))),
            ];

            let mut iter = slice[16..].chunks_exact(16);
            for chunk in iter.by_ref() {
                let chunk_ptr = chunk.as_ptr() as *const v128;
                tmp[0] = f32x4_max(tmp[0], f32x4_abs(v128_load(chunk_ptr)));
                tmp[1] = f32x4_max(tmp[1], f32x4_abs(v128_load(chunk_ptr.add(1))));
                tmp[2] = f32x4_max(tmp[2], f32x4_abs(v128_load(chunk_ptr.add(2))));
                tmp[3] = f32x4_max(tmp[3], f32x4_abs(v128_load(chunk_ptr.add(3))));
            }

            tmp[0] = f32x4_max(tmp[0], tmp[1]);
            tmp[2] = f32x4_max(tmp[2], tmp[3]);
            tmp[0] = f32x4_max(tmp[0], tmp[2]);
            let tmpmax = max(
                max(
                    f32x4_extract_lane::<0>(tmp[0]),
                    f32x4_extract_lane::<1>(tmp[0]),
                ),
                max(
                    f32x4_extract_lane::<2>(tmp[0]),
                    f32x4_extract_lane::<3>(tmp[0]),
                ),
            );

            iter.remainder().iter().fold(tmpmax, |a, x| max(a, x.abs()))
        }
    }
}

/// Obtains the maximum absolute value of the given slice.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
fn slice_absolute_max(slice: &[f32]) -> f32 {
    if slice.len() < 16 {
        slice.iter().fold(0.0, |a, x| max(a, x.abs()))
    } else {
        let mut tmp: [f32; 8] = slice[..8].try_into().unwrap();
        tmp.iter_mut().for_each(|x| *x = x.abs());
        let mut iter = slice[8..].chunks_exact(8);
        for chunk in iter.by_ref() {
            for i in 0..8 {
                tmp[i] = max(tmp[i], chunk[i].abs());
            }
        }
        let tmpmax = tmp.iter().fold(0.0f32, |a, &x| max(a, x));
        iter.remainder().iter().fold(tmpmax, |a, x| max(a, x.abs()))
    }
}

/// Obtains the maximum value of the given non-negative slice.
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
fn slice_nonnegative_max(slice: &[f32]) -> f32 {
    if slice.len() < 32 {
        slice.iter().fold(0.0, |a, &x| max(a, x))
    } else {
        use std::arch::wasm32::*;

        unsafe {
            let slice_ptr = slice.as_ptr() as *const v128;
            let mut tmp: [v128; 4] = [
                v128_load(slice_ptr),
                v128_load(slice_ptr.add(1)),
                v128_load(slice_ptr.add(2)),
                v128_load(slice_ptr.add(3)),
            ];

            let mut iter = slice[16..].chunks_exact(16);
            for chunk in iter.by_ref() {
                let chunk_ptr = chunk.as_ptr() as *const v128;
                tmp[0] = f32x4_max(tmp[0], v128_load(chunk_ptr));
                tmp[1] = f32x4_max(tmp[1], v128_load(chunk_ptr.add(1)));
                tmp[2] = f32x4_max(tmp[2], v128_load(chunk_ptr.add(2)));
                tmp[3] = f32x4_max(tmp[3], v128_load(chunk_ptr.add(3)));
            }

            tmp[0] = f32x4_max(tmp[0], tmp[1]);
            tmp[2] = f32x4_max(tmp[2], tmp[3]);
            tmp[0] = f32x4_max(tmp[0], tmp[2]);
            let tmpmax = max(
                max(
                    f32x4_extract_lane::<0>(tmp[0]),
                    f32x4_extract_lane::<1>(tmp[0]),
                ),
                max(
                    f32x4_extract_lane::<2>(tmp[0]),
                    f32x4_extract_lane::<3>(tmp[0]),
                ),
            );

            iter.remainder().iter().fold(tmpmax, |a, &x| max(a, x))
        }
    }
}

/// Obtains the maximum value of the given non-negative slice.
#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
fn slice_nonnegative_max(slice: &[f32]) -> f32 {
    if slice.len() < 16 {
        slice.iter().fold(0.0, |a, &x| max(a, x))
    } else {
        let mut tmp: [f32; 8] = slice[..8].try_into().unwrap();
        let mut iter = slice[8..].chunks_exact(8);
        for chunk in iter.by_ref() {
            for i in 0..8 {
                tmp[i] = max(tmp[i], chunk[i]);
            }
        }
        let tmpmax = tmp.iter().fold(0.0f32, |a, &x| max(a, x));
        iter.remainder().iter().fold(tmpmax, |a, &x| max(a, x))
    }
}

/// Encodes the `f32` slice to the `i16` slice, and returns the scale.
#[inline]
pub(crate) fn encode_signed_slice(dst: &mut [i16], slice: &[f32]) -> f32 {
    let scale = slice_absolute_max(slice);
    let scale_nonzero = if scale == 0.0 { 1.0 } else { scale };
    let encoder = i16::MAX as f32 / scale_nonzero;
    dst.iter_mut()
        .zip(slice)
        .for_each(|(d, s)| *d = unsafe { (s * encoder).round().to_int_unchecked::<i32>() as i16 });
    scale
}

/// Encodes the `f32` slice to the `u16` slice, and returns the scale.
#[inline]
pub(crate) fn encode_unsigned_slice(dst: &mut [u16], slice: &[f32]) -> f32 {
    let scale = slice_nonnegative_max(slice);
    let scale_nonzero = if scale == 0.0 { 1.0 } else { scale };
    let encoder = u16::MAX as f32 / scale_nonzero;
    // note: 0.49999997 + 0.49999997 = 0.99999994 < 1.0 | 0.5 + 0.49999997 = 1.0
    dst.iter_mut().zip(slice).for_each(|(d, s)| {
        *d = unsafe { (s * encoder + 0.49999997).to_int_unchecked::<i32>() as u16 }
    });
    scale
}

/// Applies the given swap to the given slice.
#[inline]
pub(crate) fn apply_swap<T>(slice: &mut [T], swap_list: &[(u16, u16)]) {
    for &(i, j) in swap_list {
        unsafe {
            ptr::swap(
                slice.get_unchecked_mut(i as usize),
                slice.get_unchecked_mut(j as usize),
            );
        }
    }
}

/// Finalizes the solving process.
#[inline]
pub fn finalize<T: Game>(game: &mut T) {
    if game.is_solved() {
        panic!("Game is already solved");
    }

    if !game.is_ready() {
        panic!("Game is not ready");
    }

    // compute the expected values and save them
    for player in 0..2 {
        let mut cfvalues = Vec::with_capacity(game.num_private_hands(player));
        compute_cfvalue_recursive(
            cfvalues.spare_capacity_mut(),
            game,
            &mut game.root(),
            player,
            game.initial_weights(player ^ 1),
            true,
        );
    }

    // set the game solved
    game.set_solved();

    // free the scratch buffers of the solving threads
    #[cfg(feature = "rayon")]
    rayon::broadcast(|_| free_scratch());
    free_scratch();
}

/// Computes the exploitability of the current strategy.
#[inline]
pub fn compute_exploitability<T: Game>(game: &T) -> f32 {
    if !game.is_ready() && !game.is_solved() {
        panic!("Game is not ready");
    }

    if !game.is_raked() {
        let mes_ev = compute_mes_ev(game);
        (mes_ev[0] + mes_ev[1]) * 0.5
    } else {
        let (mes_ev, current_ev) = compute_mes_and_current_ev(game);
        ((mes_ev[0] - current_ev[0]) + (mes_ev[1] - current_ev[1])) * 0.5
    }
}

/// Computes the same values as [`compute_mes_ev`] and [`compute_current_ev`] in one traversal per
/// player.
pub(crate) fn compute_mes_and_current_ev<T: Game>(game: &T) -> ([f32; 2], [f32; 2]) {
    let reach = [game.initial_weights(0), game.initial_weights(1)];
    let mut mes_ev = [0.0; 2];
    let mut current_ev = [0.0; 2];

    for player in 0..2 {
        let num_hands = game.num_private_hands(player);
        let mut cfvalues_best = Vec::with_capacity(num_hands);
        let mut cfvalues_current = Vec::with_capacity(num_hands);
        compute_best_and_current_cfv_recursive(
            cfvalues_best.spare_capacity_mut(),
            cfvalues_current.spare_capacity_mut(),
            game,
            &game.root(),
            player,
            reach[player ^ 1],
        );
        unsafe { cfvalues_best.set_len(num_hands) };
        unsafe { cfvalues_current.set_len(num_hands) };
        mes_ev[player] = weighted_sum(&cfvalues_best, reach[player]);
        current_ev[player] = weighted_sum(&cfvalues_current, reach[player]);
    }

    (mes_ev, current_ev)
}

/// Computes the expected values of the current strategy of each player.
///
/// The bias, i.e., (starting pot) / 2, is already subtracted to increase the significant figures.
/// This treatment makes the return value zero-sum when not raked.
#[inline]
pub fn compute_current_ev<T: Game>(game: &T) -> [f32; 2] {
    if !game.is_ready() && !game.is_solved() {
        panic!("Game is not ready");
    }

    let mut cfvalues = [
        Vec::with_capacity(game.num_private_hands(0)),
        Vec::with_capacity(game.num_private_hands(1)),
    ];

    let reach = [game.initial_weights(0), game.initial_weights(1)];

    for player in 0..2 {
        compute_cfvalue_recursive(
            cfvalues[player].spare_capacity_mut(),
            game,
            &mut game.root(),
            player,
            reach[player ^ 1],
            false,
        );
        unsafe { cfvalues[player].set_len(game.num_private_hands(player)) };
    }

    let get_sum = |player: usize| weighted_sum(&cfvalues[player], reach[player]);
    [get_sum(0), get_sum(1)]
}

/// Computes the expected values of the MES (Maximally Exploitative Strategy) of each player.
///
/// The bias, i.e., (starting pot) / 2, is already subtracted to increase the significant figures.
/// Therefore, the average of the return value corresponds to the exploitability value if not raked.
#[inline]
pub fn compute_mes_ev<T: Game>(game: &T) -> [f32; 2] {
    if !game.is_ready() && !game.is_solved() {
        panic!("Game is not ready");
    }

    let mut cfvalues = [
        Vec::with_capacity(game.num_private_hands(0)),
        Vec::with_capacity(game.num_private_hands(1)),
    ];

    let reach = [game.initial_weights(0), game.initial_weights(1)];

    for player in 0..2 {
        compute_best_cfv_recursive(
            cfvalues[player].spare_capacity_mut(),
            game,
            &game.root(),
            player,
            reach[player ^ 1],
        );
        unsafe { cfvalues[player].set_len(game.num_private_hands(player)) };
    }

    let get_sum = |player: usize| weighted_sum(&cfvalues[player], reach[player]);
    [get_sum(0), get_sum(1)]
}

/// The recursive helper function for computing the counterfactual values of the given strategy.
fn compute_cfvalue_recursive<T: Game>(
    result: &mut [MaybeUninit<f32>],
    game: &T,
    node: &mut T::Node,
    player: usize,
    cfreach: &[f32],
    save_cfvalues: bool,
) {
    // terminal node
    if node.is_terminal() {
        game.evaluate(result, node, player, cfreach);
        return;
    }

    let num_actions = node.num_actions();
    let num_hands = result.len();

    // allocate memory for storing the counterfactual values
    let mut cfv_buf = ScratchBuf::<f32>::new(num_actions * num_hands);
    let cfv_actions = MutexLike::new(cfv_buf.uninit());

    // chance node
    if node.is_chance() {
        // update the reach probabilities
        let mut cfreach_updated = ScratchBuf::<f32>::new(cfreach.len());
        mul_slice_scalar_uninit(
            cfreach_updated.uninit(),
            cfreach,
            1.0 / game.chance_factor(node) as f32,
        );
        let cfreach_updated = unsafe { cfreach_updated.assume_init() };

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_cfvalue_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &mut node.play(action),
                player,
                cfreach_updated,
                save_cfvalues,
            );
        });

        // use 64-bit floating point values
        let mut result_f64 = ScratchBuf::<f64>::new(num_hands);

        // sum up the counterfactual values
        let cfv_actions = unsafe { cfv_buf.assume_init_mut() };
        let result_f64 = sum_slices_f64_uninit(result_f64.uninit(), cfv_actions);

        // get information about isomorphic chances
        let isomorphic_chances = game.isomorphic_chances(node);

        // process isomorphic chances
        for (i, &isomorphic_index) in isomorphic_chances.iter().enumerate() {
            let swap_list = &game.isomorphic_swap(node, i)[player];
            let tmp = row_mut(cfv_actions, isomorphic_index as usize, num_hands);

            apply_swap(tmp, swap_list);

            result_f64.iter_mut().zip(&*tmp).for_each(|(r, &v)| {
                *r += v as f64;
            });

            apply_swap(tmp, swap_list);
        }

        result.iter_mut().zip(&*result_f64).for_each(|(r, &v)| {
            r.write(v as f32);
        });

        // save the counterfactual values
        if save_cfvalues && node.cfvalue_storage_player() == Some(player) {
            let result = unsafe { &*(result as *const _ as *const [f32]) };
            if game.is_compression_enabled() {
                let cfv_scale = encode_signed_slice(node.cfvalues_chance_compressed_mut(), result);
                node.set_cfvalue_chance_scale(cfv_scale);
            } else {
                node.cfvalues_chance_mut().copy_from_slice(result);
            }
        }
    }
    // player node
    else if node.player() == player {
        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_cfvalue_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &mut node.play(action),
                player,
                cfreach,
                save_cfvalues,
            );
        });

        // obtain the strategy
        let mut strategy = if game.is_compression_enabled() {
            normalized_strategy_compressed_scratch(node.strategy_compressed(), num_actions)
        } else {
            normalized_strategy_scratch(node.strategy(), num_actions)
        };

        // node-locking
        let locking = game.locking_strategy(node);
        apply_locking_strategy(&mut strategy, locking);

        // sum up the counterfactual values
        let cfv_actions = unsafe { cfv_buf.assume_init() };
        fma_slices_uninit(result, &strategy, cfv_actions);

        // save the counterfactual values
        if save_cfvalues {
            if game.is_compression_enabled() {
                let cfv_scale = encode_signed_slice(node.cfvalues_compressed_mut(), cfv_actions);
                node.set_cfvalue_scale(cfv_scale);
            } else {
                node.cfvalues_mut().copy_from_slice(cfv_actions);
            }
        }
    }
    // opponent node
    else if num_actions == 1 {
        // simply recurse when the number of actions is one
        compute_cfvalue_recursive(
            result,
            game,
            &mut node.play(0),
            player,
            cfreach,
            save_cfvalues,
        );
    } else {
        // obtain the strategy
        let mut cfreach_actions = if game.is_compression_enabled() {
            normalized_strategy_compressed_scratch(node.strategy_compressed(), num_actions)
        } else {
            normalized_strategy_scratch(node.strategy(), num_actions)
        };

        // node-locking
        let locking = game.locking_strategy(node);
        apply_locking_strategy(&mut cfreach_actions, locking);

        // update the reach probabilities
        let row_size = cfreach.len();
        cfreach_actions.chunks_exact_mut(row_size).for_each(|row| {
            mul_slice(row, cfreach);
        });
        let cfreach_actions: &[f32] = &cfreach_actions;

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_cfvalue_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &mut node.play(action),
                player,
                row(cfreach_actions, action, row_size),
                save_cfvalues,
            );
        });

        // sum up the counterfactual values
        let cfv_actions = unsafe { cfv_buf.assume_init() };
        sum_slices_uninit(result, cfv_actions);
    }

    // save the counterfactual values for IP
    if save_cfvalues && node.has_cfvalues_ip() && player == 1 {
        let result = unsafe { &*(result as *const _ as *const [f32]) };
        if game.is_compression_enabled() {
            let cfv_scale = encode_signed_slice(node.cfvalues_ip_compressed_mut(), result);
            node.set_cfvalue_ip_scale(cfv_scale);
        } else {
            node.cfvalues_ip_mut().copy_from_slice(result);
        }
    }
}

/// The recursive helper function for computing the counterfactual values of best response.
fn compute_best_cfv_recursive<T: Game>(
    result: &mut [MaybeUninit<f32>],
    game: &T,
    node: &T::Node,
    player: usize,
    cfreach: &[f32],
) {
    // terminal node
    if node.is_terminal() {
        game.evaluate(result, node, player, cfreach);
        return;
    }

    let num_actions = node.num_actions();
    let num_hands = game.num_private_hands(player);

    // simply recurse when the number of actions is one
    if num_actions == 1 && !node.is_chance() {
        let child = &node.play(0);
        compute_best_cfv_recursive(result, game, child, player, cfreach);
        return;
    }

    // allocate memory for storing the counterfactual values
    let mut cfv_buf = ScratchBuf::<f32>::new(num_actions * num_hands);
    let cfv_actions = MutexLike::new(cfv_buf.uninit());

    // chance node
    if node.is_chance() {
        // update the reach probabilities
        let mut cfreach_updated = ScratchBuf::<f32>::new(cfreach.len());
        mul_slice_scalar_uninit(
            cfreach_updated.uninit(),
            cfreach,
            1.0 / game.chance_factor(node) as f32,
        );
        let cfreach_updated = unsafe { cfreach_updated.assume_init() };

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_cfv_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                cfreach_updated,
            )
        });

        // use 64-bit floating point values
        let mut result_f64 = ScratchBuf::<f64>::new(num_hands);

        // sum up the counterfactual values
        let cfv_actions = unsafe { cfv_buf.assume_init_mut() };
        let result_f64 = sum_slices_f64_uninit(result_f64.uninit(), cfv_actions);

        // get information about isomorphic chances
        let isomorphic_chances = game.isomorphic_chances(node);

        // process isomorphic chances
        for (i, &isomorphic_index) in isomorphic_chances.iter().enumerate() {
            let swap_list = &game.isomorphic_swap(node, i)[player];
            let tmp = row_mut(cfv_actions, isomorphic_index as usize, num_hands);

            apply_swap(tmp, swap_list);

            result_f64.iter_mut().zip(&*tmp).for_each(|(r, &v)| {
                *r += v as f64;
            });

            apply_swap(tmp, swap_list);
        }

        result.iter_mut().zip(&*result_f64).for_each(|(r, &v)| {
            r.write(v as f32);
        });
    }
    // player node
    else if node.player() == player {
        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_cfv_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                cfreach,
            )
        });

        let locking = game.locking_strategy(node);
        let cfv_actions = unsafe { cfv_buf.assume_init() };

        if locking.is_empty() {
            // compute element-wise maximum (take the best response)
            max_slices_uninit(result, cfv_actions);
        } else {
            // when the node is locked
            max_fma_slices_uninit(result, cfv_actions, locking);
        }
    }
    // opponent node
    else {
        // obtain the strategy
        let mut cfreach_actions = if game.is_compression_enabled() {
            normalized_strategy_compressed_scratch(node.strategy_compressed(), num_actions)
        } else {
            normalized_strategy_scratch(node.strategy(), num_actions)
        };

        // node-locking
        let locking = game.locking_strategy(node);
        apply_locking_strategy(&mut cfreach_actions, locking);

        // update the reach probabilities
        let row_size = cfreach.len();
        cfreach_actions.chunks_exact_mut(row_size).for_each(|row| {
            mul_slice(row, cfreach);
        });
        let cfreach_actions: &[f32] = &cfreach_actions;

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_cfv_recursive(
                row_mut(&mut cfv_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                row(cfreach_actions, action, row_size),
            );
        });

        // sum up the counterfactual values
        let cfv_actions = unsafe { cfv_buf.assume_init() };
        sum_slices_uninit(result, cfv_actions);
    }
}

/// The recursive helper function for computing the counterfactual values of the best response
/// (`result_best`, as `compute_best_cfv_recursive`) and of the current strategy (`result_current`,
/// as `compute_cfvalue_recursive` without saving) in one traversal: both see the same opponent
/// reach, so every terminal node is evaluated once.
fn compute_best_and_current_cfv_recursive<T: Game>(
    result_best: &mut [MaybeUninit<f32>],
    result_current: &mut [MaybeUninit<f32>],
    game: &T,
    node: &T::Node,
    player: usize,
    cfreach: &[f32],
) {
    // terminal node
    if node.is_terminal() {
        game.evaluate(result_best, node, player, cfreach);
        result_current.copy_from_slice(result_best);
        return;
    }

    let num_actions = node.num_actions();
    let num_hands = game.num_private_hands(player);

    // simply recurse when the number of actions is one (for the player, the strategy is 1)
    if num_actions == 1 && !node.is_chance() {
        let child = &node.play(0);
        compute_best_and_current_cfv_recursive(
            result_best,
            result_current,
            game,
            child,
            player,
            cfreach,
        );
        return;
    }

    // allocate memory for storing the counterfactual values
    let mut best_buf = ScratchBuf::<f32>::new(num_actions * num_hands);
    let mut current_buf = ScratchBuf::<f32>::new(num_actions * num_hands);
    let best_actions = MutexLike::new(best_buf.uninit());
    let current_actions = MutexLike::new(current_buf.uninit());

    // chance node
    if node.is_chance() {
        // update the reach probabilities
        let mut cfreach_updated = ScratchBuf::<f32>::new(cfreach.len());
        mul_slice_scalar_uninit(
            cfreach_updated.uninit(),
            cfreach,
            1.0 / game.chance_factor(node) as f32,
        );
        let cfreach_updated = unsafe { cfreach_updated.assume_init() };

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_and_current_cfv_recursive(
                row_mut(&mut best_actions.lock(), action, num_hands),
                row_mut(&mut current_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                cfreach_updated,
            )
        });

        let isomorphic_chances = game.isomorphic_chances(node);
        let sum_chances = |result: &mut [MaybeUninit<f32>], cfv_actions: &mut [f32]| {
            // use 64-bit floating point values
            let mut result_f64 = ScratchBuf::<f64>::new(num_hands);
            let result_f64 = sum_slices_f64_uninit(result_f64.uninit(), cfv_actions);

            // process isomorphic chances
            for (i, &isomorphic_index) in isomorphic_chances.iter().enumerate() {
                let swap_list = &game.isomorphic_swap(node, i)[player];
                let tmp = row_mut(cfv_actions, isomorphic_index as usize, num_hands);

                apply_swap(tmp, swap_list);

                result_f64.iter_mut().zip(&*tmp).for_each(|(r, &v)| {
                    *r += v as f64;
                });

                apply_swap(tmp, swap_list);
            }

            result.iter_mut().zip(&*result_f64).for_each(|(r, &v)| {
                r.write(v as f32);
            });
        };

        sum_chances(result_best, unsafe { best_buf.assume_init_mut() });
        sum_chances(result_current, unsafe { current_buf.assume_init_mut() });
    }
    // player node
    else if node.player() == player {
        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_and_current_cfv_recursive(
                row_mut(&mut best_actions.lock(), action, num_hands),
                row_mut(&mut current_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                cfreach,
            )
        });

        let locking = game.locking_strategy(node);

        // best response: element-wise maximum (with the locked strategy, if any)
        let best_actions = unsafe { best_buf.assume_init() };
        if locking.is_empty() {
            max_slices_uninit(result_best, best_actions);
        } else {
            max_fma_slices_uninit(result_best, best_actions, locking);
        }

        // current strategy
        let mut strategy = if game.is_compression_enabled() {
            normalized_strategy_compressed_scratch(node.strategy_compressed(), num_actions)
        } else {
            normalized_strategy_scratch(node.strategy(), num_actions)
        };
        apply_locking_strategy(&mut strategy, locking);
        fma_slices_uninit(result_current, &strategy, unsafe {
            current_buf.assume_init()
        });
    }
    // opponent node
    else {
        // obtain the strategy
        let mut cfreach_actions = if game.is_compression_enabled() {
            normalized_strategy_compressed_scratch(node.strategy_compressed(), num_actions)
        } else {
            normalized_strategy_scratch(node.strategy(), num_actions)
        };

        // node-locking
        let locking = game.locking_strategy(node);
        apply_locking_strategy(&mut cfreach_actions, locking);

        // update the reach probabilities
        let row_size = cfreach.len();
        cfreach_actions.chunks_exact_mut(row_size).for_each(|row| {
            mul_slice(row, cfreach);
        });
        let cfreach_actions: &[f32] = &cfreach_actions;

        // compute the counterfactual values of each action
        for_each_child(node, |action| {
            compute_best_and_current_cfv_recursive(
                row_mut(&mut best_actions.lock(), action, num_hands),
                row_mut(&mut current_actions.lock(), action, num_hands),
                game,
                &node.play(action),
                player,
                row(cfreach_actions, action, row_size),
            );
        });

        // sum up the counterfactual values
        sum_slices_uninit(result_best, unsafe { best_buf.assume_init() });
        sum_slices_uninit(result_current, unsafe { current_buf.assume_init() });
    }
}

/// Normalizes each column (hand) of `src` over the `num_actions` rows after mapping the elements
/// with `f`; a column summing to zero gets the uniform value `1 / num_actions`.
#[inline]
pub(crate) fn normalize_rows<T: Copy>(
    src: &[T],
    num_actions: usize,
    f: impl Fn(T) -> f32 + Copy,
) -> ScratchVec<f32> {
    let row_size = src.len() / num_actions;
    let mut normalized = ScratchBuf::new(src.len());

    {
        let mut denom = ScratchBuf::new(row_size);
        let denom = sum_slices_map_uninit(denom.uninit(), src, f);

        let default = 1.0 / num_actions as f32;
        normalized
            .uninit()
            .chunks_exact_mut(row_size)
            .zip(src.chunks_exact(row_size))
            .for_each(|(n, s)| div_slice_map_uninit(n, s, denom, default, f));
    }

    unsafe { ScratchVec::from_init(normalized) }
}

#[inline]
pub(crate) fn normalized_strategy_scratch(strategy: &[f32], num_actions: usize) -> ScratchVec<f32> {
    normalize_rows(strategy, num_actions, |s| s)
}

#[inline]
pub(crate) fn normalized_strategy_compressed_scratch(
    strategy: &[u16],
    num_actions: usize,
) -> ScratchVec<f32> {
    normalize_rows(strategy, num_actions, |s| s as f32)
}

#[inline]
pub(crate) fn normalized_strategy(strategy: &[f32], num_actions: usize) -> Vec<f32> {
    normalized_strategy_scratch(strategy, num_actions).to_vec()
}

#[inline]
pub(crate) fn normalized_strategy_compressed(strategy: &[u16], num_actions: usize) -> Vec<f32> {
    normalized_strategy_compressed_scratch(strategy, num_actions).to_vec()
}

#[inline]
pub(crate) fn apply_locking_strategy(dst: &mut [f32], locking: &[f32]) {
    if !locking.is_empty() {
        dst.iter_mut().zip(locking).for_each(|(d, s)| {
            if s.is_sign_positive() {
                *d = *s;
            }
        });
    }
}
