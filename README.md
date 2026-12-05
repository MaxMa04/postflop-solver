# postflop-solver + `postflop` CLI

> [!NOTE]
> This is a fork of [b-inary/postflop-solver](https://github.com/b-inary/postflop-solver), whose
> development upstream is suspended (see below). The fork adds a command-line tool, `postflop`,
> that solves heads-up postflop spots described in JSON, so scripts and agents can drive the
> solver without writing Rust. The solver library itself is unchanged apart from small fixes that
> keep it building on current stable Rust. All credit for the solver goes to Wataru Inariba; the
> fork keeps the AGPL-3.0-or-later license.

## CLI

### Install

```sh
cargo install --path cli        # installs the `postflop` binary into ~/.cargo/bin
```

Requires stable Rust. It builds natively on x86-64 and on Apple Silicon (no AVX2 needed).

### Usage

```sh
postflop check spots.jsonl                       # validate without solving, with memory estimates
postflop solve spots.jsonl --out solved.jsonl    # solve every spot, one JSON result per line
postflop solve spot.json --max-iterations 2000 --target-exploitability 0.2 --threads 8
postflop solve big_flop.jsonl --compress --max-memory-gb 16 -v
postflop solve --help                            # all options and the result fields
```

| Option | Default | Meaning |
| --- | --- | --- |
| `--out FILE` | stdout | write results (JSONL) to a file |
| `--max-iterations N` | 1000 | iteration limit per spot |
| `--target-exploitability PCT` | 0.3 | stop at this exploitability, in % of the starting pot |
| `--max-memory-gb G` | 8 | skip spots whose expected peak (estimate + 5 % + 32 MB) is larger (error object, batch continues) |
| `--compress` | off | 16-bit storage, about half the memory |
| `--threads N` | all cores | solver threads (each spot is solved multithreaded, spots run one after another) |
| `--lock-hero-line` | off | if the hero hand never reaches the decision node, re-solve with it locked onto `history` (see below) |
| `--add-allin-threshold`, `--force-allin-threshold`, `--merging-threshold` | 1.5, 0.15, 0.1 | tree-building knobs of the library |

The input is JSONL (one spot per line), a JSON array, or a single JSON object. Each object is a
full spot with `spot_id` and a `solver` block, or a bare solver block. Spots with `"solver": null`
produce `{"spot_id": ..., "skipped": "no solver block"}`. A spot that fails produces
`{"spot_id": ..., "error": "..."}` and the batch continues. Exit code: 0 if all spots succeeded or
were skipped, 1 if any failed, 2 on usage or I/O errors. Progress goes to stderr.

### Input: the `solver` block

```jsonc
"solver": {
  "start_street": "turn",                // flop | turn | river: the tree starts here
  "board": "Qd2dAs8s",                   // all board cards up to start_street
  "oop_range": "QQ+,AKs,AKo,A5s",        // PioSolver syntax, weights allowed: "AKo:0.5"
  "ip_range": "JJ-TT,AQs+,KQs",
  "starting_pot_bb": 45.8,               // pot at the start of start_street
  "effective_stack_bb": 78.19,           // smaller remaining stack at the start of start_street
  "rake_rate": 0.05,                     // 0..1
  "rake_cap_bb": 3.0,                    // 0 = no cap
  "bet_sizes": {                         // every street from start_street on, per player
    "turn":  {"oop": {"bet": "50%,100%,a", "raise": "2.5x,a"}, "ip": {"bet": "50%,100%,a", "raise": "2.5x,a"}},
    "river": {"oop": {"bet": "50%,100%,a", "raise": "2.5x,a"}, "ip": {"bet": "50%,100%,a", "raise": "2.5x,a"},
              "donk": "50%"}             // optional (turn/river): OOP lead sizes after calling
  },
  "history": [                           // actions on start_street up to hero's decision
    {"player": "oop", "action": "bet", "amount_bb": 78.19}
  ],
  "hero": "ip",                          // oop | ip: must be the player to act after history
  "hero_hand": "TdTh"
}
```

- Amounts are big blinds. Internally 1 bb = 100 chips (resolution 0.01 bb).
- Sizes: `%` of pot, `x` times the previous bet (raises), `e` geometric, `a` all-in, `Nc` a
  constant of N bb.
- `history` actions: `fold`, `check`, `call`, `bet`, `raise`, `allin`. `amount_bb` is the player's
  total on the street ("raise to"); it is required for bet and raise and optional for allin.
- History sizes need not be in `bet_sizes`: an amount within 0.01 bb of a tree action uses that
  action, otherwise the exact amount is inserted into the tree (reported as `inserted_sizes`). It
  is never snapped to a different size; impossible amounts (above the stack, below a min-raise)
  are errors.
- `check` verifies: board length matches `start_street`, ranges parse and keep combos after board
  removal, hero hand is not on the board and has weight > 0 in hero's range, history is legal
  (turn order, bet vs raise, amounts vs pot and stack, stays on `start_street`), hero is the
  player to act, and the memory estimate. Unknown keys produce warnings.

### Output: one line per spot

Example (from [`cli/spots/toy_river.jsonl`](cli/spots/toy_river.jsonl), formatted):

```json
{
  "spot_id": "toy-oop-call",
  "exploitability_pct": 0.0098,
  "exploitability_bb": 0.001,
  "iterations": 3150,
  "memory_mb": 0.1,
  "compressed": false,
  "line": ["check", "bet 10"],
  "node": {
    "player": "oop", "pot_bb": 20.0, "to_call_bb": 10.0,
    "actions": [{"name": "fold", "amount_bb": null}, {"name": "call", "amount_bb": 10.0}],
    "reach": {"oop": 1.0, "ip": 0.6429}
  },
  "hero": {
    "hand": "QdQc",
    "strategy": {"fold": 0.4995, "call": 0.5005},
    "ev_bb": {"fold": 0.0, "call": 0.0},
    "ev_total_bb": 0.0,
    "equity": 0.3333,
    "reach": 1.0
  },
  "range": {
    "combos": 6.0,
    "strategy": {"fold": 0.4995, "call": 0.5005},
    "ev_bb": {"fold": 0.0, "call": 0.0},
    "ev_total_bb": 0.0,
    "equity": 0.3333
  },
  "seconds": 0.002
}
```

- `exploitability_pct` is in % of the starting pot; `memory_mb` is the library's estimate for the
  chosen storage; the process peaks at about 1 % and 5 to 20 MB above it for one spot, and up to
  about 5 % above it in a batch (allocator cache of earlier spots), which the guard adds as
  estimate + 5 % + 32 MB; `seconds` is wall time for the spot.
- Strategy and EV maps are keyed by action label (`fold`, `check`, `call`, `bet 7.5`, `raise 22.5`,
  `allin 78.19`); amounts are the player's total on the street.
- `hero.ev_bb` is in bb relative to folding now (fold = 0): chips expected back from the pot minus
  chips still to be invested, after rake. `ev_total_bb` is the EV of the solver's mixed strategy.
- `hero.equity` is the showdown equity against the opponent's range at this node.
- `node.reach` is the share of each player's start-of-street range that takes `history` in the
  solved strategy; `hero.reach` is the same for the hero hand.
- If the opponent never takes the line (reach 0), the node is unreachable and its strategy
  meaningless: the spot fails with an error that says so (usually the solver prefers another bet
  size; restrict that player's `bet_sizes` to the size actually used). A very low opponent reach
  gives a warning.
- If the hero hand never takes the line, its strategy at the node is still valid, but the library
  cannot compute its EV and equity, so they are `null` with a `note`. With `--lock-hero-line` the
  spot is solved again with the hero hand locked to hero's own actions in `history`; this forces
  one combo, so the opponent may adapt (a warning appears when the hand is more than 5% of the
  range at the node). `hero_line_locked_nodes` marks such results.
- `range` aggregates the strategy, EV and equity over the whole range of the player to act,
  weighted by how often each combo reaches the node.

### Verification

`cargo test --release --workspace` runs, besides unit tests for parsing, chip scaling, history
navigation (including raises and inserted sizes) and rake:

- a toy river game with a known equilibrium (polarized range vs bluff-catchers, one pot-sized bet):
  the CLI reproduces OOP calling 50%, IP bluffing 1/3 of its betting range and the analytic EVs;
- the spot of `examples/basic.rs`, solved through the library and through the CLI
  ([`cli/spots/basic_example.json`](cli/spots/basic_example.json)); exploitability, EV and equity
  agree.

---

# postflop-solver

> [!IMPORTANT]
> **As of October 2023, I have started developing a poker solver as a business and have decided to suspend development of this open-source project. See [this issue] for more information.**

[this issue]: https://github.com/b-inary/postflop-solver/issues/46

---

An open-source postflop solver library written in Rust

Documentation: https://b-inary.github.io/postflop_solver/postflop_solver/

**Related repositories**
- Web app (WASM Postflop): https://github.com/b-inary/wasm-postflop
- Desktop app (Desktop Postflop): https://github.com/b-inary/desktop-postflop

**Note:**
The primary purpose of this library is to serve as a backend engine for the GUI applications ([WASM Postflop] and [Desktop Postflop]).
The direct use of this library by the users/developers is not a critical purpose by design.
Therefore, breaking changes are often made without version changes.
See [CHANGES.md](CHANGES.md) for details about breaking changes.

[WASM Postflop]: https://github.com/b-inary/wasm-postflop
[Desktop Postflop]: https://github.com/b-inary/desktop-postflop

## Usage

- `Cargo.toml`

```toml
[dependencies]
postflop-solver = { git = "https://github.com/b-inary/postflop-solver" }
```

- Examples

You can find examples in the [examples](examples) directory.

If you have cloned this repository, you can run the example with the following command:

```sh
$ cargo run --release --example basic
```

## Implementation details

- **Algorithm**: The solver uses the state-of-the-art [Discounted CFR] algorithm.
  Currently, the value of γ is set to 3.0 instead of the 2.0 recommended in the original paper.
  Also, the solver resets the cumulative strategy when the number of iterations is a power of 4.
- **Performance**: The solver engine is highly optimized for performance with maintainable code.
  The engine supports multithreading by default, and it takes full advantage of unsafe Rust in hot spots.
  The developer reviews the assembly output from the compiler and ensures that SIMD instructions are used as much as possible.
  Combined with the algorithm described above, the performance surpasses paid solvers such as PioSOLVER and GTO+.
- **Isomorphism**: The solver does not perform any abstraction.
  However, isomorphic chances (turn and river deals) are combined into one.
  For example, if the flop is monotone, the three non-dealt suits are isomorphic, allowing us to skip the calculation for two of the three suits.
- **Precision**: 32-bit floating-point numbers are used in most places.
  When calculating summations, temporary values use 64-bit floating-point numbers.
  There is also a compression option where each game node stores the values by 16-bit integers with a single 32-bit floating-point scaling factor.
- **Bunching effect**: At the time of writing, this is the only implementation that can handle the bunching effect.
  It supports up to four folded players (6-max game).
  The implementation correctly counts the number of card combinations and does not rely on heuristics such as manipulating the probability distribution of the deck.
  Note, however, that enabling the bunching effect increases the time complexity of the evaluation at the terminal nodes and slows down the computation significantly.

[Discounted CFR]: https://arxiv.org/abs/1809.04040

## Crate features

- `bincode`: Uses [bincode] crate (2.0.0-rc.3) to serialize and deserialize the `PostFlopGame` struct.
  This feature is required to save and load the game tree.
  Enabled by default.
- `custom-alloc`: Uses custom memory allocator in solving process (only available in nightly Rust).
  It significantly reduces the number of calls of the default allocator, so it is recommended to use this feature when the default allocator is not so efficient.
  Note that this feature assumes that, at most, only one instance of `PostFlopGame` is available when solving in a program.
  Disabled by default.
- `rayon`: Uses [rayon] crate for parallelization.
  Enabled by default.
- `zstd`: Uses [zstd] crate to compress and decompress the game tree.
  This feature is required to save and load the game tree with compression.
  Disabled by default.

[bincode]: https://github.com/bincode-org/bincode
[rayon]: https://github.com/rayon-rs/rayon
[zstd]: https://github.com/gyscos/zstd-rs

## License

Copyright (C) 2022 Wataru Inariba

This program is free software: you can redistribute it and/or modify it under the terms of the GNU Affero General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version.

This program is distributed in the hope that it will be useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the GNU Affero General Public License for more details.

You should have received a copy of the GNU Affero General Public License along with this program.  If not, see <https://www.gnu.org/licenses/>.
