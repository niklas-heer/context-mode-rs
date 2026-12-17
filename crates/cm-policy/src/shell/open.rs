//! Commands that run another command: `sudo`, `env`, `xargs`, `bash -c`, `eval` and the like.

use cm_core::text::shell_quote;

use super::analyze::Arg;
use super::options::{self, Spec};

#[derive(Debug, PartialEq, Eq)]
pub enum Opened {
    /// The inner command starts at this argument. Its output is the output of the wrapper.
    Inner(usize),
    /// The inner command is this range, and its output is not shown as it is.
    Hidden(usize, usize),
    /// Text that a shell runs.
    Script(String),
    /// Text that a shell runs, with output that is not shown as it is.
    HiddenScript(String),
    /// A shell that runs what it reads on standard input.
    ScriptFromInput,
}

const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "dash", "ksh", "ash"];

/// Options of the plain wrappers, and how many operands stand before the inner command.
fn wrapper(name: &str) -> Option<(Spec, usize)> {
    let spec = |short, long| Spec {
        short,
        long,
        stop_at_operand: true,
        assignments: name == "sudo",
    };
    let found = match name {
        "sudo" | "doas" => (
            spec(
                "ughpCrtTUDR",
                &[
                    "user",
                    "group",
                    "host",
                    "prompt",
                    "chdir",
                    "role",
                    "type",
                    "other-user",
                    "chroot",
                    "close-from",
                    "command-timeout",
                ],
            ),
            0,
        ),
        "env" => (
            spec("uCPSa", &["unset", "chdir", "split-string", "argv0", "env0-from"]),
            0,
        ),
        "nohup" | "setsid" | "builtin" | "unbuffer" | "chronic" | "coproc" | "command" => (spec("", &[]), 0),
        "time" => (spec("fo", &["format", "output"]), 0),
        "nice" => (spec("n", &["adjustment"]), 0),
        "ionice" => (spec("cnpPu", &["class", "classdata"]), 0),
        "stdbuf" => (spec("ioe", &["input", "output", "error"]), 0),
        "timeout" => (spec("sk", &["signal", "kill-after"]), 1),
        "exec" => (spec("a", &[]), 0),
        "xargs" => (
            spec(
                "nIPLdaEs",
                &[
                    "max-args",
                    "max-procs",
                    "max-lines",
                    "delimiter",
                    "arg-file",
                    "max-chars",
                ],
            ),
            0,
        ),
        "watch" => (spec("n", &["interval"]), 0),
        _ => return None,
    };
    Some(found)
}

/// Commands inside `args`, where `args` starts with the command name `name`.
pub fn open(name: &str, args: &[Arg]) -> Vec<Opened> {
    let rest = args.get(1..).unwrap_or_default();
    match name {
        _ if SHELLS.contains(&name) => shell(rest).into_iter().collect(),
        "su" => {
            let spec = Spec {
                short: "cgGsw",
                long: &["command", "group", "shell"],
                stop_at_operand: false,
                assignments: false,
            };
            let parsed = options::parse(rest, spec);
            let script = parsed.value(&["c", "command"]);
            script.map(|s| Opened::Script(s.to_owned())).into_iter().collect()
        }
        "eval" => vec![Opened::Script(join(rest))],
        "trap" => rest
            .first()
            .filter(|a| !a.text().starts_with('-'))
            .map(|a| Opened::Script(a.text().to_owned()))
            .into_iter()
            .collect(),
        "rtk" => {
            let skip = if rest.first().is_some_and(|a| a.text() == "proxy") {
                2
            } else {
                1
            };
            (args.len() > skip)
                .then_some(Opened::Inner(skip))
                .into_iter()
                .collect()
        }
        // The wrapper stores the output, so nothing of the inner command is shown as it is.
        cm_core::consts::NAME if rest.first().is_some_and(|a| a.text() == "run") => {
            let Some(start) = args.iter().position(|a| a.text() == "--") else {
                return Vec::new();
            };
            match args.get(start + 1..) {
                Some([script]) => vec![Opened::HiddenScript(script.text().to_owned())],
                _ => vec![Opened::Hidden(start + 1, args.len())],
            }
        }
        "find" | "fd" | "fdfind" => nested_arguments(args),
        _ => plain(name, rest).into_iter().collect(),
    }
}

/// The option of `env` that splits its value into more arguments.
const SPLIT: &[&str] = &["S", "split-string"];

