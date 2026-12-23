// SPDX-License-Identifier: AGPL-3.0-or-later
//! The driver's dependency edges match its authorised layer inventory,
//! read from `cargo metadata`'s resolved
//! graph. FSL packages are identified by their source URL, and normal and
//! build edges both count.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use ix_trace_rs::{implements, trace};
use serde_json::Value;

/// The source of every package built from the FSL repository.
const FSL_SOURCE: &str = "git+https://github.com/agent-ix/filament-spec-language";
/// The FSL root crate, which is not a layer crate (ADR-011 §6.1 crate map).
const FSL_ROOT: &str = "filament-spec-language";

struct Package {
    name: String,
    source: Option<String>,
}

impl Package {
    fn is_fsl(&self) -> bool {
        self.source
            .as_deref()
            .is_some_and(|source| source.starts_with(FSL_SOURCE))
    }
}

struct Graph {
    packages: BTreeMap<String, Package>,
    /// Package id -> the package ids it reaches by a normal or build edge.
    deps: BTreeMap<String, Vec<String>>,
    root: String,
    driver_dev_dependencies: BTreeSet<String>,
    workspace_default_members: BTreeSet<String>,
}

/// Whether a Cargo metadata dependency edge enables the checker fixture feature
/// as a normal (non-development) dependency.
fn is_normal_fsl_test_support_dependency(dependency: &Value) -> bool {
    matches!(
        dependency["name"].as_str(),
        Some("fsl-semantics" | "fsl-semantics-check")
    ) && dependency["kind"].is_null()
        && dependency["features"]
            .as_array()
            .is_some_and(|features| features.iter().any(|feature| feature == "test-support"))
}

fn has_normal_fsl_test_support_dependency(dependencies: &[Value]) -> bool {
    dependencies
        .iter()
        .any(is_normal_fsl_test_support_dependency)
}

