// SPDX-License-Identifier: AGPL-3.0-or-later
//! Explicit authentic capture recipe; absent from ordinary test selection.

use std::{fs, io, path::PathBuf, process::Command, sync::Arc, time::Duration};

use filament_contract_codegen::kani::run::capture::{
    KaniLaunchCapture, KaniLaunchObserver, KaniLaunchPhase,
};
use filament_contract_codegen::kani::run::launch::LaunchOutcome;
use filament_contract_codegen::state_frame_capture_support as fixture;
use filament_contract_codegen::{
    execute_kani_obligation, KaniExecutionRequest, KaniInstallation, KaniRunOutcome, ProofCeilings,
    WitnessDecodeLimits,
};
use filament_exact::{Bounds, Cancel, StorageBudget, StorageClass};
use ix_trace_rs::trace;
use serde_json::json;

#[path = "../src/frame_replay.rs"]
#[allow(dead_code)] // only the capture and its transport are used here
mod frame_replay;

#[derive(Debug)]
struct CaptureLaunches(PathBuf);

impl KaniLaunchObserver for CaptureLaunches {
    fn observe(&self, launch: KaniLaunchCapture<'_>) -> io::Result<()> {
        let phase = match launch.phase {
            KaniLaunchPhase::Proof => "proof",
            KaniLaunchPhase::Witness => "witness",
        };
        let directory = self.0.join(format!("{phase}-{}", launch.launcher_pid));
        fs::create_dir(&directory)?;
        let mut record = json!({
            "launcher_pid": launch.launcher_pid, "phase": phase,
            "launcher": launch.launcher, "crate_directory": launch.crate_directory,
            "target_directory": launch.target_directory, "arguments": launch.arguments,
            "selections": launch.selections, "applied_ceilings": launch.applied_ceilings,
            "memory": launch.memory,
        });
        match launch.outcome {
            LaunchOutcome::Completed {
                exited_successfully,
                exit_code,
                terminating_signal,
                streams,
            } => {
                fs::write(directory.join("stdout"), &streams.stdout)?;
                fs::write(directory.join("stderr"), &streams.stderr)?;
                record["outcome"] = json!({"kind":"completed", "exited_successfully":exited_successfully,
                    "exit_code":exit_code,"terminating_signal":terminating_signal});
            }
            other => {
                record["outcome"] = json!({"kind":"incomplete", "original":format!("{other:?}")})
            }
        }
        match launch.report {
            Ok(Some(bytes)) => fs::write(directory.join("report"), bytes)?,
            Ok(None) => record["report"] = json!({"kind":"absent"}),
            Err(refusal) => {
                record["report"] = json!({"kind":"refused", "original":format!("{refusal:?}")})
            }
        }
        fs::write(
            directory.join("launch.json"),
            serde_json::to_vec_pretty(&record)?,
        )
    }
}

