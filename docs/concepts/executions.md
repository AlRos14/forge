# Executions

An Execution is the atomic historical work record:

~~~text
Execution
  id
  task_id
  actor_ref
  role
  work_unit_id?
  harness_session_id?
  workspace_id?
  repository_results[]
  parent_execution_id?
  status
  configuration_snapshot
  capabilities_snapshot
  usage_snapshot?
  outputs
  started_at
  finished_at?
~~~

It represents exactly one Actor acting under exactly one Role. The role is
historical context, not an Actor subtype. Execution purpose is retired; the
WorkUnit scope, Role, WorkspaceLease, and exact outputs describe the work.

## Plan PR2 persistence

The current persistence stores `actor_kind` and `actor_id` as the physical
form of `actor_ref`. Historical purpose values are preserved only in
`pr13_execution_purpose_history`; they are not read by current runtime
authority. New Executions do not carry a purpose classification.

`actor_kind` and `actor_id` are the canonical ActorRef. `execution.agent_id`
remains an Agent-only lookup projection for Agent execution statistics;
`execution.agent_session_id` was removed by V124 after exact provenance capture.
A new Human Execution stores the real user id, has no Agent projection, and
has no HarnessSession.

## Role and permission

Permission, sandbox, credentials, and workspace lease describe what an
Execution may do. Role and WorkUnit allocation describe the responsibility.
They are independent records and policies.

Tasks do not have a repository access mode. Eligible Agent Executions receive
the `repository_write` capability through WorkspaceLease admission after the
current TaskRole, ownership, and workspace checks pass. The WorkUnit
`requires_integration` mode and the exact Role do not grant a broader
capability.

## Repository results

A multi-repository WorkUnit runs from one persisted workspace group containing
its exact repository worktrees. Each writable repository receives its own
Workspace and WorkspaceLease; selected context repositories are pinned
read-only inputs and receive no lease. The root-level `FORGE_WORKSPACE.md`
describes the exact repo IDs and writable status.

Before a terminal Execution event, Forge records one immutable repository
result for each selected writable repo: its `repo_id`, `workspace_id`, base and
result commits, and captured workspace snapshot digest. `Execution.workspace_id`,
`before_sha`, and `after_sha` continue to represent the primary repository only
when the WorkUnit selected it. For a single-repository WorkUnit, the scalar
fields retain their prior values and the result list has one row.

A commit-range reviewer selects no writable primary repository and therefore
keeps `Execution.workspace_id`, `before_sha`, and `after_sha` NULL. Its exact
subject is the frozen `WorkUnitReviewRange`/`ReviewRange` and the range report
ledger; an adapter-reported scalar result SHA is never written to those columns.

Actor-driven validation cognition, such as investigation, reproduction, or
interpretation, is ordinary WorkUnit work. Deterministic commands and trusted
checks use a core-controlled ValidationRun instead; they do not need a Human,
Agent, HarnessSession, or fake System Actor.

## Immutability and lineage

Daemon connection generations own cancellation and joining of their running
executions. The harness receives cancellation without its cleanup future being
dropped by the fallback executor. Retirement waits for cleanup; a timeout aborts
the task and fails closed rather than proving that provider processes stopped.

Actor, Role, Agent, HarnessProfileRevision, capabilities, and Workspace
references become immutable after the Execution starts. An attached
HarnessSession reference cannot be replaced. An unresolved ordered fallback
starts without a speculative session; its exact winner snapshot and external
session identity may attach one new HarnessSession atomically with the result.
Parent Execution records causality and rework lineage. It does not imply that
a child shares a session or authority.

Outputs are generic Artifact and Evidence references. Execution status records
operational lifecycle; a reviewer verdict or validation result is not hidden
inside a Task state transition.

## Human and Agent executions

A Human Execution has no HarnessSession. An Agent Execution attaches to an
explicit HarnessSession when continuity is appropriate. A scheduler or
service must not choose a session by role name, model, Task, or latest
execution. Parent lineage and session continuity are separate facts.

In PR2, the continuity authority is:

~~~text
Execution.harness_session_id -> HarnessSession -> external_session_id
~~~

The generic HarnessSession records the Agent, opaque harness kind, effective
profile/configuration snapshot, capability snapshot, optional workspace scope,
and a small `pending`/`active`/`ended`/`failed` lifecycle. Its Agent and
harness identity are immutable. A pending session is not resumable until an
executor result supplies the external identity.

V124 copied old `execution.agent_session_id` values to immutable
`pr13_execution_session_projection_history` and removed the field. Those
values are never a Resume fallback. Without an exact reusable HarnessSession,
the Execution cannot Resume; any new attempt needs its explicit target context.

Plan PR3 snapshots effective `harness_capabilities` separately from the legacy
Agent `capabilities_json` tags/filters. The historical HarnessSession snapshot
is not recomputed when an Agent profile changes. Runtime invocation is generic:
an Execution without a HarnessSession starts; an Execution with one resumes the
exact external session through its HarnessAdapter. Unknown or unsupported
resume fails explicitly. Start may advance through the configured fallback
route, and its actual winner's candidate and capability evidence are stored on
the Execution and any newly established HarnessSession.

## Git attribution

An Agent Execution that has a repository Workspace runs Git as its own author
and committer, derived from the Agent Actor and the Execution's TaskRole:

- name `<role> (<agent display name>)`;
- email `agent+<role>.<first 8 agent id characters>@agents.forge.invalid`, a
  reserved non-routable domain.

