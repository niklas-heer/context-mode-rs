//! `cargo test --release -p cm-sandbox -- --ignored --nocapture measure`

use std::time::Instant;

use cm_core::CancelToken;
use cm_core::exec::{ApprovedExec, ExitKind, Grant, Language, Runner as _};

use crate::world::{TIERS, World, request};

#[test]
#[ignore = "prints timings, checks nothing"]
fn measure_shell_true() {
    const RUNS: usize = 200;
    for scope in [true, false] {
        let mut w = World::new();
        if !scope {
            w.env.vars.remove("XDG_RUNTIME_DIR");
        }
        for tier in TIERS {
            let (sandbox, ctx) = (w.sandbox(tier), w.ctx());
            let exec = ApprovedExec::from_gate(request(Language::Shell, "true"), Grant::default());
            let mut times = Vec::new();
            for _ in 0..=RUNS {
                let start = Instant::now();
                let out = sandbox.run(&ctx, &exec, &CancelToken::new()).unwrap();
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                assert_eq!(out.exit, ExitKind::Code(0));
            }
            let first = times.remove(0);
            times.sort_by(f64::total_cmp);
            println!(
                "{:8} scope {scope:5}: p50 {:.1} ms, p95 {:.1} ms, first run with checks {first:.1} ms",
                tier.as_str(),
                times[RUNS / 2],
                times[RUNS * 95 / 100],
            );
        }
    }
}
