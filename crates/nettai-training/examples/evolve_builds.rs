//! CLI runner for Empirical Rating + MAP-Elites Evolutionary Build Discovery.
//!
//! Example:
//!   cargo run --release -p nettai-training --example evolve_builds -- \
//!     --out training/runs/evolved_builds --threads 96 --games exe6,exe5,exe4 --generations 20

use nettai_training::collector::{load_game, quiet_engine_panics};
use nettai_training::evolve_builds::{EvolveConfig, evolve_game, save_archive};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    quiet_engine_panics();
    let args: Vec<String> = std::env::args().collect();
    let mut out_dir = PathBuf::from("training/runs/evolved_builds");
    let mut content_dir = PathBuf::from("content");
    let mut games: Vec<String> = vec!["exe6".into(), "exe5".into(), "exe4".into()];
    let mut cfg = EvolveConfig::default();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--out" => {
                i += 1;
                out_dir = PathBuf::from(&args[i]);
            }
            "--content" => {
                i += 1;
                content_dir = PathBuf::from(&args[i]);
            }
            "--games" => {
                i += 1;
                games = args[i].split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            "--threads" => {
                i += 1;
                cfg.threads = args[i].parse()?;
            }
            "--seed" => {
                i += 1;
                cfg.seed = args[i].parse()?;
            }
            "--screen-deals" => {
                i += 1;
                cfg.screen_deals = args[i].parse()?;
            }
            "--generations" => {
                i += 1;
                cfg.generations = args[i].parse()?;
            }
            "--offspring" => {
                i += 1;
                cfg.offspring_per_gen = args[i].parse()?;
            }
            "--opponents" => {
                i += 1;
                cfg.eval_opponents = args[i].parse()?;
            }
            "--val-deals" => {
                i += 1;
                cfg.val_deals = args[i].parse()?;
            }
            "--max-ticks" => {
                i += 1;
                cfg.max_fight_ticks = args[i].parse()?;
            }
            "--level" => {
                i += 1;
                cfg.level = match args[i].as_str() {
                    "easy" => nettai_training::heuristic::Level::Easy,
                    "normal" => nettai_training::heuristic::Level::Normal,
                    "hard" => nettai_training::heuristic::Level::Hard,
                    other => return Err(format!("unknown level: {other}").into()),
                };
            }
            "--weights" => {
                i += 1;
                for p in args[i].split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    cfg.neural_weights.push(PathBuf::from(p));
                }
            }
            "--neural-full" => {
                cfg.neural_full = true;
            }
            "--seed-archive" => {
                i += 1;
                cfg.seed_archive = Some(PathBuf::from(&args[i]));
            }
            other => {
                return Err(format!("unknown arg: {other}").into());
            }
        }
        i += 1;
    }

    for (gi, game) in games.iter().enumerate() {
        let content = load_game(Some(&content_dir), game)?;
        let mut g_cfg = cfg.clone();
        g_cfg.seed = cfg.seed.wrapping_add((gi as u64 + 1) * 100_003);
        let archive = evolve_game(&content, game, &g_cfg)?;
        let path = out_dir.join(format!("{game}.toml"));
        save_archive(&path, &archive)?;
        println!("[{game}] Saved {} evolved competitive builds to {}", archive.builds.len(), path.display());
    }
    Ok(())
}
