// SPDX-License-Identifier: AGPL-3.0-or-later

use ix_trace_rs::trace;

use super::tests::prepare_real_monitor;

#[trace("FR-019-AC-2", "FR-019-AC-7")]
#[test]
fn lowering_releases_temporary_storage_before_layout() {
    let mut phases = Vec::new();
    let prepared = prepare_real_monitor(64 * 1024 * 1024, &mut |phase, _, _, scratch| {
        phases.push((phase, scratch));
    })
    .expect("bounded preparation completes under a shared storage cap");

    assert_eq!(
        phases.iter().map(|(phase, _)| *phase).collect::<Vec<_>>(),
        ["closure", "types", "lowering", "layout"]
    );
    assert_eq!(
        phases[2].1, 0,
        "queue, info, function and map scratch charges are released before layout"
    );

    drop(prepared);
}
