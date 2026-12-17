//! Option parsing in the style of `getopt`, for the commands whose meaning depends on their options.

use super::analyze::Arg;

/// Options and operands of one command, without the command name.
#[derive(Debug, Default)]
pub struct Options<'a> {
    /// Name without dashes, and the value. `-20` is the option `#` with the value `20`.
    pub given: Vec<(String, Option<String>)>,
    /// For each of `given`, the position of the argument after it and its value.
    ends: Vec<usize>,
    pub operands: Vec<&'a Arg>,
    /// Position of the first operand.
    pub first_operand: Option<usize>,
}

/// How a command reads its options.
#[derive(Debug, Clone, Copy, Default)]
pub struct Spec {
    /// Short options that take a value.
    pub short: &'static str,
    /// Long options that take a value as the next argument.
    pub long: &'static [&'static str],
    /// Everything after the first operand belongs to the operand.
    pub stop_at_operand: bool,
    /// `NAME=value` may stand between the options.
    pub assignments: bool,
}

impl Spec {
    /// The long option that takes a value and that `name` means. GNU programs accept a shortened name.
    fn full_name<'a>(&self, name: &'a str) -> &'a str
    where
        Self: 'a,
    {
        let mut fits = self.long.iter().filter(|long| long.starts_with(name));
        match fits.next() {
            Some(long) if self.stop_at_operand && !self.long.contains(&name) => long,
            _ => name,
        }
    }
}

impl Options<'_> {
    pub fn has(&self, names: &[&str]) -> bool {
        self.given.iter().any(|(name, _)| names.contains(&name.as_str()))
    }

    /// Value of the last option with one of `names`.
    pub fn value(&self, names: &[&str]) -> Option<&str> {
        let (_, value) = self
            .given
            .iter()
            .rev()
            .find(|(name, _)| names.contains(&name.as_str()))?;
        value.as_deref()
    }
}

impl<'a> Options<'a> {
    /// Everything before the argument that holds the last option with one of `names`.
    pub fn before(&self, names: &[&str], args: &'a [Arg]) -> &'a [Arg] {
        let last = self
            .given
            .iter()
            .rposition(|(name, _)| names.contains(&name.as_str()));
        let end = last.and_then(|at| self.ends.get(at)).copied().unwrap_or_default();
        // Options of one argument share their end.
        let start = self.ends.iter().copied().filter(|e| *e < end).max();
        args.get(..start.unwrap_or_default()).unwrap_or_default()
    }

    /// Everything that follows the last option with one of `names`.
    pub fn after(&self, names: &[&str], args: &'a [Arg]) -> &'a [Arg] {
        let end = self.given.iter().zip(&self.ends).rev();
        end.into_iter()
            .find(|((name, _), _)| names.contains(&name.as_str()))
            .and_then(|(_, end)| args.get(*end..))
            .unwrap_or_default()
    }
}

pub fn parse(args: &[Arg], spec: Spec) -> Options<'_> {
    let mut out = Options::default();
    let mut rest = args.iter().enumerate();
    let mut only_operands = false;
    while let Some((index, arg)) = rest.next() {
        // Where the options of the argument before ended.
        out.ends.resize(out.given.len(), index);
        let text = arg.text();
        let is_option = text.len() > 1 && text.starts_with('-') && !only_operands;
        if !is_option && !only_operands && spec.assignments && !text.starts_with('/') && text.contains('=') {
            continue;
        }
        if !is_option {
            out.first_operand.get_or_insert(index);
            out.operands.push(arg);
            only_operands |= spec.stop_at_operand;
        } else if text == "--" {
            only_operands = true;
        } else if let Some(long) = text.strip_prefix("--") {
            let (name, mut value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (long, None),
            };
            let name = spec.full_name(name);
            if value.is_none() && spec.long.contains(&name) {
                value = rest.next().map(|(_, a)| a.text().to_owned());
            }
            out.given.push((name.to_owned(), value));
        } else {
            let cluster = text.strip_prefix('-').unwrap_or_default();
            if cluster.bytes().all(|b| b.is_ascii_digit()) {
                out.given.push(("#".to_owned(), Some(cluster.to_owned())));
                continue;
            }
            for (at, c) in cluster.char_indices() {
                if !spec.short.contains(c) {
                    out.given.push((c.to_string(), None));
                    continue;
                }
                let attached = cluster.get(at + c.len_utf8()..).unwrap_or_default();
                let value = if attached.is_empty() {
                    rest.next().map(|(_, a)| a.text().to_owned())
                } else {
                    Some(attached.to_owned())
                };
                out.given.push((c.to_string(), value));
                break;
            }
        }
    }
    out.ends.resize(out.given.len(), args.len());
    out
}
