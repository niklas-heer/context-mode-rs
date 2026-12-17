//! The JavaScript that Pi, OMP and OpenCode load (AG-4). One file each, because OpenCode loads every file of its
//! plugin directory as a plugin.

use serde_json::Value;

/// First line of each file, by which we know it again.
pub const HEADER: &str = "// Written by `context-mode-rs setup`. Changes are lost at the next upgrade.\n";

const BRIDGE: &str = include_str!("../shims/bridge.js");
const PI: &str = include_str!("../shims/pi.js");
const OMP: &str = include_str!("../shims/omp.js");
const OPENCODE: &str = include_str!("../shims/opencode.js");

pub fn pi(program: &str, home: Option<&str>) -> String {
    render("pi", program, home, PI)
}

pub fn omp(program: &str, home: Option<&str>) -> String {
    render("omp", program, home, OMP)
}

pub fn opencode(program: &str, home: Option<&str>) -> String {
    render("opencode", program, home, OPENCODE)
}

fn render(agent: &str, program: &str, home: Option<&str>, host: &str) -> String {
    let program = Value::from(program);
    let mut args = vec!["bridge", "--agent", agent];
    args.extend(home.into_iter().flat_map(|home| ["--home", home]));
    let args = Value::from(args);
    format!(
        "{HEADER}const PROGRAM = {program};\nconst ARGS = {args};\nconst AGENT = \"{agent}\";\n\n{BRIDGE}\n{host}"
    )
}