impl Graph {
    fn load() -> Self {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let output = Command::new(cargo)
            .args(["metadata", "--format-version", "1", "--locked", "--offline"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo metadata runs");
        assert!(
            output.status.success(),
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let metadata: Value = serde_json::from_slice(&output.stdout).expect("metadata is JSON");
        let metadata_packages = metadata["packages"].as_array().expect("packages");
        for package in metadata_packages {
            let package_name = package["name"].as_str().expect("package name");
            let dependencies = package["dependencies"]
                .as_array()
                .expect("package dependencies");
            assert!(
                !has_normal_fsl_test_support_dependency(dependencies),
                "package {package_name} enables fsl-semantics-check/test-support as a normal dependency"
            );
        }
        let packages = metadata_packages
            .iter()
            .map(|p| {
                (
                    p["id"].as_str().expect("id").to_owned(),
                    Package {
                        name: p["name"].as_str().expect("name").to_owned(),
                        source: p["source"].as_str().map(str::to_owned),
                    },
                )
            })
            .collect();
        let deps = metadata["resolve"]["nodes"]
            .as_array()
            .expect("resolve nodes")
            .iter()
            .map(|node| {
                let edges = node["deps"]
                    .as_array()
                    .expect("deps")
                    .iter()
                    .filter(|dep| {
                        dep["dep_kinds"]
                            .as_array()
                            .expect("dep_kinds")
                            .iter()
                            .any(|k| k["kind"].is_null() || k["kind"] == "build")
                    })
                    .map(|dep| dep["pkg"].as_str().expect("pkg").to_owned())
                    .collect();
                (node["id"].as_str().expect("node id").to_owned(), edges)
            })
            .collect();
        let root = metadata["resolve"]["root"]
            .as_str()
            .expect("root")
            .to_owned();
        let driver_dev_dependencies = metadata["packages"]
            .as_array()
            .expect("packages")
            .iter()
            .find(|package| package["id"].as_str() == Some(root.as_str()))
            .expect("root package")["dependencies"]
            .as_array()
            .expect("root dependencies")
            .iter()
            .filter(|dependency| dependency["kind"] == "dev")
            .map(|dependency| {
                dependency["name"]
                    .as_str()
                    .expect("dependency name")
                    .to_owned()
            })
            .collect();
        let workspace_default_members = metadata["workspace_default_members"]
            .as_array()
            .expect("workspace default members")
            .iter()
            .map(|id| id.as_str().expect("default member id").to_owned())
            .collect();
        Self {
            packages,
            deps,
            root,
            driver_dev_dependencies,
            workspace_default_members,
        }
    }

    fn package(&self, id: &str) -> &Package {
        &self.packages[id]
    }

    fn deps_of(&self, id: &str) -> impl Iterator<Item = &Package> {
        self.deps[id].iter().map(|dep| self.package(dep))
    }

    fn ids_named(&self, name: &str) -> Vec<&str> {
        self.packages
            .iter()
            .filter(|(_, p)| p.name == name)
            .map(|(id, _)| id.as_str())
            .collect()
    }

    fn reachable_from(&self, start: &str) -> BTreeSet<&str> {
        let mut seen = BTreeSet::new();
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            for next in &self.deps[id] {
                if seen.insert(next.as_str()) {
                    pending.push(next);
                }
            }
        }
        seen
    }

    #[implements("FR-001-AC-26")]
    fn forbidden_fsl_cli_packages(&self, start: &str) -> BTreeSet<&str> {
        self.reachable_from(start)
            .into_iter()
            .map(|id| self.package(id).name.as_str())
            .filter(|name| matches!(*name, "xtask" | "fsl-conformance"))
            .chain(
                self.deps_of(start)
                    .filter(|package| package.name == "fsl-jit")
                    .map(|package| package.name.as_str()),
            )
            .collect()
    }
}

#[trace("FR-001-AC-1")]
#[test]
fn consumer_manifest_guard_rejects_normal_test_support_and_allows_dev_only() {
    for name in ["fsl-semantics", "fsl-semantics-check"] {
        let normal_dependency = serde_json::json!({
            "name": name,
            "kind": null,
            "features": ["test-support"],
        });
        let dev_dependency = serde_json::json!({
            "name": name,
            "kind": "dev",
            "features": ["test-support"],
        });

        assert!(
            has_normal_fsl_test_support_dependency(&[normal_dependency]),
            "normal {name}/test-support is forbidden"
        );
        assert!(
            !has_normal_fsl_test_support_dependency(&[dev_dependency]),
            "dev-only {name}/test-support is allowed"
        );
    }
}

#[trace("FR-001-AC-26")]
#[test]
fn cli_tooling_edge_guard_detects_each_forbidden_package() {
    for candidate in ["xtask", "fsl-conformance", "fsl-jit"] {
        let packages = [
            (
                "cli",
                Package {
                    name: "fsl-cli".to_owned(),
                    source: None,
                },
            ),
            (
                "command",
                Package {
                    name: "fsl-command".to_owned(),
                    source: None,
                },
            ),
            (
                "candidate",
                Package {
                    name: candidate.to_owned(),
                    source: Some(FSL_SOURCE.to_owned()),
                },
            ),
        ]
        .into_iter()
        .map(|(id, package)| (id.to_owned(), package))
        .collect();
        let mut graph = Graph {
            packages,
            deps: BTreeMap::from([
                ("cli".to_owned(), vec!["command".to_owned()]),
                ("command".to_owned(), vec!["candidate".to_owned()]),
                ("candidate".to_owned(), Vec::new()),
            ]),
            root: "cli".to_owned(),
            driver_dev_dependencies: BTreeSet::new(),
            workspace_default_members: BTreeSet::new(),
        };

        assert_eq!(
            graph.forbidden_fsl_cli_packages("cli"),
            if candidate == "fsl-jit" {
                BTreeSet::new()
            } else {
                BTreeSet::from([candidate])
            },
            "transitive CLI edge to {candidate}"
        );
        graph
            .deps
            .insert("cli".to_owned(), vec!["candidate".to_owned()]);
        assert_eq!(
            graph.forbidden_fsl_cli_packages("cli"),
            BTreeSet::from([candidate]),
            "the direct CLI edge to {candidate} must fail"
        );
    }
}

#[trace(
    "FR-001-AC-1",
    "FR-001-AC-11",
    "FR-001-AC-26",
    "FR-012-AC-13",
    "FR-014-AC-2",
    "FR-014-AC-3"
)]
#[test]
fn tc_005_driver_edges_match_the_adr_011_allow_list() {
    let graph = Graph::load();
    assert_eq!(graph.package(&graph.root).name, "filament-driver");

    // §6.1 driver row: FSL layer crates (including replay-settle's terminal
    // record constructors), filament-exact
    // (FSL's caller-owned Cancel API), CG, IR's model crate (E5's reader and `CheckedNodeId`),
    // RT (retained native program/arena types), FSV (shared catalog owner types), serde, serde_json (FR-331 bounds
    // projection), the compile-time `ix-trace-rs` attributes and thiserror, and
    // `filament-checked`, the FR-400 bottom-rank owner of the checked value types
    // `Capability` and `AdmittedIntegerDivision` the driver reads and exposes. Never
    // the FSL root crate.
    let direct: BTreeSet<&str> = graph
        .deps_of(&graph.root)
        .map(|p| p.name.as_str())
        .collect();
    let expected: BTreeSet<&str> = [
        "fsl-analyze",
        "fsl-command",
        "fsl-foundation",
        "fsl-model-intake",
        "fsl-package-base",
        "fsl-package-read",
        "fsl-package-write",
        "fsl-qualification",
        "fsl-replay",
        "fsl-replay-base",
        "fsl-replay-engine",
        "fsl-replay-planner",
        "fsl-replay-settle",
        "fsl-replay-spine",
        "fsl-route",
        "fsl-semantics-check",
        "fsl-semantics-library",
        "fsl-semantics-model",
        "fsl-semantics-value",
        "filament-exact",
        "filament-checked",
        "filament-contract-codegen",
        "filament-contract-model",
        "filament-contract-runtime",
        "ix-trace-rs",
        "filament-canonical",
        "filament-observation",
        "filament-semantic-value",
        "serde",
        "serde_json",
        "thiserror",
    ]
    .into_iter()
    .collect();
    assert_eq!(direct, expected);
    assert_eq!(
        graph.driver_dev_dependencies,
        [
            "arch-lint",
            "fsl-semantics-check",
            "xtask",
            "fsl-qualification",
            "fsl-eval",
            "filament-spec-language",
            "filament-eval",
            "tempfile"
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
    assert!(
        graph.reachable_from(&graph.root).iter().all(|id| !matches!(
            graph.package(id).name.as_str(),
            "filament-cache" | "filament-plugin-host" | "ix-cli-kit"
        )),
        "the filament-driver transitive dependency closure reaches a downstream implementation crate"
    );
    let driver_fsl: Vec<&Package> = graph.deps_of(&graph.root).filter(|p| p.is_fsl()).collect();
    let driver_fsl_names: BTreeSet<&str> = driver_fsl
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    let expected_fsl_names: BTreeSet<&str> = expected
        .iter()
        .copied()
        .filter(|name| name.starts_with("fsl-"))
        .collect();
    assert_eq!(
        driver_fsl_names, expected_fsl_names,
        "direct FSL edges match the allowed owner crates"
    );
    assert_eq!(
        driver_fsl.len(),
        expected_fsl_names.len(),
        "each allowed direct FSL crate has exactly one package identity"
    );
    assert!(driver_fsl.iter().all(|p| p.name != FSL_ROOT));

    let runtime = graph.ids_named("filament-contract-runtime");
    assert_eq!(runtime.len(), 1, "one runtime package");
    assert!(
        graph.reachable_from(runtime[0]).iter().all(|id| {
            let package = graph.package(id);
            !package.is_fsl() && !matches!(package.name.as_str(),
                "filament-contract-model" | "filament-contract-ir" | "filament-driver" | "filament-contract-codegen")
        }),
        "the runtime's normal/build closure reaches an upstream compiler, IR/model or driver package"
    );

    assert_eq!(graph.ids_named("filament-driver").len(), 1);
    let cli = graph.ids_named("fsl-cli");
    assert_eq!(cli.len(), 1, "one CLI package");
    assert!(
        graph.forbidden_fsl_cli_packages(cli[0]).is_empty(),
        "fsl-cli's normal/build dependencies include forbidden packages: {:?}",
        graph.forbidden_fsl_cli_packages(cli[0])
    );
    let cli_direct: BTreeSet<&str> = graph.deps_of(cli[0]).map(|p| p.name.as_str()).collect();
    for required in [
        "filament-driver",
        "filament-cache",
        "filament-plugin-host",
        "ix-cli-kit",
        "filament-semantic-value",
        "fsl-package-base",
        "fsl-package-read",
        "fsl-package-write",
        "fsl-replay-base",
        "fsl-replay-engine",
        "fsl-replay-spine",
        "fsl-replay-certificate-check",
        "fsl-semantics-check",
        "fsl-semantics-library",
        "fsl-semantics-value",
    ] {
        assert!(
            cli_direct.contains(required),
            "fsl-cli must directly depend on {required}"
        );
    }
    assert!(
        graph.workspace_default_members.contains(cli[0]),
        "fsl-cli is a workspace default member"
    );
    let cache = graph.ids_named("filament-cache");
    if !cache.is_empty() {
        assert_eq!(cache.len(), 1, "one downstream cache implementation");
        assert!(
            graph.deps_of(cache[0]).any(|p| p.name == "filament-driver"),
            "filament-cache must depend on the driver-owned cache interface"
        );
    }

    // CG's replay adapters use fsl-replay and fsl-analyze; it owns low-level
    // replay request and witness data through fsl-replay-base, while SMT
    // certificate decoding and certificate structures are owned by
    // fsl-replay-certificate-check. fsl-route owns the shared routing
    // vocabulary (Candidate, EvidenceKind, Mode, ProviderOrigin and
    // BackendDescriptor) and RouteDisposition used by routed generation.
    // Remaining direct facades supply model, evaluation, foundation and
    // semantics APIs used by generation.
    let cg = graph.ids_named("filament-contract-codegen");
    assert_eq!(cg.len(), 1, "one CG revision");
    let cg_fsl: Vec<&Package> = graph.deps_of(cg[0]).filter(|p| p.is_fsl()).collect();
    let cg_fsl_names: BTreeSet<&str> = cg_fsl.iter().map(|p| p.name.as_str()).collect();
    let expected_cg_fsl_names: BTreeSet<&str> = [
        "fsl-analyze",
        "fsl-eval",
        "fsl-foundation",
        "fsl-model-intake",
        "fsl-package",
        "fsl-replay",
        "fsl-replay-base",
        "fsl-replay-certificate-check",
        "fsl-replay-engine",
        "fsl-route",
        "fsl-semantics",
    ]
    .into_iter()
    .collect();
    assert_eq!(
        cg_fsl_names, expected_cg_fsl_names,
        "codegen direct FSL edges match the owner inventory"
    );
    assert_eq!(
        cg_fsl.len(),
        expected_cg_fsl_names.len(),
        "each codegen direct FSL crate has exactly one package identity"
    );

    // The driver's model crate is the one CG's IR crate re-exports, so a
    // `CheckedPackageV2` the driver reads is the type CG generates from.
    let driver_model: Vec<&String> = graph.deps[&graph.root]
        .iter()
        .filter(|id| graph.package(id).name == "filament-contract-model")
        .collect();
    assert_eq!(driver_model.len(), 1);
    let cg_ir: Vec<&String> = graph.deps[cg[0]]
        .iter()
        .filter(|id| graph.package(id).name == "filament-contract-ir")
        .collect();
    assert_eq!(cg_ir.len(), 1, "CG has one IR edge");
    assert!(
        graph.deps[cg_ir[0]].contains(driver_model[0]),
        "the driver's `filament-contract-model` ({}) is not CG's IR's",
        driver_model[0]
    );

    // One copy of `filament-contract-model` across the whole graph, so the
    // driver's direct edge, CG's IR crate and FSL's `fsl-package` all resolve
    // the same package id and no IR type crosses between copies.
    assert_eq!(
        graph.ids_named("filament-contract-model").len(),
        1,
        "one filament-contract-model copy"
    );
    let fsl_package = graph.ids_named("fsl-package");
    assert_eq!(fsl_package.len(), 1, "one FSL package emitter");
    assert!(
        graph
            .reachable_from(fsl_package[0])
            .contains(driver_model[0].as_str()),
        "FSL's package emitter must resolve the same model package as the driver and CG"
    );
}

#[trace("FR-001-AC-1")]
#[test]
fn tc_005_codegen_direct_fsl_edges_match_authorized_inventory() {
    let graph = Graph::load();
    let codegen = graph.ids_named("filament-contract-codegen");
    assert_eq!(codegen.len(), 1, "one codegen package");
    let direct_fsl: Vec<&Package> = graph
        .deps_of(codegen[0])
        .filter(|package| package.is_fsl())
        .collect();
    let actual: BTreeSet<&str> = direct_fsl
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    let expected: BTreeSet<&str> = [
        "fsl-analyze",
        "fsl-eval",
        "fsl-foundation",
        "fsl-model-intake",
        "fsl-package",
        "fsl-replay",
        "fsl-replay-base",
        "fsl-replay-certificate-check",
        "fsl-replay-engine",
        "fsl-route",
        "fsl-semantics",
    ]
    .into_iter()
    .collect();

    assert_eq!(
        actual, expected,
        "codegen's direct FSL owners are authorized"
    );
    assert_eq!(
        direct_fsl.len(),
        expected.len(),
        "each authorized codegen FSL owner has exactly one package id"
    );
}

#[trace("FR-001-AC-1")]
#[test]
fn tc_005_driver_direct_fsl_edges_match_authorized_inventory() {
    let graph = Graph::load();
    let driver = graph.ids_named("filament-driver");
    assert_eq!(driver.len(), 1, "one driver package");
    let direct_fsl: Vec<&Package> = graph
        .deps_of(driver[0])
        .filter(|package| package.is_fsl())
        .collect();
    let actual: BTreeSet<&str> = direct_fsl
        .iter()
        .map(|package| package.name.as_str())
        .collect();
    let expected: BTreeSet<&str> = [
        "fsl-analyze",
        "fsl-command",
        "fsl-foundation",
        "fsl-model-intake",
        "fsl-package-base",
        "fsl-package-read",
        "fsl-package-write",
        "fsl-qualification",
        "fsl-replay",
        "fsl-replay-base",
        "fsl-replay-engine",
        "fsl-replay-planner",
        "fsl-replay-settle",
        "fsl-replay-spine",
        "fsl-route",
        "fsl-semantics-check",
        "fsl-semantics-library",
        "fsl-semantics-model",
        "fsl-semantics-value",
    ]
    .into_iter()
    .collect();

    assert_eq!(
        actual, expected,
        "driver's direct FSL owners are authorized"
    );
    assert_eq!(
        direct_fsl.len(),
        expected.len(),
        "each authorized driver FSL owner has exactly one package id"
    );
}
