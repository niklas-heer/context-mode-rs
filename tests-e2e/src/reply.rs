//! The result of a tool call, and what the specification fixes about its text.

use serde_json::Value;

#[derive(Debug, Clone)]
pub struct Reply {
    pub blocks: Vec<String>,
    pub is_error: bool,
}

/// First line of a run (EX-3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub exit: String,
    pub bytes: u64,
    pub tier: String,
}

impl Reply {
    /// From the `result` of `tools/call`.
    #[track_caller]
    pub fn from_mcp(result: &Value) -> Self {
        let content = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("no content: {result}"));
        Self {
            blocks: content
                .iter()
                .map(|b| {
                    b["text"]
                        .as_str()
                        .unwrap_or_else(|| panic!("no text block: {b}"))
                        .to_owned()
                })
                .collect(),
            is_error: result["isError"].as_bool().unwrap_or(false),
        }
    }

    /// From a bridge message. A failed call has `ok: false` and one `error`.
    #[track_caller]
    pub fn from_bridge(message: &Value) -> Self {
        if message["ok"] == false {
            return Self {
                blocks: vec![message["error"].as_str().expect("an error text").to_owned()],
                is_error: true,
            };
        }
        let blocks = message["blocks"]
            .as_array()
            .unwrap_or_else(|| panic!("no blocks: {message}"));
        Self {
            blocks: blocks.iter().map(|b| b.as_str().unwrap().to_owned()).collect(),
            is_error: message["isError"].as_bool().unwrap_or(false),
        }
    }

    pub fn text(&self) -> String {
        self.blocks.join("\n")
    }

    pub fn bytes(&self) -> usize {
        self.blocks.iter().map(String::len).sum()
    }

    #[track_caller]
    pub fn ok(self) -> Self {
        assert!(!self.is_error, "the tool failed: {}", self.text());
        self
    }

    /// Requires an error of one line (MC-6) and gives it.
    #[track_caller]
    pub fn error(&self) -> String {
        assert!(self.is_error, "expected an error, got: {}", self.text());
        let text = self.text();
        assert_eq!(text.trim_end().lines().count(), 1, "an error is one line: {text}");
        assert!(!text.contains('\u{1b}'), "an error has no colour codes: {text:?}");
        text
    }

    /// Requires an error with this code.
    #[track_caller]
    pub fn error_code(&self, code: &str) -> String {
        let text = self.error();
        assert!(text.contains(code), "expected {code}: {text}");
        text
    }

    #[track_caller]
    pub fn head(&self) -> Head {
        let text = self.text();
        let line = text.lines().next().unwrap_or_default();
        let parts: Vec<&str> = line.split(" · ").collect();
        let field = |i: usize, before: &str, after: &str| {
            parts
                .get(i)
                .and_then(|p| p.strip_prefix(before)?.strip_suffix(after))
                .unwrap_or_else(|| panic!("not `exit <code> · <bytes> B · sandbox <tier>`: {line}"))
                .to_owned()
        };
        Head {
            exit: field(0, "exit ", ""),
            bytes: field(1, "", " B").replace(',', "").parse().expect("a byte count"),
            tier: field(2, "sandbox ", "")
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned(),
        }
    }

    #[track_caller]
    pub fn has(&self, needle: &str) -> &Self {
        assert!(
            self.text().contains(needle),
            "{needle:?} is missing in: {}",
            self.text()
        );
        self
    }

    #[track_caller]
    pub fn lacks(&self, needle: &str) -> &Self {
        assert!(
            !self.text().contains(needle),
            "{needle:?} must not be in: {}",
            self.text()
        );
        self
    }

    /// The first source handle in the text, such as `s12`.
    #[track_caller]
    pub fn handle(&self) -> String {
        handles(&self.text())
            .first()
            .cloned()
            .unwrap_or_else(|| panic!("no source handle in: {}", self.text()))
    }
}

/// All source handles in `text`, in order.
pub fn handles(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|w| {
            w.strip_prefix('s')
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(str::to_owned)
        .collect()
}

/// All journal numbers in pointers like `#12 (900 B) ctx_resume(seq: 12)`.
pub fn pointers(text: &str) -> Vec<i64> {
    text.split("seq: ")
        .skip(1)
        .filter_map(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .collect()
}
