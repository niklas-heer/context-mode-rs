//! Policy programs: compiling them against the host interface, and checking what they may do.

use std::path::Path;
use std::sync::Arc;

use cm_core::{Error, Result, text};
use morrow::contract::{Contract, ContractFn, signature};
use morrow::{CompileLimits, CompileOptions, Diagnostic, Limits, Program, SourceSet};

pub const HOST_SOURCE: &str = include_str!("policy/host.mr");
pub const DEFAULT_SOURCE: &str = include_str!("policy/default.mr");
/// `DEFAULT_SOURCE`, compiled. A test keeps it current. Loading it takes a tenth of the time that compiling takes.
const DEFAULT_IMAGE: &[u8] = include_bytes!("policy/default.mrb");

/// Budget of one policy run. The built-in policy uses less than 1 % of the fuel.
pub const LIMITS: Limits = Limits {
    fuel: 500_000,
    memory_bytes: 4 * 1_048_576,
    call_depth: 64,
};

/// The only host function.
const FILE_SIZE: &str = "host.file_size";
const ROOT: &str = "policy";

/// Every function that a policy has to provide, and whether it may call [`FILE_SIZE`].
const EXPORTS: [(&str, bool); 5] = [
    ("pre_tool", true),
    ("post_tool", false),
    ("redactions", false),
    ("sandbox", false),
    ("weights", false),
];

/// A compiled policy.
#[derive(Clone)]
pub struct Policy {
    /// SHA-256 of the source.
    pub id: String,
    pub source: String,
    pub program: Arc<Program>,
}

/// Names the interface and the compiler, so that an image from another build is never mistaken for a current one.
/// The built-in image changes whenever either of them does.
pub fn build_tag() -> String {
    let mut tag = text::sha256_hex(&[HOST_SOURCE.as_bytes(), DEFAULT_IMAGE].concat());
    tag.truncate(8);
    tag
}

fn sources(source: &str) -> Result<SourceSet> {
    let mut set = SourceSet::new();
    set.add("host", HOST_SOURCE)
        .and_then(|_| set.add(ROOT, source))
        .map_err(|e| Error::invalid(format!("the policy cannot be read: {e}")))?;
    Ok(set)
}

fn compile_source(source: &str, include_tests: bool) -> Result<Arc<Program>> {
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    morrow::compile_with_options(&sources(source)?, ROOT, &options).map_err(|e| {
        Error::invalid(
            e.diagnostics()
                .first()
                .map_or_else(String::new, |d| place(d, source)),
        )
    })
}

/// `line:column: code message`
fn place(diagnostic: &Diagnostic, source: &str) -> String {
    let start = usize::try_from(diagnostic.span.start).unwrap_or(usize::MAX);
    let before = source.get(..start).unwrap_or(source);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
    format!("{line}:{column}: {} {}", diagnostic.code, diagnostic.message)
}

impl Policy {
    pub fn built_in() -> Result<Self> {
        let program = match morrow::load_program(DEFAULT_IMAGE) {
            Ok(program) => program,
            Err(_) => compile_source(DEFAULT_SOURCE, false)?,
        };
        Ok(Self {
            id: text::sha256_hex(DEFAULT_SOURCE.as_bytes()),
            source: DEFAULT_SOURCE.to_owned(),
            program,
        })
    }

    /// Compile and check against the interface.
    pub fn compile(source: &str) -> Result<Self> {
        let program = compile_source(source, false)?;
        check_contract(&program)?;
        Ok(Self {
            id: text::sha256_hex(source.as_bytes()),
            source: source.to_owned(),
            program,
        })
    }

    /// From an image that [`morrow::encode`] wrote for this source.
    pub fn from_image(source: &str, image: &[u8]) -> Option<Self> {
        Some(Self {
            id: text::sha256_hex(source.as_bytes()),
            source: source.to_owned(),
            program: morrow::load_program(image).ok()?,
        })
    }

    /// Run the tests in the source. Gives the number that passed.
    pub fn run_tests(&self) -> Result<usize> {
        let program = compile_source(&self.source, true)?;
        let report = morrow::run_tests(&program, LIMITS);
        match report.results.iter().find(|r| !r.passed) {
            None => Ok(report.passed),
            Some(failed) => {
                let why = failed
                    .trap
                    .as_ref()
                    .map_or("no case was checked", |t| t.message.as_str());
                Err(Error::invalid(format!("test \"{}\" failed: {why}", failed.name)))
            }
        }
    }
}

/// Read a policy file that the user named.
pub fn read_source(file: &Path) -> Result<String> {
    const MOST: u64 = 262_144;
    let size = file
        .metadata()
        .map_err(|e| Error::invalid(format!("{}: {e}", file.display())))?
        .len();
    if size > MOST {
        return Err(Error::invalid(format!(
            "{} is larger than {MOST} bytes",
            file.display()
        )));
    }
    cm_core::files::read_text(file).map_err(|e| Error::invalid(format!("{}: {e}", file.display())))
}

/// The built-in policy defines the contract: the same signatures, and at most the same host calls.
fn check_contract(program: &Program) -> Result<()> {
    if let Some(other) = program.externs.iter().find(|e| e.qualified_name != FILE_SIZE) {
        return Err(Error::invalid(format!(
            "the policy declares the host function `{}`, but only `{FILE_SIZE}` exists",
            other.qualified_name
        )));
    }
    let built_in = Policy::built_in()?.program;
    let exports = EXPORTS
        .iter()
        .filter_map(|(name, reads_size)| {
            let (_, function) = built_in.find_export(name)?;
            let uses = if *reads_size {
                vec![FILE_SIZE.to_owned()]
            } else {
                Vec::new()
            };
            Some(ContractFn {
                name: (*name).to_owned(),
                signature: signature(&built_in.types, &function.sig),
                uses: Some(uses),
            })
        })
        .collect();
    let externs = built_in
        .externs
        .iter()
        .map(|e| ContractFn {
            name: e.qualified_name.clone(),
            signature: signature(&built_in.types, &e.sig),
            uses: None,
        })
        .collect();
    let contract = Contract {
        interface: "host".to_owned(),
        externs,
        exports,
        consts: Vec::new(),
    };
    contract
        .verify(program)
        .map_err(|e| Error::invalid(format!("the policy does not fit the interface: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Write the image again with `UPDATE_POLICY_IMAGE=1 cargo test -p cm-policy image`.
    #[test]
    fn the_embedded_image_is_current() {
        let fresh = morrow::encode(&Policy::compile(DEFAULT_SOURCE).unwrap().program);
        if std::env::var_os("UPDATE_POLICY_IMAGE").is_some() {
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/policy/default.mrb");
            std::fs::write(file, &fresh).unwrap();
            return;
        }
        assert!(
            fresh == DEFAULT_IMAGE,
            "run UPDATE_POLICY_IMAGE=1 cargo test -p cm-policy image"
        );
    }

    #[test]
    fn the_policy_sources_are_formatted() {
        for source in [HOST_SOURCE, DEFAULT_SOURCE] {
            assert_eq!(morrow::format_source(source).unwrap(), source);
        }
    }
}