/// The directory in which a wrapper starts its command.
pub fn start_dir(name: &str, args: &[Arg]) -> Option<Arg> {
    let names: &[&str] = match name {
        "env" => &["C", "chdir"],
        "sudo" | "doas" => &["D", "chdir"],
        _ => return None,
    };
    let rest = args.get(1..)?;
    let (spec, _) = wrapper(name)?;
    let parsed = options::parse(rest, spec);
    if name == "env" && parsed.has(SPLIT) {
        // The command that `plain` makes of it has the option too.
        return None;
    }
    let dir = parsed.value(names)?;
    let known = rest.iter().all(|a| a.is_literal() || !a.text().ends_with(dir));
    Some(Arg::new(dir, known))
}

fn plain(name: &str, rest: &[Arg]) -> Option<Opened> {
    let (spec, skip) = wrapper(name)?;
    let parsed = options::parse(rest, spec);
    if name == "command" && parsed.has(&["v", "V"]) {
        return None;
    }
    if name == "env"
        && let Some(text) = parsed.value(SPLIT)
    {
        // `env` puts the words of the text in place of the option and reads its arguments again.
        let quoted = |args: &[Arg]| args.iter().map(|a| shell_quote(a.text())).collect::<Vec<_>>();
        let words = [
            vec!["env".to_owned()],
            quoted(parsed.before(SPLIT, rest)),
            split_string(text),
            quoted(parsed.after(SPLIT, rest)),
        ];
        return Some(Opened::Script(words.concat().join(" ")));
    }
    let mut start = parsed.first_operand? + skip;
    if matches!(name, "env" | "sudo" | "doas") {
        // A single dash is the option `-i` of `env`. Each argument with an equals sign is a variable, whatever its name.
        start += usize::from(rest.get(start).is_some_and(|a| a.text() == "-"));
        start += rest
            .iter()
            .skip(start)
            .take_while(|a| a.text().contains('='))
            .count();
    }
    (start < rest.len()).then_some(Opened::Inner(start + 1))
}

/// The words that `env -S` makes of `text`, each written for a shell. Operators of a shell are ordinary characters there.
fn split_string(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    // The word between double quotes of a shell, where only a variable keeps its meaning.
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let plain = match (c, quote) {
            (' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r', None) => {
                words.extend(word.take());
                continue;
            }
            ('#', None) if word.is_none() => break,
            ('\'' | '"', None) => {
                quote = Some(c);
                word.get_or_insert_default();
                continue;
            }
            (_, Some(open)) if c == open => {
                quote = None;
                continue;
            }
            ('$', None | Some('"')) => {
                word.get_or_insert_default().push('$');
                continue;
            }
            ('\\', _) => match (chars.next(), quote) {
                (Some('_'), None) => {
                    words.extend(word.take());
                    continue;
                }
                (Some('c'), None) => break,
                (Some('_'), Some('"')) => ' ',
                (Some('n'), None | Some('"')) => '\n',
                (Some('t'), None | Some('"')) => '\t',
                (Some('r'), None | Some('"')) => '\r',
                (Some(c), Some('\'')) if !matches!(c, '\\' | '\'') => {
                    word.get_or_insert_default().push_str("\\\\");
                    c
                }
                (Some(c), _) => c,
                (None, _) => '\\',
            },
            (c, _) => c,
        };
        let word = word.get_or_insert_default();
        if matches!(plain, '"' | '\\' | '$' | '`') {
            word.push('\\');
        }
        word.push(plain);
    }
    words.extend(word);
    words.iter().map(|w| format!("\"{w}\"")).collect()
}

fn shell(rest: &[Arg]) -> Option<Opened> {
    let spec = Spec {
        short: "oO",
        long: &["rcfile", "init-file"],
        stop_at_operand: true,
        assignments: false,
    };
    let parsed = options::parse(rest, spec);
    let operand = parsed.first_operand.and_then(|i| rest.get(i));
    if parsed.has(&["c"]) {
        return operand.map(|a| Opened::Script(a.text().to_owned()));
    }
    let reads_input = operand.is_none() || parsed.has(&["s"]);
    let only_reports = parsed.has(&["version", "help"]);
    (reads_input && !only_reports).then_some(Opened::ScriptFromInput)
}

/// `find … -exec cmd … \;` and `fd … -x cmd …`.
fn nested_arguments(args: &[Arg]) -> Vec<Opened> {
    let starts = |a: &Arg| {
        matches!(
            a.text(),
            "-exec" | "-execdir" | "-ok" | "-okdir" | "-x" | "-X" | "--exec" | "--exec-batch"
        )
    };
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = args.iter().skip(at).position(starts) {
        let start = at + found + 1;
        let len = args
            .iter()
            .skip(start)
            .position(|a| matches!(a.text(), ";" | "+"))
            .unwrap_or(args.len().saturating_sub(start));
        if len > 0 {
            out.push(Opened::Hidden(start, start + len));
        }
        at = start + len;
    }
    out
}

fn join(args: &[Arg]) -> String {
    args.iter().map(Arg::text).collect::<Vec<_>>().join(" ")
}