Forge injects `GIT_AUTHOR_*` and `GIT_COMMITTER_*` plus `FORGE_AGENT_ROLE` and
`FORGE_EXECUTION_ID` through the in-memory `runtime_env` of the invocation
snapshot. `runtime_env` is applied after Agent-configured `env`, so an Agent
cannot substitute a human identity; Agent-authored `GIT_CONFIG_*` entries are
dropped. The values are not persisted in the Execution snapshot; they are
recomputable from the Execution's Agent, role, and id and are visible in the
resulting commits.

Commits carry the trailers `Agent-Role: <role>` and `Agent-Run: <execution id>`.
For commits made by the harness, a per-Execution `commit-msg` hook directory
(next to the Execution log, never inside a repository or worktree) is selected
with `GIT_CONFIG_COUNT`/`core.hooksPath` process environment and runs
`git interpret-trailers --if-exists replace`; it chains to the repository's own
hooks. The user's own repositories and shells are unaffected. Forge's adapter
auto-commit appends the same trailers and identity directly.

Deterministic Git operations performed by Forge itself (integration and merge
commits, rebases) use the fixed `Forge <forge@agents.forge.invalid>` identity
instead of the machine's global Git identity.

## Recovery

Restart recovery uses the persisted Execution, lease, workspace, and session
records. A recovered run either resumes the exact explicitly attached session
when historical and current adapter capability evidence allow it, or returns
an explicit unavailable/unsupported result. It never silently changes Actor
identity or turns Resume into Start.

## Quiet executions

OpenCode can run a long tool without emitting a line until it finishes.
For a Task Execution, the adapter checks its own process leader after each
quiet interval (30 seconds by default). While the leader is alive and
cancellation has not been requested, it records a system heartbeat during
the first ten minutes of silence. Only new process output starts another
window. Closing a pipe or inheriting one from a dead leader cannot renew it.
Project Copilot and availability probes do not use this mechanism.

The ordinary five-minute inactivity timeout still applies after the last
observation. With the default cadence, a live CLI producing no output can
therefore wait about 15 minutes before stall recovery. Cancellation, host
disconnect recovery and lease expiration remain separate. A heartbeat
does not consume an assistant turn, establish test success or authorize
another provider Start.

The embedded log consumer coalesces activity writes over 30 seconds and
persists the last timestamp in a burst even if no more lines arrive. A
late flush cannot change a terminal Execution. Before requesting a stop,
the stall monitor rechecks that the Execution is still running with the
same activity timestamp as the scan.

## Restarting a stalled worker

If a repository worker stalls and its session ended, failed or never received
a native identity, the authorized Agent account owner can start a fresh session
from Task Overview. The old attempt remains in history. The same assigned
Agent receives the original instructions, pinned inputs and existing checkout,
including uncommitted files. The new session is instructed to inspect retained
work first. It receives no prior conversation or permission to replay external
actions. The action requires running dispatch, an accepted Start, released
leases and the current exact block. A live session, uncertain Start, changed
profile, superseded attempt or recorded result is ineligible.

## Durable admission and provider Start

WorkUnit Execution admission and the external provider Start are separate
boundaries. One SQLite transaction commits the Running Execution, its exact
WorkspaceLease when required, `execution.started`, and a
`execution.provider_start_pending` receipt. The pending receipt means that no
provider Start attempt has been claimed yet. Admissions created before this
receipt existed are not inferred to be pending because their provider outcome
cannot be established from the Execution row alone.

The existing TaskDispatcher discovers pending Agent WorkUnit Executions across
ordinary launch, manual recovery, follow-up, and Auto recovery. If the Agent is
paused, the dispatcher leaves the same Execution pending and sends no external
request. After unpause, a later tick can start that exact Execution without
creating another child or changing its WorkUnit, parent lineage, HarnessSession,
WorkspaceLease, or admission events. Graceful shutdown, startup CrashRecovery,
and the heartbeat stall scan preserve this unattempted admission for the
dispatcher instead of cancelling it or reporting it as a stalled provider run.

Before crossing the provider boundary, Forge commits one
`execution.provider_start_attempted` receipt. It then records the observed
accepted, rejected, or uncertain outcome. Concurrent ticks and retries use the
same Execution receipt: an accepted or rejected attempt is replayed locally,
while an uncertain outcome is surfaced as `execution_start_uncertain` and is
never sent again. An uncertain outcome leaves the Execution Running for an
external terminal result or the existing stalled-Execution monitor; it is not
treated as a fresh provider attempt. A crash after the pending receipt but
before the attempt claim is recoverable; a crash after the attempt claim is
fail-closed against a duplicate external effect.

An in-process embedded dispatch owns the entire local run. The embedded provider
records its accepted Start receipt before starting local dispatch, so a failure
before a child process exists cannot race ahead of the acceptance. If its
dispatch task returns an error after that receipt, no local provider attempt can
still be live, so the Execution is terminalized as Failed and its Agent slot is
released. That write requires the exact embedded-daemon route and accepted Start
receipt; attempted-only and uncertain Starts retain the fail-closed Running
state above.

Recovery reconciles provider effects only after the attempted receipt exists.
An old pending Execution is not failed because it exceeds a timeout or is
missing from a remote daemon's active-session report. If its exact Workspace,
WorkUnit assignment, or WorkspaceLease authority is no longer valid, recovery
fails that still-pending Execution explicitly and blocks the Task. The SQLite
write is conditional on the pending receipt and absence of an attempt receipt,
so it cannot overwrite a provider attempt claimed concurrently. It never
renews or revives an expired lease. Explicit Task cancellation still resolves
pending Executions locally and does not send a provider cancellation for work
that was never started.

An interrupted WorkUnit attempt reserves recovery priority only while the open
WorkUnit still has its exact admitted version, role, and assigned Actor.
Editing or reallocating that scope retires the old attempt as a recovery
candidate; its historical record remains intact. Fresh dispatch still requires
current allocation, readiness, membership, lease, and provider-start checks.
