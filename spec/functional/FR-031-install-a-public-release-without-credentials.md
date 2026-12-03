---
id: FR-031
title: "Install a public release without credentials"
type: FR
relationships:
  - target: ix://agent-ix/filament-driver/FR-030
    type: references
---
# FR-031: Install a public release without credentials

## Description

A stranger must be able to download and install a selected public release using
the release blocks in the public examples install instructions. The existing
alpha journey gate shall provide a focused stranger-release route. A selected
release is an explicit candidate input; this route does not select dependency
pins, publish a release, or establish acceptance for an unavailable candidate.

## Inputs

- A release tag, expected version, and full expected FSL revision.
- A checkout of filament-examples containing `install-test/steps.md`.
- Docker and the public `ubuntu:26.04` image, with public network access.

## Behavior

- **FR-031-AC-1:** The route shall start a disposable container with no host
  mounts or forwarded credentials, and run with a fresh HOME and a fixed system
  PATH in an empty environment. It shall execute the documented prerequisites,
  target selection, download, checksum verification, and installation blocks.
  The only substitution is the explicitly selected release tag in place of
  `latest`; it shall download the archive and checksum anonymously over HTTPS.
- **FR-031-AC-2:** Installation shall require executable sibling `fsl` and
  `fsl-plugin-launch` programs. The installed `fsl --version` shall exit zero,
  produce exactly the supplied version and `FSL revision: <full SHA>` on two
  stdout lines, and produce empty stderr. A model-free `fsl check` shall succeed.
- **FR-031-AC-3:** Missing steps, unsupported or unsafe candidate values,
  download/checksum/install failures, missing launcher, wrong version/revision,
  or a failed check shall refuse success. A stalled download or candidate
  command shall time out after 300 seconds; host execution shall also have a
  bounded deadline, terminate and reap its child, and reach bounded container
  cleanup on timeout or failure. Script delivery shall not block on a pipe
  before that deadline is enforced. Local binaries and archives cannot
  substitute for the downloaded release. Harness fixtures are not evidence of
  acceptance of a published candidate.

## Acceptance Criteria

| ID | Criteria | Verification |
| --- | --- | --- |
| FR-031-AC-1 | The release install blocks execute inside a container with no mounts and a clean environment, downloading the selected release and checking its checksum. | Test |
| FR-031-AC-2 | Both installed programs are executable, version and revision match exactly, and a model-free check succeeds. | Test |
| FR-031-AC-3 | Invalid inputs and failing download, checksum, installation, version or verb checks refuse success, including an archive lacking the launcher. | Test |

## Dependencies

- The public filament-examples install steps and a published candidate release.
- The release workflow packages both programs; release sequencing remains the
  responsibility of the release owner.
