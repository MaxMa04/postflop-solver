use clap::{Args, Parser, Subcommand};
use postflop_cli::prepare::TreeOptions;
use postflop_cli::solve::SolveOptions;
use postflop_cli::spot::{parse_spots, RawSpotKind};
use postflop_cli::{check_spot, solve_spot, SpotOutput};
use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

/// The solver allocates scratch buffers at every tree node; mimalloc is faster at that than the
/// system allocator (about 9 % fewer CPU cycles on the benchmark spots on macOS).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

const AFTER_HELP: &str = "\
INPUT FORMAT
  One JSON object per line (JSONL), a JSON array, or a single JSON object. Each object is either a
  full spot with `spot_id` and a `solver` field, or a bare solver block. Spots whose `solver` is
  null are skipped. Amounts are big blinds; ranges use PioSolver syntax (\"QQ+,AKs,AQo:0.5\");
  cards are written like \"Qd2dAs8s\". Bet sizes per street and player: \"50%,100%,a\" for bets and
  \"2.5x,a\" for raises (%: pot, x: previous bet, e: geometric, a: all-in, Nc: N bb).

OUTPUT
  One JSON object per spot and line, in input order, flushed after each spot. Progress goes to
  stderr. Exit code 0 if every spot succeeded or was skipped, 1 if any spot failed, 2 on usage or
  I/O errors.";

/// Solve heads-up postflop poker spots from JSON with postflop-solver.
#[derive(Parser)]
#[command(name = "postflop", version, about, after_help = AFTER_HELP)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Solve spots and report the decision node: strategy, EV and equity of the hero hand, the
    /// aggregated strategy of the whole range, exploitability, iterations, memory and time.
    #[command(after_help = SOLVE_HELP)]
    Solve(SolveArgs),

    /// Validate spots without solving: ranges, board, hero hand, history (legal, consistent with
    /// pot and stack, sizes present or insertable) and the memory estimate.
    Check(CheckArgs),
}

