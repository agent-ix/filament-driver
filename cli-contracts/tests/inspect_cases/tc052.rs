// SPDX-License-Identifier: AGPL-3.0-or-later
//! TC-052: `fsl inspect` takes a handoff directory only (FR-029). Expected
//! values come from the specification: exit codes, the document members, the
//! `handoff-read` locus and the option names a refusal must name. Refusal
//! message wording beyond the names the specification requires is not pinned.
use ix_trace_rs::trace;

use super::*;

/// Removes read permission from a directory and restores it on drop, so a
/// failing assertion still leaves a directory the temporary case can delete.
struct Unreadable(std::path::PathBuf);

impl Unreadable {
    fn new(path: std::path::PathBuf) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
                .expect("remove read permission");
            if std::fs::read_dir(&path).is_ok() {
                // A privileged user (root) reads through mode 000: the refusals
                // below still hold, but they no longer prove that nothing was read.
                eprintln!("note: mode 000 does not block reads here; no-read check is weaker");
            }
        }
        Self(path)
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }
}

fn refusal_text(output: &Captured, named: &[&str]) -> String {
    assert_eq!(output.0.status.code(), Some(20), "{output:?}");
    assert!(output.0.stderr.is_empty(), "{output:?}");
    let printed = output.stdout_text().expect("text stdout").to_owned();
    assert!(
        printed.starts_with("inspect: refusal (exit 20)\n"),
        "{printed}"
    );
    assert!(printed.contains("invalid-request"), "{printed}");
    for name in named {
        assert!(printed.contains(name), "{name} in {printed}");
    }
    printed
}

#[trace("TC-052", "FR-029-AC-1")]
#[test]
fn ac1_a_handoff_directory_verifies_as_json_and_as_text() -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    let value = verified(&inspect(&case, "handoff")?);
    assert_eq!(value["operation"], "inspect");
    assert_eq!(value["category"], "success");
    let text = case.run(&["inspect", "--handoff", "handoff"])?;
    assert_eq!(text.0.status.code(), Some(0), "{text:?}");
    assert!(text.0.stderr.is_empty(), "{text:?}");
    assert_eq!(text.stdout_text()?, "inspect: success (exit 0)\n");
    Ok(())
}

#[trace("TC-052", "FR-029-AC-2")]
#[test]
fn ac2_an_absent_directory_and_a_missing_sidecar_are_handoff_read_refusals(
) -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    let value = refusal(&inspect(&case, "absent")?, "handoff-read");
    assert_eq!(
        value["diagnostics"][0]["locus"],
        json!({"kind":"input","member":null,"operand":"absent","pointer":null})
    );
    let status = std::process::Command::new("cp")
        .args(["-r", "handoff", "H1"])
        .current_dir(case.directory())
        .status()
        .expect("copy the handoff");
    assert!(status.success());
    std::fs::remove_file(case.directory().join("H1/selection.json")).expect("remove sidecar");
    let value = refusal(&inspect(&case, "H1")?, "handoff-read");
    assert_eq!(value["diagnostics"][0]["locus"]["member"], "selection.json");
    Ok(())
}

#[trace("TC-052", "FR-029-AC-3")]
#[trace("TC-052", "FR-029-AC-9")]
#[test]
fn ac3_without_handoff_every_form_refuses_naming_it_and_reads_nothing() -> Result<(), ContractError>
{
    let case = handoff("handoff")?;
    let _unreadable = Unreadable::new(case.directory().join("handoff"));
    for args in [
        vec!["inspect"],
        vec!["inspect", "--format", "text"],
        vec!["inspect", "handoff"],
        vec!["inspect", "handoff/checked-package.json"],
    ] {
        refusal_text(&case.run(&args)?, &["--handoff"]);
    }
    let output = case.run(&["inspect", "--format", "json"])?;
    let value = document(&output, 20, "refusal");
    assert_eq!(value["diagnostics"][0]["code"], "invalid-request");
    assert!(value["diagnostics"][0]["message"]
        .as_str()
        .unwrap()
        .contains("--handoff"));
    Ok(())
}

