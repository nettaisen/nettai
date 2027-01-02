//! Unified report-only AI tactical & behavioral diagnostics (exact 8-tick controller).
//!
//! Organized 1-to-1 with the 4 Battle Network skill pillars shown on the live dashboard:
//!   1. economy  — Custom Screen & Economy
//!   2. baiting  — Defenses, Auras & Baiting
//!   3. combat   — Combat & Positioning
//!   4. exe5     — EXE5 DS Mechanics
//!
//! Never used as training labels or promotion criteria.
//!
//! Usage:
//!   cargo run --release -p nettai-ai --example diagnostics -- path/to/weights.safetensors
//!   cargo run --release -p nettai-ai --example diagnostics -- path/to/weights.safetensors --only economy,baiting
//!   cargo run --release -p nettai-ai --example diagnostics -- --list

mod baiting;
mod combat;
mod economy;
mod exe5;

use nettai_ai::net::Network;
use std::sync::Arc;

const DEFAULT_SUITES: &[&str] = &["economy", "baiting", "combat", "exe5"];
const ALL_SUITES: &[&str] = &["economy", "baiting", "combat", "exe5", "exe5_party"];

fn print_suites() {
    println!("Diagnostic suites (1-to-1 with dashboard pillars; default: economy,baiting,combat,exe5):");
    println!("  economy     — Custom Screen & Economy (BugFix, 0-Chip OK, Smart L, No-Answer Aura, Cross counter-pick)");
    println!("  baiting     — Defenses, Auras & Baiting (Active/Delayed Aura WindRack & Tengu, Aura vs Tengu/WR, Shield, AntiDmg, AntiNavi, AntiRecov)");
    println!("  combat      — Combat & Positioning (SlashCross extra-col, 30-HP trade safety, BusterUp * cast)");
    println!("  exe5        — EXE5 DS Mechanics (Mic Shout, Party Switch rescue, Double Hero in Full Synchro, Party Support)");
    println!("  exe5_party  — EXE5 DS optional 120-game mirrored 3-Navi Party Change ON vs OFF Elo benchmark");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut weights_arg: Option<String> = None;
    let mut only: Option<Vec<String>> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--list" | "-l" | "--help" | "-h" => {
                print_suites();
                return;
            }
            "--only" => {
                i += 1;
                let spec = args.get(i).expect("--only requires a comma-separated list of suites");
                only = Some(spec.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect());
            }
            other if !other.starts_with('-') && weights_arg.is_none() => {
                weights_arg = Some(other.to_string());
            }
            other => {
                eprintln!("Unknown argument: {other}");
                print_suites();
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let path = weights_arg
        .or_else(|| std::env::var("NETTAI_AI_WEIGHTS").ok())
        .expect("Pass weights path as first arg or set NETTAI_AI_WEIGHTS");
    let net = Arc::new(Network::from_safetensors(&std::fs::read(&path).expect("read weights")).expect("parse weights"));

    let suites: Vec<&str> = match only {
        None => DEFAULT_SUITES.to_vec(),
        Some(ref list) if list.iter().any(|s| s == "all") => ALL_SUITES.to_vec(),
        Some(ref list) => {
            let mut out = Vec::new();
            for s in list {
                match s.as_str() {
                    "economy" | "screen" | "conservation" => out.push("economy"),
                    "baiting" | "defenses" | "aura" => out.push("baiting"),
                    "combat" | "positioning" | "trade" => out.push("combat"),
                    "exe5" => out.push("exe5"),
                    "exe5_party" | "party" => out.push("exe5_party"),
                    bad => {
                        eprintln!("Unknown suite: {bad}");
                        print_suites();
                        std::process::exit(2);
                    }
                }
            }
            out
        }
    };

    for suite in suites {
        println!("\n==================== {suite} ====================");
        match suite {
            "economy" => economy::run(&path, Arc::clone(&net)),
            "baiting" => baiting::run(&path, Arc::clone(&net)),
            "combat" => combat::run(&path, Arc::clone(&net)),
            "exe5" => exe5::run(&path, Arc::clone(&net)),
            "exe5_party" => exe5::run_party_elo(&path, Arc::clone(&net)),
            _ => unreachable!(),
        }
    }
}
