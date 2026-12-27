//! The `ix fsl` module: its manifest and its packaging.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use ix_module::manifest::{DispatchMode, ModuleManifest};
use ix_trace_rs::trace;

const MANIFEST: &str = include_str!("../../module/ix-module.toml");

#[trace("FR-034-AC-1")]
#[test]
fn the_manifest_claims_fsl_and_passes_everything_through() {
    let manifest = ModuleManifest::parse(MANIFEST).expect("module manifest");
    assert_eq!(manifest.id.to_string(), "agent-ix/fsl");
    let [command] = manifest.commands.as_slice() else {
        panic!("one command");
    };
    let [route] = command.routes.as_slice() else {
        panic!("one route");
    };
    assert_eq!(command.root, "fsl");
    assert!(route.path.is_empty());
    assert_eq!(route.executable.entrypoint, "bin/fsl");
    assert_eq!(route.executable.mode, DispatchMode::Passthrough);
    let platforms: Vec<_> = manifest
        .compatibility
        .platforms
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        platforms,
        [
            "linux/x86_64",
            "linux/aarch64",
            "macos/x86_64",
            "macos/aarch64"
        ]
    );
}

/// `make module-package` with `arguments`, printed and not run.
fn module_package(arguments: &[&str]) -> std::process::Output {
    Command::new("make")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
        .env_remove("MAKEFLAGS")
        .args(["--no-print-directory", "module-package"])
        .args(["CARGO=cargo", "MODULE_TOOLS=tools"])
        .args(arguments)
        .output()
        .expect("make")
}

#[trace("FR-034-AC-2")]
#[test]
fn module_package_packages_each_platform_with_the_pinned_tool() {
    let printed = module_package(&["--dry-run", "VERSION=1.2.3"]);
    assert!(printed.status.success());
    let printed = String::from_utf8(printed.stdout).expect("UTF-8");
    let revision = printed
        .split_once(" --rev ")
        .and_then(|(_, rest)| rest.split(' ').next())
        .expect("a pinned tool");
    assert!(
        revision.len() == 40 && revision.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{revision} is not a full commit"
    );
    let (_, package) = printed
        .split_once("tools/bin/ix-module-release package ")
        .expect("the package command");
    let arguments: Vec<_> = package
        .split_whitespace()
        .filter(|word| *word != "\\")
        .collect();
    let expected = [
        "--version",
        "\"1.2.3\"",
        "--module",
        "module",
        "--out",
        "dist/ix-module",
        "--beside",
        "fsl-plugin-launch",
        "linux/x86_64=dist/bin/x86_64-unknown-linux-gnu/fsl",
        "linux/aarch64=dist/bin/aarch64-unknown-linux-gnu/fsl",
        "macos/x86_64=dist/bin/x86_64-apple-darwin/fsl",
        "macos/aarch64=dist/bin/aarch64-apple-darwin/fsl",
    ];
    assert_eq!(arguments, expected);
}

#[trace("FR-034-AC-2")]
#[test]
fn module_package_stops_without_a_version() {
    let refused = module_package(&["VERSION="]);
    assert!(!refused.status.success());
    let said = String::from_utf8_lossy(&refused.stdout);
    assert!(said.contains("name the version"), "{said}");
    assert!(!said.contains("ix-module-release"), "{said}");
}

/// The text of one job of the release workflow.
fn release_job(name: &str) -> &'static str {
    let workflow = include_str!("../../.github/workflows/release.yml");
    let (_, job) = workflow
        .split_once(&format!("\n  {name}:\n"))
        .expect("the job");
    // The next line at the indentation of a job name starts another job.
    let end = job
        .match_indices("\n  ")
        .find(|(at, _)| job[at + 3..].starts_with(|next: char| next.is_ascii_alphabetic()))
        .map_or(job.len(), |(at, _)| at);
    &job[..end]
}

#[trace("FR-034-AC-3")]
#[test]
fn the_release_publishes_the_module_of_the_archived_programs() {
    let module = release_job("module");
    assert!(module.contains("needs: build\n"), "{module}");
    let unpacked = module
        .find("tar -C \"dist/bin/")
        .expect("archives unpacked");
    let packaged = module
        .find("make module-package VERSION=\"$VERSION\"")
        .expect("module packaged");
    let uploaded = module.find("path: dist/ix-module/").expect("uploaded");
    assert!(unpacked < packaged && packaged < uploaded, "{module}");

    let publish = release_job("publish");
    assert!(publish.contains("needs: [build, module]\n"), "{publish}");
    assert!(
        publish.contains("sha256sum -- *.tar.gz *.tar ix-index.json > SHA256SUMS.txt"),
        "{publish}"
    );
}
