//! Landlock rules: a second wall behind the mounts of the `bwrap` tier, and the only file wall of the other one.

use std::path::Path;

use landlock::{
    ABI, Access as _, AccessFs, AccessNet, BitFlags, CompatLevel, Compatible as _, LandlockStatus,
    PathBeneath, PathFd, Ruleset, RulesetAttr as _, RulesetCreated, RulesetCreatedAttr as _, RulesetError,
    Scope,
};

use super::frame::Landlock;

const NEWEST: ABI = ABI::V10;

/// Enforce the rules. Returns the ABI of the kernel, 0 without Landlock.
pub fn restrict(rules: &Landlock) -> Result<u8, String> {
    let enforced = enforce(rules).map_err(|e| format!("the sandbox step `landlock` failed: {e}"))?;
    if enforced < rules.min_abi {
        return Err(format!(
            "Landlock ABI {enforced} is too old for this tier, which needs ABI {}",
            rules.min_abi
        ));
    }
    Ok(enforced)
}

fn enforce(rules: &Landlock) -> Result<u8, RulesetError> {
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(NEWEST))?
        .scope(Scope::from_all(NEWEST))?;
    if rules.no_network {
        ruleset = ruleset.handle_access(AccessNet::from_all(NEWEST))?;
    }
    let mut created = ruleset.create()?;
    for path in &rules.read {
        created = allow(created, path, AccessFs::from_read(NEWEST))?;
    }
    // Without this right, a run reaches only sockets that it created itself.
    let write = AccessFs::from_all(NEWEST) & !BitFlags::from(AccessFs::ResolveUnix);
    for path in &rules.write {
        created = allow(created, path, write)?;
    }
    Ok(match created.restrict_self()?.landlock {
        LandlockStatus::Available { effective_abi, .. } => effective_abi as u8,
        _ => 0,
    })
}

/// A path that does not exist needs no rule.
fn allow(
    ruleset: RulesetCreated,
    path: &Path,
    access: BitFlags<AccessFs>,
) -> Result<RulesetCreated, RulesetError> {
    let Ok(fd) = PathFd::new(path) else {
        return Ok(ruleset);
    };
    let access = if path.is_dir() {
        access
    } else {
        access & AccessFs::from_file(NEWEST)
    };
    ruleset.add_rule(PathBeneath::new(fd, access))
}

/// The ABI of the running kernel, 0 without Landlock. Restricts nothing.
pub fn kernel_abi() -> u8 {
    let supported = |abi: &ABI| {
        let fs = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(*abi));
        let net = AccessNet::from_all(*abi);
        let all = match fs {
            Ok(r) if !net.is_empty() => r.handle_access(net),
            other => other,
        };
        let scope = Scope::from_all(*abi);
        let all = match all {
            Ok(r) if !scope.is_empty() => r.scope(scope),
            other => other,
        };
        all.and_then(Ruleset::create).is_ok()
    };
    [
        ABI::V10,
        ABI::V9,
        ABI::V6,
        ABI::V5,
        ABI::V4,
        ABI::V3,
        ABI::V2,
        ABI::V1,
    ]
    .iter()
    .find(|abi| supported(abi))
    .map_or(0, |abi| *abi as u8)
}