#[trace("TC-052", "FR-029-AC-4")]
#[test]
fn ac4_the_package_file_is_not_a_handoff_directory() -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    let value = refusal(
        &inspect(&case, "handoff/checked-package.json")?,
        "handoff-read",
    );
    assert_eq!(
        value["diagnostics"][0]["locus"],
        json!({"kind":"input","member":null,"operand":"handoff/checked-package.json","pointer":null})
    );
    Ok(())
}

#[trace("TC-052", "FR-029-AC-5")]
#[test]
fn ac5_format_accepts_text_and_json_only() -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    let output = case.run(&["inspect", "--handoff", "handoff", "--format", "bogus"])?;
    refusal_text(&output, &["--format", "bogus"]);
    Ok(())
}

#[trace("TC-052", "FR-029-AC-6")]
#[test]
fn ac6_dot_is_refused_on_every_inspect_form() -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    for args in [
        vec!["inspect", "--handoff", "handoff", "--format", "dot"],
        vec!["inspect", "--handoff", "missing", "--format", "dot"],
        vec!["inspect", "--format", "dot"],
    ] {
        let printed = refusal_text(&case.run(&args)?, &["--format", "dot"]);
        assert!(!printed.contains("handoff-read"), "{printed}");
    }
    Ok(())
}

#[trace("TC-052", "FR-029-AC-7")]
#[trace("TC-052", "FR-029-AC-10")]
#[test]
fn ac7_ac10_help_names_no_dot_and_lists_inspect_as_executing() -> Result<(), ContractError> {
    let case = CliCase::from_environment()?;
    let root = case.run(&["--help"])?;
    let root = root.stdout_text()?;
    assert!(!root.contains("dot"), "{root}");
    let verb = case.run(&["inspect", "--help"])?;
    assert!(!verb.stdout_text()?.contains("dot"));
    assert!(
        root.contains("inspect options:\n  --handoff <directory>\n"),
        "{root}"
    );
    let line = root
        .lines()
        .find(|line| line.trim_start().starts_with("inspect "))
        .expect("inspect in Commands");
    assert!(!line.contains("Recognized;"), "{line}");
    Ok(())
}

#[trace("TC-052", "FR-029-AC-8")]
#[test]
fn ac8_no_node_view_or_unknown_option_is_offered() -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    let _unreadable = Unreadable::new(case.directory().join("handoff"));
    for (args, named) in [
        (
            vec!["inspect", "--handoff", "handoff", "--node", "X"],
            "--node",
        ),
        (
            vec!["inspect", "--handoff", "handoff", "--view", "package"],
            "--view",
        ),
        (
            vec!["inspect", "--handoff", "handoff", "--bogus"],
            "--bogus",
        ),
    ] {
        let printed = refusal_text(&case.run(&args)?, &[named]);
        assert!(!printed.contains("handoff-read"), "{printed}");
    }
    Ok(())
}

#[trace("TC-052", "FR-029-AC-9")]
#[test]
fn ac9_inspect_exits_zero_or_twenty_and_never_names_operation_not_routed(
) -> Result<(), ContractError> {
    let case = handoff("handoff")?;
    for args in [
        vec!["inspect"],
        vec!["inspect", "--format", "json"],
        vec!["inspect", "handoff"],
        vec!["inspect", "--handoff", "handoff"],
        vec!["inspect", "--handoff", "absent", "--format", "json"],
        vec!["inspect", "--format", "dot"],
        vec!["inspect", "--node", "X"],
    ] {
        let output = case.run(&args)?;
        let code = output.0.status.code();
        assert!(matches!(code, Some(0 | 20)), "{args:?}: {output:?}");
        assert!(
            !output.stdout_text()?.contains("operation-not-routed"),
            "{args:?}"
        );
    }
    Ok(())
}
