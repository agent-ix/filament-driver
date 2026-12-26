// SPDX-License-Identifier: AGPL-3.0-or-later
//! Read-only source adapters for review evidence (PLAT-1894).
//!
//! The GitHub Actions adapter requires an exact pull request, case marker,
//! repository, revision, and workflow run attempt. GitHub review events and
//! Linear issue history do not identify a workflow attempt, so callers must
//! report them through [`UnboundSource`](crate::review_evidence::UnboundSource)
//! rather than pretending they are bound to one.

use std::process::{Command, Output};

use serde::Deserialize;
use thiserror::Error;

use crate::review_evidence::{
    ClaimKind, EvidenceBinding, EvidenceSource, Observation, SourceAuthority, SourceClaim,
    SourceCoverage, SourceEventId, SourceOrder, SourceRead,
};

/// A read-only GitHub Actions workflow-run reader for one known pull request.
///
/// `attempt` must use the form `<run-id>/<run-attempt>`. The adapter verifies
/// the PR's case marker, head repository and head revision before reading runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GitHubActionsRunSource {
    pull_number: u64,
}

impl GitHubActionsRunSource {
    /// Construct an adapter for one pull request number.
    pub const fn new(pull_number: u64) -> Self {
        Self { pull_number }
    }
}

impl EvidenceSource for GitHubActionsRunSource {
    type Error = SourceAdapterError;

    fn authority(&self) -> SourceAuthority {
        SourceAuthority::Ci
    }

    fn read(&self, binding: &EvidenceBinding) -> Result<SourceRead, Self::Error> {
        if self.pull_number == 0 || !valid_repository(&binding.repository) {
            return Ok(empty_read(SourceCoverage::Unbound));
        }
        let Some((expected_run_id, expected_attempt)) = parse_attempt(&binding.attempt) else {
            return Ok(empty_read(SourceCoverage::Unbound));
        };

        let pull = read_pull_request(&binding.repository, self.pull_number)?;
        if pull.number != self.pull_number
            || pull.head_repository.as_deref() != Some(binding.repository.as_str())
            || pull.head_sha != binding.revision
            || !case_marker_matches(&pull.title, &binding.case_id)
                && !pull
                    .body
                    .as_deref()
                    .is_some_and(|body| case_marker_matches(body, &binding.case_id))
        {
            return Ok(empty_read(SourceCoverage::Unbound));
        }

        let runs = read_workflow_runs(&binding.repository, &binding.revision)?;
        let complete = runs.total_count
            == u64::try_from(runs.workflow_runs.len()).unwrap_or(u64::MAX)
            && runs.workflow_runs.len() < 100;
        let mut observations = Vec::new();
        for run in runs.workflow_runs {
            if run.repository() != Some(binding.repository.as_str())
                || run.head_sha != binding.revision
            {
                continue;
            }
            if run.id == expected_run_id && run.run_attempt == expected_attempt {
                observations.push(Observation {
                    event: SourceEventId {
                        authority: SourceAuthority::Ci,
                        id: format!("{}:{}", run.id, run.run_attempt),
                    },
                    binding: binding.clone(),
                    content_digest: None,
                    claim: SourceClaim {
                        actor: run.actor.map(|actor| actor.login),
                        kind: ClaimKind::BuildOutcome,
                        value: format!(
                            "{}:{}",
                            run.status,
                            run.conclusion.as_deref().unwrap_or("none")
                        ),
                    },
                    event_time: Some(run.updated_at),
                    order: SourceOrder {
                        authority: SourceAuthority::Ci,
                        domain: "github-actions-run-id".into(),
                        position: Some(run.id),
                    },
                    correlation_id: Some(format!("{}:{}", run.id, run.run_attempt)),
                });
            }
        }
        if observations.len() > 1 {
            return Ok(empty_read(SourceCoverage::Unbound));
        }

        let correlated_events = observations
            .iter()
            .filter_map(|observation| observation.correlation_id.clone())
            .collect();
        Ok(SourceRead {
            authority: SourceAuthority::Ci,
            coverage: if complete {
                SourceCoverage::Complete
            } else {
                SourceCoverage::Partial
            },
            observations,
            correlated_events,
        })
    }
}

