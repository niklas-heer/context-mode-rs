//! Option parsing in the style of `getopt`, for the commands whose meaning depends on their options.

use super::analyze::Arg;

/// Options and operands of one command, without the command name.
#[derive(Debug, Default)]
pub struct Options<'a> {
    /// Name without dashes, and the value. `-20` is the option `#` with the value `20`.
    pub given: Vec<(String, Option<String>)>,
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

pub fn parse(args: &[Arg], spec: Spec) -> Options<'_> {
    let mut out = Options::default();
    let mut rest = args.iter().enumerate();
    let mut only_operands = false;
    while let Some((index, arg)) = rest.next() {
        let text = arg.text();
        let is_option = text.len() > 1 && text.starts_with('-') && !only_operands;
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
    out
}