#[test]
#[ignore = "parent-authorized actual merged cohort and durable root only; runs real Kani"]
#[trace("TC-035", "FR-026-AC-5", "FR-026-AC-8")]
fn capture_real_native_frame_pair_for_fresh_cli_replay() {
    let root = PathBuf::from(
        std::env::var_os("QSL4334_CAPTURE_ROOT").expect("new durable attempt root outside target"),
    );
    let target = PathBuf::from(std::env::var_os("CARGO_TARGET_DIR").expect("sole assigned target"));
    fs::create_dir(&root).expect("new attempt root; never overwrite a capture");
    let root = root.canonicalize().unwrap();
    let target = target.canonicalize().unwrap();
    assert!(
        !root.starts_with(&target),
        "capture survives disposable output"
    );
    let cohort = std::env::var("QSL4334_CAPTURE_COHORT").expect("actual merged revision receipt");
    fs::write(root.join("cohort.txt"), cohort).unwrap();
    let ceilings = ProofCeilings {
        memory_bytes: std::num::NonZeroU64::new(4 * 1024 * 1024 * 1024).unwrap(),
        wall_clock: Duration::from_secs(120),
    };
    let harness = fixture::forbidden_harness(ceilings).expect("original native frame harness");
    let proof_crate = root.join("proof-crate");
    fs::create_dir_all(proof_crate.join("src")).unwrap();
    fs::write(
        proof_crate.join("src/lib.rs"),
        fixture::compiled_source(&harness),
    )
    .unwrap();
    fs::write(proof_crate.join("Cargo.toml"), "[package]\nname = \"driver-native-frame-capture\"\nversion = \"0.0.0\"\nedition = \"2021\"\npublish = false\n\n[workspace]\n").unwrap();
    fs::write(
        proof_crate.join("build.rs"),
        "fn main() { println!(\"cargo:rustc-check-cfg=cfg(kani)\"); }\n",
    )
    .unwrap();
    fs::write(root.join("generated.rs"), &harness.rust.contents).unwrap();
    fs::write(root.join("record.json"), &harness.record.contents).unwrap();
    let launches = root.join("launches");
    fs::create_dir(&launches).unwrap();
    let installation = KaniInstallation::discover()
        .expect("actual installed Kani")
        .with_launch_observer(Arc::new(CaptureLaunches(launches)));
    let cancel = Cancel::new();
    let evidence = execute_kani_obligation(&KaniExecutionRequest {
        cancel: &cancel,
        installation: &installation,
        harness: (&harness).into(),
        crate_directory: &proof_crate,
        target_directory: &target,
        home_directory: None,
    })
    .unwrap_or_else(|refusal| {
        fs::write(root.join("native-refusal.txt"), format!("{refusal:?}")).unwrap();
        panic!("original backend refusal: {refusal:?}")
    });
    fs::write(
        root.join("evidence.json"),
        serde_json::to_vec_pretty(&evidence).unwrap(),
    )
    .unwrap();
    let KaniRunOutcome::Falsified { counterexample } = &evidence.outcome else {
        panic!(
            "actual forbidden frame did not falsify: {:?}",
            evidence.outcome
        );
    };
    fs::write(root.join("playback.txt"), counterexample).unwrap();
    let (pair, pre, post) = fixture::forbidden_pair(
        &harness.identity,
        counterexample,
        WitnessDecodeLimits {
            bytes: 1_048_576,
            values: 1_024,
        },
    )
    .expect("native producer retains its parser/producer refusal");
    assert_ne!(
        pre.1, post.1,
        "actual invocation reproduces the forbidden audit write"
    );
    fs::write(
        root.join("native-state.json"),
        serde_json::to_vec(&json!({"pre":pre,"post":post})).unwrap(),
    )
    .unwrap();
    let caller = fsl_replay::CallerLimits::default();
    let storage = StorageBudget::new(StorageClass::Retained, caller.spine.package.output_bytes);
    let retained = frame_replay::persist::persist_producer_pair(
        &root,
        &pair.wire,
        &pair.packet,
        &caller,
        &storage,
        &cancel,
    )
    .expect("persist original pair before consumption");
    let total = retained
        .transport_bytes
        .checked_add(retained.provision_bytes)
        .unwrap();
    fs::write(
        root.join("transport-accounting.json"),
        serde_json::to_vec(&json!({
            "transport_bytes":retained.transport_bytes, "provision_bytes":retained.provision_bytes,
            "output_grant":retained.output_grant, "actual_total":total,
        }))
        .unwrap(),
    )
    .unwrap();
    let exact_root = root.join("exact-output");
    fs::create_dir(&exact_root).unwrap();
    let exact = StorageBudget::new(StorageClass::Retained, total);
    let exact_pair = frame_replay::persist::persist_producer_pair(
        &exact_root,
        &pair.wire,
        &pair.packet,
        &caller,
        &exact,
        &cancel,
    )
    .expect("exact output ceiling admits");
    assert_eq!(
        fs::read(&retained.request).unwrap(),
        fs::read(&exact_pair.request).unwrap()
    );
    let short_root = root.join("one-short-output");
    fs::create_dir(&short_root).unwrap();
    let short = StorageBudget::new(StorageClass::Retained, total.checked_sub(1).unwrap());
    assert!(matches!(
        frame_replay::persist::persist_producer_pair(
            &short_root,
            &pair.wire,
            &pair.packet,
            &caller,
            &short,
            &cancel
        ),
        Err(frame_replay::persist::PersistenceError::OutputBytes { .. })
    ));
    assert!(
        fs::read_dir(&short_root).unwrap().next().is_none(),
        "no partial completed artifact"
    );
    let cancelled_root = root.join("cancelled-output");
    fs::create_dir(&cancelled_root).unwrap();
    let stopped = Cancel::new();
    stopped.cancel(filament_exact::CancelCause::Requested);
    let cancelled_storage =
        StorageBudget::new(StorageClass::Retained, caller.spine.package.output_bytes);
    assert!(matches!(
        frame_replay::persist::persist_producer_pair(
            &cancelled_root,
            &pair.wire,
            &pair.packet,
            &caller,
            &cancelled_storage,
            &stopped
        ),
        Err(frame_replay::persist::PersistenceError::Cancelled(
            filament_exact::CancelCause::Requested
        ))
    ));
    assert!(fs::read_dir(&cancelled_root).unwrap().next().is_none());
    let blocked = root.join("not-a-directory");
    fs::write(&blocked, b"original blocking file").unwrap();
    let io_storage = StorageBudget::new(StorageClass::Retained, total);
    assert!(matches!(
        frame_replay::persist::persist_producer_pair(
            &blocked,
            &pair.wire,
            &pair.packet,
            &caller,
            &io_storage,
            &cancel
        ),
        Err(frame_replay::persist::PersistenceError::Io(_))
    ));
    assert_eq!(fs::read(&blocked).unwrap(), b"original blocking file");
    let result = pair.replay().expect("original producer replay");
    capture_cli_projection(&root, &retained.request, &result, &cancel);
    let (healthy, healthy_pre, healthy_post) = fixture::permitted_pair(
        &harness.identity,
        counterexample,
        WitnessDecodeLimits {
            bytes: 1_048_576,
            values: 1_024,
        },
    )
    .expect("actual permitted native invocation with original playback");
    assert_eq!(healthy_pre, pre);
    assert_eq!(healthy_pre.1, healthy_post.1);
    let healthy_root = root.join("healthy-native-invocation");
    fs::create_dir(&healthy_root).unwrap();
    fs::write(
        healthy_root.join("native-state.json"),
        serde_json::to_vec(&json!({
            "pre":healthy_pre,"post":healthy_post,
        }))
        .unwrap(),
    )
    .unwrap();
    let healthy_storage =
        StorageBudget::new(StorageClass::Retained, caller.spine.package.output_bytes);
    let healthy_retained = frame_replay::persist::persist_producer_pair(
        &healthy_root,
        &healthy.wire,
        &healthy.packet,
        &caller,
        &healthy_storage,
        &cancel,
    )
    .expect("retain original healthy native invocation");
    let healthy_result = healthy
        .replay()
        .expect("Verdicts is a settlement, not an association refusal");
    assert!(
        matches!(healthy_result.result(), fsl_replay::ReplayResult::Witness(arm)
        if matches!(arm.disagreement(), Some(fsl_replay::DisagreementCause::Verdicts { .. })))
    );
    capture_cli_projection(
        &healthy_root,
        &healthy_retained.request,
        &healthy_result,
        &cancel,
    );
}