const SOLVE_HELP: &str = "\
RESULT FIELDS
  spot_id, exploitability_pct (of the starting pot), exploitability_bb, iterations, memory_mb,
  compressed, seconds, line (history as tree actions), node {player, pot_bb, to_call_bb, actions
  [{name, amount_bb}]}, hero {hand, strategy, ev_bb, ev_total_bb, equity, reach}, range {combos,
  strategy, ev_bb, ev_total_bb, equity}, and inserted_sizes/warnings when present.
  Strategy and EV maps are keyed by action label (\"fold\", \"check\", \"call\", \"bet 7.5\",
  \"raise 22.5\", \"allin 78.19\"); bet/raise/call amounts are the player's total on the street.
  EV is in bb relative to folding now (fold = 0): expected chips won from the pot minus chips
  still to be put in, after rake. Failed spots have `error`, skipped spots `skipped`.

EXAMPLES
  postflop solve spots.jsonl --out solved.jsonl
  postflop solve spot.json --max-iterations 2000 --target-exploitability 0.2 --threads 8
  postflop solve big_flop.jsonl --compress --max-memory-gb 16 -v";

#[derive(Args)]
struct TreeArgs {
    /// Add an all-in action when the largest bet is at most this many times the pot (0 disables).
    #[arg(long, default_value_t = 1.5, value_name = "RATIO")]
    add_allin_threshold: f64,

    /// Turn a bet into all-in when the remaining SPR after a call would be at most this (0 disables).
    #[arg(long, default_value_t = 0.15, value_name = "SPR")]
    force_allin_threshold: f64,

    /// Merge bet sizes that are this close, PioSolver style (0 disables).
    #[arg(long, default_value_t = 0.1, value_name = "RATIO")]
    merging_threshold: f64,
}

impl TreeArgs {
    fn options(&self) -> TreeOptions {
        TreeOptions {
            add_allin_threshold: self.add_allin_threshold,
            force_allin_threshold: self.force_allin_threshold,
            merging_threshold: self.merging_threshold,
        }
    }
}

#[derive(Args)]
struct SolveArgs {
    /// Spot file (.json or .jsonl); `-` reads stdin.
    input: PathBuf,

    /// Write results here (JSONL) instead of stdout.
    #[arg(long, short, value_name = "FILE")]
    out: Option<PathBuf>,

    /// Maximum number of solver iterations per spot.
    #[arg(long, default_value_t = 1000, value_name = "N")]
    max_iterations: u32,

    /// Stop when exploitability is at most this percentage of the starting pot.
    #[arg(long, default_value_t = 0.3, value_name = "PCT_OF_POT")]
    target_exploitability: f64,

    /// Skip spots whose estimated memory exceeds this many GB.
    #[arg(long, default_value_t = 8.0, value_name = "G")]
    max_memory_gb: f64,

    /// Store the tree with 16-bit compression (about half the memory, slightly slower).
    #[arg(long)]
    compress: bool,

    /// Number of solver threads (default: all cores).
    #[arg(long, value_name = "N")]
    threads: Option<usize>,

    /// Print exploitability every 10 iterations to stderr.
    #[arg(long, short)]
    verbose: bool,

    /// If the solved strategy never plays the hero hand along `history` (so its EV and equity are
    /// undefined), solve again with the hand locked to hero's actions in `history`. This forces
    /// one combo, so the opponent's strategy can shift slightly (a warning says when it is large).
    #[arg(long)]
    lock_hero_line: bool,

    #[command(flatten)]
    tree: TreeArgs,
}

#[derive(Args)]
struct CheckArgs {
    /// Spot file (.json or .jsonl); `-` reads stdin.
    input: PathBuf,

    /// Write diagnostics here (JSONL) instead of stdout.
    #[arg(long, short, value_name = "FILE")]
    out: Option<PathBuf>,

    /// Memory limit used for the `fits_*` flags, in GB.
    #[arg(long, default_value_t = 8.0, value_name = "G")]
    max_memory_gb: f64,

    #[command(flatten)]
    tree: TreeArgs,
}

fn read_input(path: &PathBuf) -> io::Result<String> {
    if path.as_os_str() == "-" {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        Ok(text)
    } else {
        std::fs::read_to_string(path)
    }
}

fn open_output(path: &Option<PathBuf>) -> io::Result<Box<dyn Write>> {
    Ok(match path {
        Some(p) => Box::new(BufWriter::new(File::create(p)?)),
        None => Box::new(io::stdout()),
    })
}

fn run(cli: Cli) -> io::Result<bool> {
    let (input, out_path) = match &cli.command {
        Command::Solve(a) => (&a.input, &a.out),
        Command::Check(a) => (&a.input, &a.out),
    };
    let text = read_input(input)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", input.display())))?;
    let spots = parse_spots(&text);
    let mut out = open_output(out_path)?;

    if let Command::Solve(a) = &cli.command {
        if let Some(n) = a.threads {
            rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build_global()
                .map_err(io::Error::other)?;
        }
    }

    let total = spots.len();
    let (mut ok, mut skipped, mut failed) = (0, 0, 0);
    let started = Instant::now();
    for (i, raw) in spots.iter().enumerate() {
        let output: SpotOutput = match &cli.command {
            Command::Solve(a) => {
                if matches!(raw.kind, RawSpotKind::Solver(_)) {
                    eprintln!("[{}/{total}] {}: solving", i + 1, raw.spot_id);
                }
                let opts = SolveOptions {
                    max_iterations: a.max_iterations,
                    target_exploitability_pct: a.target_exploitability,
                    max_memory_gb: a.max_memory_gb,
                    compress: a.compress,
                    verbose: a.verbose,
                    lock_hero_line: a.lock_hero_line,
                };
                solve_spot(raw, &a.tree.options(), &opts)
            }
            Command::Check(a) => check_spot(raw, &a.tree.options(), a.max_memory_gb),
        };
        let value = &output.value;
        if output.is_error {
            failed += 1;
            eprintln!(
                "[{}/{total}] {}: error: {}",
                i + 1,
                raw.spot_id,
                value["error"].as_str().unwrap_or("?")
            );
        } else if value.get("skipped").is_some() {
            skipped += 1;
        } else {
            ok += 1;
            if let Command::Solve(_) = cli.command {
                eprintln!(
                    "[{}/{total}] {}: done, {} iterations, exploitability {}% of pot, {} s",
                    i + 1,
                    raw.spot_id,
                    value["iterations"],
                    value["exploitability_pct"],
                    value["seconds"]
                );
            }
        }
        serde_json::to_writer(&mut out, value)?;
        out.write_all(b"\n")?;
        out.flush()?;
    }
    eprintln!(
        "{total} spots: {ok} ok, {skipped} skipped, {failed} failed ({:.1} s)",
        started.elapsed().as_secs_f64()
    );
    Ok(failed == 0)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("postflop: {e}");
            ExitCode::from(2)
        }
    }
}