/// A source adapter failed without exposing its command output or raw payload.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum SourceAdapterError {
    /// The read-only GitHub CLI command could not be completed successfully.
    #[error("read-only source query failed")]
    QueryFailed,
    /// The selected response did not match the adapter's typed schema.
    #[error("source response did not match the expected schema")]
    InvalidResponse,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PullRequest {
    number: u64,
    title: String,
    body: Option<String>,
    head_sha: String,
    head_repository: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowRuns {
    total_count: u64,
    workflow_runs: Vec<WorkflowRun>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkflowRun {
    id: u64,
    run_attempt: u64,
    status: String,
    conclusion: Option<String>,
    head_sha: String,
    updated_at: String,
    repository: Option<Repository>,
    actor: Option<Actor>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
    full_name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Actor {
    login: String,
}

impl WorkflowRun {
    fn repository(&self) -> Option<&str> {
        self.repository
            .as_ref()
            .map(|repository| repository.full_name.as_str())
    }
}

fn empty_read(coverage: SourceCoverage) -> SourceRead {
    SourceRead {
        authority: SourceAuthority::Ci,
        coverage,
        observations: Vec::new(),
        correlated_events: Default::default(),
    }
}

fn read_pull_request(repository: &str, number: u64) -> Result<PullRequest, SourceAdapterError> {
    let endpoint = format!("repos/{repository}/pulls/{number}");
    let selector = "{number: .number, title: .title, body: .body, head_sha: .head.sha, head_repository: .head.repo.full_name}";
    let output = run_gh(&["api", &endpoint, "--jq", selector])?;
    serde_json::from_slice(&output.stdout).map_err(|_| SourceAdapterError::InvalidResponse)
}

fn read_workflow_runs(
    repository: &str,
    revision: &str,
) -> Result<WorkflowRuns, SourceAdapterError> {
    let endpoint = format!("repos/{repository}/actions/runs?head_sha={revision}&per_page=100");
    let selector = concat!(
        "{total_count: .total_count, workflow_runs: [.workflow_runs[] | ",
        "{id: .id, run_attempt: .run_attempt, status: .status, conclusion: .conclusion, ",
        "head_sha: .head_sha, updated_at: .updated_at, ",
        "repository: {full_name: .repository.full_name}, actor: {login: .actor.login}}]}"
    );
    let output = run_gh(&["api", &endpoint, "--jq", selector])?;
    serde_json::from_slice(&output.stdout).map_err(|_| SourceAdapterError::InvalidResponse)
}

fn run_gh(arguments: &[&str]) -> Result<Output, SourceAdapterError> {
    let output = Command::new("gh")
        .args(arguments)
        .output()
        .map_err(|_| SourceAdapterError::QueryFailed)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(SourceAdapterError::QueryFailed)
    }
}

fn parse_attempt(attempt: &str) -> Option<(u64, u64)> {
    let (run_id, run_attempt) = attempt.split_once('/')?;
    Some((run_id.parse().ok()?, run_attempt.parse().ok()?))
}

fn valid_repository(repository: &str) -> bool {
    let mut components = repository.split('/');
    let Some(owner) = components.next() else {
        return false;
    };
    let Some(name) = components.next() else {
        return false;
    };
    components.next().is_none() && valid_repo_component(owner) && valid_repo_component(name)
}

fn valid_repo_component(component: &str) -> bool {
    !component.is_empty()
        && component
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn case_marker_matches(text: &str, case_id: &str) -> bool {
    if case_id.is_empty() {
        return false;
    }
    let text_upper = text.to_ascii_uppercase();
    let case_upper = case_id.to_ascii_uppercase();
    text_upper.match_indices(&case_upper).any(|(index, _)| {
        let before_is_word = text_upper[..index]
            .chars()
            .next_back()
            .is_some_and(|character| character.is_ascii_alphanumeric());
        let after = index + case_upper.len();
        let after_is_word = text_upper[after..]
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric());
        !before_is_word && !after_is_word
    })
}
