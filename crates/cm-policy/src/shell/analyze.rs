//! Walks a parsed command line. Finds every command in it and what reaches the standard output that the agent sees.

use std::collections::HashMap;
use std::rc::Rc;

use super::open::{Opened, open, start_dir};
use super::parse::{Node, Redirect, RedirectOp, Simple, SubKind, Word, parse};
use super::tools;

/// Longer input is not parsed.
const MAX_INPUT: usize = 256 * 1024;
/// Most commands visited, function bodies counted at each call.
const MAX_VISITS: u32 = 4_096;
const MAX_NESTING: u32 = 96;
/// Most scripts inside scripts, such as `bash -c "bash -c …"`, and most nested function calls.
const MAX_SCRIPTS: u32 = 8;

/// What a command line does, as far as the text shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Analysis {
    /// False when a part of the text could not be parsed. `calls` is then incomplete.
    pub parsed: bool,
    /// Every simple command, also inside wrappers, substitutions and function bodies.
    pub calls: Vec<Call>,
    /// An HTTP reply body reaches the standard output.
    pub http: Option<Http>,
    /// A Gradle, Maven or sbt build prints its log.
    pub build: Option<String>,
    /// Files that are printed whole.
    pub dumps: Vec<String>,
    /// The output is nothing but parts of files that were asked for by range.
    pub bounded_read: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Call {
    /// Command and arguments after quote removal.
    pub argv: Vec<String>,
    /// `NAME=value` in front of the command.
    pub assigns: Vec<String>,
    /// The command name is not in the text, for example `$CMD`.
    pub opaque: bool,
    pub reads: Vec<String>,
    pub writes: Vec<String>,
    /// Directory that relative paths start from, when an earlier `cd` changed it.
    pub dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http {
    pub url: Option<String>,
    /// A plain GET of a public address, so another client can repeat it.
    pub plain_get: bool,
}

/// One argument, with what its substitutions put into it.
#[derive(Debug, Clone, Default)]
pub struct Arg {
    text: String,
    literal: bool,
    /// Holds `$( )`, backticks or a variable.
    computed: bool,
    content: Content,
    /// `<( )`: the content is in a file, and not in the argument.
    is_file: bool,
}

impl Arg {
    pub fn new(text: &str, literal: bool) -> Self {
        Self {
            text: text.to_owned(),
            literal,
            computed: !literal,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub const fn is_literal(&self) -> bool {
        self.literal
    }
}

/// Large content that a stream carries.
#[derive(Debug, Clone, Default)]
pub struct Content {
    pub http: Option<Http>,
    pub build: Option<String>,
    pub files: Vec<String>,
}

impl Content {
    fn add(&mut self, other: Self) {
        self.http = self.http.take().or(other.http);
        self.build = self.build.take().or(other.build);
        self.files.extend(other.files);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shape {
    #[default]
    Silent,
    /// A range of a file.
    Range,
    Other,
}

/// What a command reads or prints.
#[derive(Debug, Clone, Default)]
pub struct Flow {
    pub content: Content,
    pub shape: Shape,
    /// The text itself, when the command line holds it.
    pub text: Option<String>,
}

impl Flow {
    fn add(&mut self, other: Self) {
        self.content.add(other.content);
        self.shape = match (self.shape, other.shape) {
            (Shape::Silent, shape) | (shape, Shape::Silent) => shape,
            (Shape::Range, Shape::Range) => Shape::Range,
            _ => Shape::Other,
        };
        self.text = match (self.text.take(), other.text) {
            (Some(a), Some(b)) => Some(a + &b),
            (a, b) => a.or(b),
        };
    }
}

#[derive(Debug, Clone)]
enum Dir {
    /// Where the command line starts.
    Start,
    At(String),
    Unknown,
}

struct Walker {
    out: Analysis,
    functions: HashMap<String, Rc<Node>>,
    variables: HashMap<String, Content>,
    dir: Dir,
    visits: u32,
    /// Scripts and functions that are open.
    depth: u32,
    /// All levels that are open. Bounds the stack.
    nesting: u32,
    /// What redirections send to the terminal or to standard error.
    shown: Flow,
}

pub fn analyze(text: &str) -> Analysis {
    let mut walker = Walker {
        out: Analysis {
            parsed: true,
            ..Analysis::default()
        },
        functions: HashMap::new(),
        variables: HashMap::new(),
        dir: Dir::Start,
        visits: 0,
        depth: 0,
        nesting: 0,
        shown: Flow::default(),
    };
    let mut flow = walker.script(text, &Flow::default());
    flow.add(std::mem::take(&mut walker.shown));
    let mut out = walker.out;
    out.http = flow.content.http;
    out.build = flow.content.build;
    out.dumps = flow.content.files;
    out.dumps.dedup();
    out.bounded_read = out.parsed && flow.shape == Shape::Range;
    out
}

/// Where the standard output goes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sink {
    Inherit,
    Shown,
    Away,
}

impl Walker {
    fn script(&mut self, text: &str, input: &Flow) -> Flow {
        if text.len() > MAX_INPUT || self.depth >= MAX_SCRIPTS {
            self.out.parsed = false;
            return Flow::default();
        }
        let Ok(nodes) = parse(text) else {
            self.out.parsed = false;
            return Flow::default();
        };
        self.depth += 1;
        let flow = self.list(&nodes, input);
        self.depth -= 1;
        flow
    }

    fn list(&mut self, nodes: &[Node], input: &Flow) -> Flow {
        let mut flow = Flow::default();
        for node in nodes {
            flow.add(self.node(node, input));
        }
        flow
    }

    /// Go one level deeper. Past a limit the rest counts as not understood.
    fn deeper(&mut self, step: impl FnOnce(&mut Self) -> Flow) -> Flow {
        self.visits = self.visits.saturating_add(1);
        if self.visits > MAX_VISITS || self.nesting >= MAX_NESTING {
            self.out.parsed = false;
            return Flow::default();
        }
        self.nesting += 1;
        let flow = step(self);
        self.nesting -= 1;
        flow
    }

    fn node(&mut self, node: &Node, input: &Flow) -> Flow {
        self.deeper(|walker| walker.node_inside(node, input))
    }

    fn node_inside(&mut self, node: &Node, input: &Flow) -> Flow {
        match node {
            Node::Simple(simple) => self.simple(simple, input),
            Node::Pipe(stages) => {
                let dir = self.dir.clone();
                let mut flow = input.clone();
                for stage in stages {
                    flow = self.node(stage, &flow);
                }
                self.dir = dir;
                flow
            }
            Node::Group {
                words,
                body,
                redirects,
                subshell,
            } => {
                let dir = self.dir.clone();
                for word in words {
                    self.arg(word);
                }
                let (input, sink, _, _) = self.redirects(redirects, input);
                let flow = self.list(body, &input);
                if *subshell {
                    self.dir = dir;
                }
                self.send(flow, sink)
            }
            Node::Function { name, body } => {
                self.functions.insert(name.clone(), Rc::clone(body));
                // The body is checked even when the function is never called here. It prints nothing yet.
                let shown = self.shown.clone();
                let dir = self.dir.clone();
                self.node(body, &Flow::default());
                self.shown = shown;
                self.dir = dir;
                Flow::default()
            }
        }
    }

    fn send(&mut self, flow: Flow, sink: Sink) -> Flow {
        match sink {
            Sink::Inherit => flow,
            Sink::Shown => {
                self.shown.add(flow);
                Flow::default()
            }
            Sink::Away => Flow::default(),
        }
    }

    /// Standard input, the target of the output, and the files that redirections read and write.
    fn redirects(&mut self, redirects: &[Redirect], input: &Flow) -> (Flow, Sink, Vec<String>, Vec<String>) {
        let mut input = input.clone();
        let mut sink = Sink::Inherit;
        let mut reads = Vec::new();
        let mut writes = Vec::new();
        for redirect in redirects {
            let target = self.arg(&redirect.target);
            match redirect.op {
                RedirectOp::In => {
                    let mut content = target.content;
                    if target.literal {
                        content.files.extend(self.path(&target.text));
                    }
                    reads.push(target.text);
                    input = Flow {
                        content,
                        ..Flow::default()
                    };
                }
                RedirectOp::HereDoc | RedirectOp::HereString => {
                    let body = match &redirect.heredoc {
                        Some(body) => body.get().map(|w| self.arg(w)).unwrap_or_default(),
                        None => target,
                    };
                    input = Flow {
                        content: body.content,
                        shape: Shape::Other,
                        text: Some(body.text),
                    };
                }
                RedirectOp::Dup => {
                    if redirect.fd.unwrap_or(1) == 1 && target.text == "2" {
                        sink = Sink::Shown;
                    }
                }
                RedirectOp::Out | RedirectOp::OutBoth => {
                    if redirect.op == RedirectOp::OutBoth || redirect.fd.unwrap_or(1) == 1 {
                        sink = if tools::is_terminal(&target.text) {
                            Sink::Shown
                        } else {
                            Sink::Away
                        };
                    }
                    writes.push(target.text);
                }
            }
        }
        (input, sink, reads, writes)
    }

    /// Walk the substitutions of a word and say what they put into it.
    fn arg(&mut self, word: &Word) -> Arg {
        let mut content = Content::default();
        for name in &word.vars {
            if let Some(known) = self.variables.get(name) {
                content.add(known.clone());
            }
        }
        let mut is_file = false;
        for sub in &word.subs {
            let dir = self.dir.clone();
            let flow = self.list(&sub.body, &Flow::default());
            self.dir = dir;
            if sub.kind != SubKind::WriteTo {
                content.add(flow.content);
            }
            is_file |= sub.kind != SubKind::Text;
        }
        Arg {
            text: word.text.clone(),
            literal: word.is_literal(),
            computed: word.dynamic,
            content,
            is_file,
        }
    }

    fn simple(&mut self, simple: &Simple, input: &Flow) -> Flow {
        let mut assigns = Vec::new();
        for (name, value) in &simple.assigns {
            let value = self.arg(value);
            assigns.push(format!("{name}={}", value.text));
            if simple.words.is_empty() {
                self.variables.insert(name.clone(), value.content);
            }
        }
        let args: Vec<Arg> = simple.words.iter().map(|w| self.arg(w)).collect();
        let (input, sink, reads, writes) = self.redirects(&simple.redirects, input);
        if args.is_empty() && reads.is_empty() && writes.is_empty() {
            return Flow::default();
        }
        let call = Call {
            assigns,
            reads,
            writes,
            ..Call::default()
        };
        let flow = self.run(&args, &input, call);
        self.send(flow, sink)
    }

    /// One command and the commands that it starts.
    fn run(&mut self, args: &[Arg], input: &Flow, call: Call) -> Flow {
        // Every level of wrappers copies the words, so a long list costs more.
        let words = u32::try_from(args.len() / 64).unwrap_or(u32::MAX);
        self.visits = self.visits.saturating_add(words);
        self.deeper(|walker| walker.run_inside(args, input, call))
    }

    fn run_inside(&mut self, args: &[Arg], input: &Flow, mut call: Call) -> Flow {
        let first = args.first().cloned().unwrap_or_default();
        let name = first.text.rsplit('/').next().unwrap_or_default().to_owned();
        call.argv = args.iter().map(|a| a.text.clone()).collect();
        call.opaque = !args.is_empty() && !first.literal;
        call.dir = match &self.dir {
            Dir::At(dir) => Some(dir.clone()),
            Dir::Start | Dir::Unknown => None,
        };
        let opened = open(&name, args);
        if opened == [Opened::ScriptFromInput] && input.text.is_none() {
            call.opaque = true;
        }
        self.out.calls.push(call);

        let nothing = Flow::default();
        // The input of `xargs` becomes arguments.
        let (added, input) = if name == "xargs" {
            (added_by_xargs(args, input), &nothing)
        } else {
            (Vec::new(), input)
        };
        let before = self.dir.clone();
        if let Some(dir) = start_dir(&name, args) {
            self.change_dir(&[dir]);
        }
        let mut shown = None;
        for inner in &opened {
            let (flow, visible) = match inner {
                Opened::Inner(start) => {
                    let args = [args.get(*start..).unwrap_or_default(), &added].concat();
                    (self.run(&args, input, Call::default()), true)
                }
                Opened::Hidden(start, end) => {
                    let args = args.get(*start..*end).unwrap_or_default();
                    (self.run(args, input, Call::default()), false)
                }
                Opened::Script(text) => (self.script(text, input), true),
                Opened::HiddenScript(text) => (self.script(text, input), false),
                Opened::ScriptFromInput => match &input.text {
                    Some(text) => (self.script(text, &Flow::default()), true),
                    None => continue,
                },
            };
            if visible {
                shown = Some(flow);
            }
        }
        // These run in the same shell, so a `cd` inside them stays.
        if !matches!(&*name, "eval" | "builtin" | "command" | "time") {
            self.dir = before;
        }
        if let Some(flow) = shown {
            return flow;
        }
        if let Some(body) = self.functions.get(&name).cloned()
            && self.depth < MAX_SCRIPTS
        {
            self.depth += 1;
            let flow = self.node(&body, input);
            self.depth -= 1;
            return flow;
        }
        self.leaf(&name, args.get(1..).unwrap_or_default(), input)
    }

    /// What a command that starts no other command prints.
    fn leaf(&mut self, name: &str, args: &[Arg], input: &Flow) -> Flow {
        let printed = |content| Flow {
            content,
            shape: Shape::Other,
            text: None,
        };
        match name {
            "cd" | "pushd" => {
                self.change_dir(args);
                return Flow::default();
            }
            "echo" | "printf" => return echo(args),
            _ if tools::is_silent(name) => return Flow::default(),
            _ => {}
        }
        let mut content = Content {
            http: tools::http(name, args).or_else(|| tools::inline_http(name, args, input.text.as_deref())),
            build: tools::build(name, args),
            ..Content::default()
        };
        if content.http.is_some() || content.build.is_some() {
            return printed(content);
        }
        let Some(filter) = tools::filter(name, args) else {
            return printed(content);
        };
        let mut source = Content::default();
        let reads_input = filter.files.is_empty() || filter.files.iter().any(|a| a.text == "-");
        if reads_input {
            source.add(input.content.clone());
        }
        for file in filter.files {
            source.add(file.content.clone());
            if file.literal && file.text != "-" {
                source.files.extend(self.path(&file.text));
            }
        }
        let range = filter.range && !source.files.is_empty();
        let text = input.text.clone().filter(|_| reads_input && filter.whole);
        if filter.keeps_http {
            content.http = source.http;
        }
        if filter.whole {
            content.build = source.build;
            content.files = source.files;
        }
        Flow {
            content,
            shape: if range { Shape::Range } else { Shape::Other },
            text,
        }
    }

    fn change_dir(&mut self, args: &[Arg]) {
        let target = args.iter().find(|a| !a.text.starts_with('-') || a.text == "-");
        self.dir = match target {
            Some(arg) if arg.literal && arg.text != "-" => self.path(&arg.text).map_or(Dir::Unknown, Dir::At),
            None => Dir::At("~".to_owned()),
            Some(_) => Dir::Unknown,
        };
    }

    /// `path` from the directory where the command line starts. `None` when that is not known.
    fn path(&self, path: &str) -> Option<String> {
        if path.starts_with(['/', '~']) {
            return Some(path.to_owned());
        }
        match &self.dir {
            Dir::Start => Some(path.to_owned()),
            Dir::At(dir) => Some(format!("{}/{path}", dir.trim_end_matches('/'))),
            Dir::Unknown => None,
        }
    }
}

/// The arguments that `xargs` adds to its command, or one unknown argument.
fn added_by_xargs(args: &[Arg], input: &Flow) -> Vec<Arg> {
    const MOST: usize = 64;
    // With `-I` the input goes to a place in the command instead.
    if args
        .iter()
        .any(|a| a.text.starts_with("-I") || a.text.starts_with("--replace"))
    {
        return Vec::new();
    }
    let word = Arg::new;
    match &input.text {
        Some(text) => text
            .split_whitespace()
            .take(MOST)
            .map(|w| word(w, true))
            .collect(),
        None => vec![word("$@", false)],
    }
}

fn echo(args: &[Arg]) -> Flow {
    let mut content = Content::default();
    let mut computed = false;
    for arg in args.iter().filter(|a| !a.is_file) {
        content.add(arg.content.clone());
        computed |= arg.computed;
    }
    let words = args
        .iter()
        .map(Arg::text)
        .filter(|t| !matches!(*t, "-n" | "-e" | "-ne" | "-en"));
    Flow {
        content,
        shape: if computed { Shape::Other } else { Shape::Silent },
        text: Some(words.collect::<Vec<_>>().join(" ") + "\n"),
    }
}
