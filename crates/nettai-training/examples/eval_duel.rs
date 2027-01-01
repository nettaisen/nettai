//! Exact Collector-parity evaluator (bit-for-bit identical to Python HybridPool.duel_seeds).
use nettai_ai::net::Network;
use nettai_ai::search::SearchConfig;
use nettai_training::collector::{Collector, CollectorConfig, SeatAgent};
use nettai_training::heuristic;
use std::path::PathBuf;
use std::sync::Arc;

fn elo_diff(w: usize, l: usize, d: usize) -> f64 {
    let n = (w + l + d).max(1) as f64;
    let p = ((w as f64 + 0.5 * d as f64) / n).clamp(1e-6, 1.0 - 1e-6);
    400.0 * (p / (1.0 - p)).log10()
}

fn main() {
    let wpath = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let tag = std::env::var("TAG").unwrap_or_else(|_| "eval".into());
    let games: Vec<String> = std::env::var("GAMES")
        .unwrap_or_else(|_| "exe6,exe5,exe4".into())
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mode = std::env::var("SUITE").unwrap_or_else(|_| "720g".into());
    let threads: usize = std::env::var("THREADS").ok().and_then(|s| s.parse().ok()).unwrap_or(96);
    let content = std::env::var("NETTAI_CONTENT").ok().map(PathBuf::from);
    let search_temp: f32 = std::env::var("SEARCH_TEMP").ok().and_then(|s| s.parse().ok()).unwrap_or(0.15);

    let net = Arc::new(Network::from_safetensors(&std::fs::read(&wpath).unwrap()).unwrap());
    let knobs = SearchConfig::from_network(&net, "hard").unwrap();
    let pa = SeatAgent::Neural {
        net,
        knobs,
        search_temp,
        screen_override: None,
        fight_override: None,
    };
    let pb = if let Ok(ow) = std::env::var("OPP_WEIGHTS") {
        let onet = Arc::new(Network::from_safetensors(&std::fs::read(&ow).unwrap()).unwrap());
        let oknobs = SearchConfig::from_network(&onet, "hard").unwrap();
        SeatAgent::Neural {
            net: onet,
            knobs: oknobs,
            search_temp,
            screen_override: None,
            fight_override: None,
        }
    } else {
        SeatAgent::Heuristic(heuristic::Level::Hard)
    };

    let cfg = CollectorConfig {
        games: games.clone(),
        threads,
        content,
        max_fight_ticks: 72_000,
        ..CollectorConfig::default()
    };
    let col = Collector::new(cfg).expect("collector");

    let hard: [u64; 3] = [9000, 24680, 97531];
    let rest: [u64; 3] = [13579, 24681, 86420];
    let unseen: [u64; 4] = [71001, 72002, 73003, 74004];

    let t0 = std::time::Instant::now();
    let run_suite = |seeds: &[u64]| -> (usize, usize, usize, usize, Vec<(String, usize, usize, usize, usize, usize)>) {
        let res = col.duel_seeds(20, pa.clone(), pb.clone(), seeds, true).expect("duel_seeds");
        let mut w = 0; let mut l = 0; let mut d = 0; let mut tr = 0;
        let mut per = Vec::new();
        for r in res {
            w += r.a_wins; l += r.b_wins; d += r.draws; tr += r.truncated;
            per.push((r.game, r.a_wins, r.b_wins, r.a_both, r.split, r.b_both));
        }
        (w, l, d, tr, per)
    };

    let (hw, hl, hd, ht, hper) = run_suite(&hard);
    let hsp: String = hper.iter().map(|(g, w, l, _, _, _)| format!("{g}:{w}-{l}")).collect::<Vec<_>>().join(" ");
    let (rw, rl, rd, rt, rper) = run_suite(&rest);
    let rsp: String = rper.iter().map(|(g, w, l, _, _, _)| format!("{g}:{w}-{l}")).collect::<Vec<_>>().join(" ");
    let (w720, l720, d720, t720) = (hw + rw, hl + rl, hd + rd, ht + rt);
    let sp720: String = hper
        .iter()
        .zip(rper.iter())
        .map(|((g, w1, l1, a1, s1, b1), (_, w2, l2, a2, s2, b2))| {
            format!("{g}:{}-{} (2-0={} 1-1={} 0-2={})", w1 + w2, l1 + l2, a1 + a2, s1 + s2, b1 + b2)
        })
        .collect::<Vec<_>>()
        .join(" | ");
    println!(
        "[{tag:18}] 720g {w720}-{l720}-{d720}(T{t720}) {:.2}% {:.1} Elo | HARD {hw}-{hl} ({hsp}) | REST {rw}-{rl} ({rsp}) ({:.0}s) :: {sp720}",
        100.0 * w720 as f64 / (w720 + l720 + d720).max(1) as f64,
        1500.0 + elo_diff(w720, l720, d720),
        t0.elapsed().as_secs_f64()
    );
    if mode == "1200g" {
        let t1 = std::time::Instant::now();
        let (uw, ul, ud, ut, uper) = run_suite(&unseen);
        let usp: String = uper.iter().map(|(g, w, l, _, _, _)| format!("{g}:{w}-{l}")).collect::<Vec<_>>().join(" ");
        let (ow, ol, od, ot) = (w720 + uw, l720 + ul, d720 + ud, t720 + ut);
        let sp1200: String = hper
            .iter()
            .zip(rper.iter())
            .zip(uper.iter())
            .map(|(((g, w1, l1, _, _, _), (_, w2, l2, _, _, _)), (_, w3, l3, _, _, _))| {
                format!("{g}:{}-{}", w1 + w2 + w3, l1 + l2 + l3)
            })
            .collect::<Vec<_>>()
            .join(" ");
        println!(
            "  *** [{tag}] UNSEEN480 {uw}-{ul}-{ud}(T{ut}) {:.1} ({usp}) | OFF1200 {ow}-{ol}-{od}(T{ot}) {:.2}% {:.1} Elo ({sp1200}) ({:.0}s) ***",
            1500.0 + elo_diff(uw, ul, ud),
            100.0 * ow as f64 / (ow + ol + od).max(1) as f64,
            1500.0 + elo_diff(ow, ol, od),
            t1.elapsed().as_secs_f64()
        );
    }
}