fn capture_cli_projection(
    root: &std::path::Path,
    request: &std::path::Path,
    result: &fsl_replay::FrameReplayResult,
    cancel: &Cancel,
) {
    fs::write(
        root.join("typed-producer-result.txt"),
        format!("{result:?}"),
    )
    .unwrap();
    let bounds = Bounds::new(
        fsl_foundation::setting::default_value_limits(),
        cancel.clone(),
    );
    let storage = StorageBudget::new(
        StorageClass::Retained,
        fsl_replay::CallerLimits::default()
            .spine
            .package
            .output_bytes,
    );
    let wire = fsl_foundation::identity_text::WireLimits::new(&bounds, &storage);
    let row =
        fsl_replay::settle::replay_result_function_json(result.result(), None, &wire).unwrap();
    fs::write(root.join("producer-row.json"), &*row).unwrap();
    let expected = fsl_replay::OutcomeDocument::from_replay_with_row(
        result.result(),
        serde_json::from_str(&row).unwrap(),
    );
    let expected_json: serde_json::Value = serde_json::from_slice(
        &fsl_command::outcome_format::outcome_document_bytes(&expected).unwrap(),
    )
    .unwrap();
    let expected_text = fsl_inspect::render_outcome(
        &expected,
        fsl_inspect::RenderForm::Text,
        &fsl_inspect::RenderSources::from_sources([]),
        fsl_replay_base::limits::RenderLimits::default(),
        &bounds,
        &storage,
    )
    .unwrap()
    .into_value();
    for format in ["json", "text"] {
        let output = Command::new(env!("CARGO_BIN_EXE_fsl"))
            .arg("replay")
            .arg(request)
            .args(["--format", format])
            .output()
            .expect("fresh CLI without provider/backend setup");
        fs::write(root.join(format!("cli-{format}.stdout")), &output.stdout).unwrap();
        fs::write(root.join(format!("cli-{format}.stderr")), &output.stderr).unwrap();
        fs::write(
            root.join(format!("cli-{format}.exit")),
            output.status.code().expect("normal exit").to_string(),
        )
        .unwrap();
        assert_eq!(
            output.status.code(),
            Some(i32::from(expected.category().exit_code())),
            "{output:?}"
        );
        if format == "json" {
            let actual: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(
                actual, expected_json,
                "complete original FR072/FR286 projection"
            );
            assert_eq!(
                output.stdout.iter().filter(|byte| **byte == b'\n').count(),
                1
            );
        } else {
            assert_eq!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .trim_end_matches('\n'),
                expected_text.as_str().trim_end_matches('\n'),
                "complete original text projection"
            );
        }
    }
}
