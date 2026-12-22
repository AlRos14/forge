# Architecture

This document describes the current workspace implementation on the 0.9.3 source baseline, including multirepo delivery (V181–V183), review ranges (V184–V187), compatible plan execution (V188), and authorized local integration and dependency review barriers (V189–V190), exact range-correction continuation and recovery (V191–V195), explicit unanswered review-question supersession (V196), widened range
rework-round storage (V197), and same-repository range-correction integration
barriers (V198), Project autonomy defaults (V199), explicit saved-triage effect recovery (V200), and immutable Human review-context pins (V201), answered range-question reconciliation (V202), and exact saved Human-continuation effect recovery (V203), and current-head range triage and proof-bound obsolete-question retirement (V204), and ordered Task Execution history reads (V205), and indexed live-wake terminal recovery (V206), and orchestrated integration recovery (V207), and exact Human correction continuation across checkpoint-budget-only increases (V208), exact invalid-report recovery (V209), and larger new-Project autonomy defaults (V210), and data-preserving failure-policy-v4 grants (V211). V212 records review reservations and transport recovery. V213 indexes execution and review lookups and derives read-only progress groups from durable work records. V214 retains applicable Human decisions to keep exact findings open across Task version changes. The ordered migration contract and invariants are in [Architecture V2](migration/architecture-v2.md); domain details are in [concepts](concepts/).

> The Orchestrator owns work boundaries. The harness owns cognition.

Forge coordinates durable programming work performed by human and Agent Actors. It does not own an Agent's model loop, native planning, tools, or private session protocol. A harness adapter translates between Forge Executions and that harness.

## Current domain

```text
Project
├── Repo*
└── Task*
    ├── TaskLifecycle
    ├── TaskRole*
    │   └── RoleMembership*
    ├── WorkUnit*
    ├── Execution*
    │   ├── Actor
    │   ├── Role
    │   ├── WorkUnit?
    │   ├── HarnessSession?
    │   └── Workspace?
    ├── ReviewReport / Artifact*
    ├── ValidationRun / Evidence*
    ├── Gate / GateEvaluation*
    └── Message* / Handoff* / Proposal* / Decision*
```

An Actor is a Human or Agent. An Agent has a harness identity and selectable profile. A TaskRole defines responsibility for one Task; its versioned configuration can grant the closed capabilities `formal_review`, `orchestration`, and `request_rework`. RoleMembership records which Actors may participate. Neither membership, role name, nor a legacy Task field assigns executable scope. A WorkUnit names the Role and, when allocated, the Actor for that scope.

Projects can store default TaskRoles, coordination modes, and workers as a
template. Ordinary Tasks and subtasks copy the template atomically into their
own TaskRole and RoleMembership records. Existing Tasks remain independent when
the Project template changes. Human defaults require current Project
membership; Agent defaults require ownership by the canonical Project owner,
so global discovery does not create cross-account execution authority.

New repository Tasks also pin commit-range review policy during creation. If
the Project has no explicit policy, the same transaction pins a standard R1
automatic policy to the Task without changing Project configuration. Explicit
Project policies win;
existing Tasks are not retrofitted. Coverage and checkpoint scheduling remain
deterministic services, separate from reviewer judgment and Actor authority.

An Execution records one Actor, Role, and Task, with an explicit WorkUnit, Workspace, and HarnessSession when applicable. Execution purpose is retired; historical purpose values remain migration evidence only. Parent Execution records lineage; it does not grant authority or imply session reuse. A same-harness follow-up after an explicitly selected Agent profile change starts fresh, preserves the exact parent instructions and WorkUnit, and revalidates current Actor, membership, workspace, lease and provider-Start authority. An unchanged profile retains strict explicit-session continuity. Execution identity and configuration snapshots are historical.

Tasks have no classification or Task-level repository access mode. An Agent
that passes the current TaskRole, ownership, and WorkspaceLease checks receives
the `repository_write` capability for its repository WorkUnit. Task instructions
describe the intended outcome; they do not select repository capability.

A Task has an ordered repository scope with one primary repository when the
scope is non-empty; affected and context repositories remain in that Task's
Project. A WorkUnit may explicitly select a subset of the Task's writable
repositories. An empty WorkUnit selection means all writable Task repositories;
context repositories are never writable.

## Authority and lifecycle

V216 admits the exact policy-v4 retry receipt for the transition from
`ready_to_merge` to `active`, retaining the original event, epoch, digest
and sequence checks. V217 selects redundant automatic range corrections
before workspace preparation. Git ancestry is checked outside the transaction.
The dispatcher revalidates the linked evidence, integrated head, dependency
edges, versions and live authorization under a SQLite write lock. It commits
the cancellation and any generated serial edge removal together with their
system events. These events need no additional coordinator turn. This preserves
INV-016, INV-018, INV-020, INV-030, INV-033 and INV-038.

The wake classifier leaves successful, automatically coordinated range
corrections to deterministic integration and review scheduling. A bounded
wait may combine adjacent corrections before reserving an automatic boundary
review. Neither mechanism changes execution authority, finding identity,
coverage or the Gate. See [review scheduling](concepts/review-and-validation.md#recurrent-review-findings)
and [wakeups](concepts/orchestration.md#event-driven-wakeups) for INV-018,
INV-022, INV-029, INV-030 and INV-033.


Local integration continuation preserves INV-016/INV-017 (exact WorkUnit
scope and serialized workspaces), INV-018 (independent review), INV-030
(deterministic admission), and INV-038 (current mutation authority). A running
`prepare_and_execute` dispatch can apply only the exact authorized completed
result through the existing integration operation. Declared checkpoint barriers
hold consumers before workspace preparation and recheck during Execution and
provider-Start admission; the checkpoint-producing work and its reviewer remain
eligible. TaskLifecycle remains the sole aggregate state authority.

`TaskLifecycleService` owns the aggregate Task state and its versioned transition receipts. The current states are `backlog`, `ready`, `active`, `blocked`, `ready_to_merge`, `merging`, `done`, and `cancelled`. The `task.status` column was removed in V129; it is not an active projection or a second state authority.

TaskRole and RoleMembership govern eligibility. WorkUnit allocation names the executable Actor and Role. A current active RoleMembership is required for an assigned Agent to run. Membership alone does not grant access to another WorkUnit's Workspace, lease, terminal, or repository scope.

Typed availability recovery continues the exact WorkUnit independently of native
session reuse. A known pending session without an external identity may start a
fresh child under the same current Actor, Role, revision and frozen inputs.
The child retains the exact rendered source prompt, including review ranges,
read-only boundaries and the result schema; a generic retry instruction cannot
replace that contract when native conversational context is absent.
Ordinary follow-up remains strict. An early Human retry records an immutable
intent bound through the exact child receipt; only that server-verified request
can issue a one-shot advisory cooldown probe. Normal lease, session identity,
uncertain-Start and provider authority fences remain unchanged. See
[harness availability](concepts/orchestration.md#harness-quota-and-availability-waits).

Forge's event-driven Orchestrator reacts to durable domain events through bounded outputs. Dedicated Task coordination turns have separate typed contracts for plans, review and validation findings, Human decisions, and external PR feedback. The coordinator does not grant its own authority, change a review verdict, or merge a repository. The dispatcher may apply only a preauthorized fallback Agent after the exact route and retry checks; this is a separate domain operation, not an Orchestrator side effect.

Task coordination adds a bounded preparation turn over the same durable wake and
Execution machinery. A Human authorizes a mode, exact coordinator TaskRole and
Actor, current team digest, and envelope. The `task.coordination_requested`
event admits an exact-Actor workspace-free wake; its Execution returns one
`work_unit_plan` Artifact. The model cannot create TaskRoles, memberships,
capabilities, WorkUnits, or worker Starts. Deterministic materialization validates
the exact plan, envelope, team, Task version, and authorization version and
creates WorkUnits, dependencies, review subjects, and Artifact input pins in one
transaction with an idempotent receipt. A coordination plan Decision is not a
generic event-driven Orchestrator wake: the deterministic materialization path
is the only creator for an approved plan, and an approved but unmaterialized
plan rejects orchestrator WorkUnit creation. V160 marks the authorization stale on
any TaskRole, capability, or membership mutation; materialization and Provider
Start revalidate revocation, team state, dispatch, lifecycle, and the exact
coordination request under their own write locks. `manual` remains the default
for existing Tasks, and no coordination turn is triggered retrospectively.
V168 distinguishes immutable request kinds: existing requests remain
`work_unit_plan`; `review_findings` pins one ReviewReport/digest and its reviewer
producer Execution. The coordinator consumes only that report and applies one
bounded `correct|recheck|human` decision; the immutable triage and terminal
`triaged` request state commit together without a plan Artifact. Batch requests
retain a typed `review_triage` origin and the same authority fences. `recheck`
uses a fresh formal review of the unchanged frozen subject, not an arbitrary
verification command. A later request-changes report opens another exact turn;
a passing report remains subject to the current review line and Gate policy.
Neither the triage nor technical completion confers acceptance or Task Done.
Quality requests and the versioned intervention circuit are separate durable
records; they do not replace TaskLifecycle, review, Gate, or collaboration
authority. A durable quality consumer follows the exact report/rework chain:
delivery corrections only link the WorkUnit created by that exact ReviewReport,
repeated rounds stay on the same chain, and resolution requires the independent
review verdict to pass. Specialist requests create linked WorkUnits; plan
revisions open a coordination turn. Quality-linked WorkUnits complete
technically when their Execution finishes, but a delivery correction is never
resolved by that completion alone.
Coordinator verification uses exact pins in the current authorization envelope. The ValidationCheckRunner executes catalog checks against an accepted WorkUnit result or Task integration subject; optional baseline runs produce deterministic comparisons. Failed or inconclusive checks can wake a source-bound coordinator request. A structured Human decision records exact evidence, option, version, and resume binding. Forge never runs a command supplied by the coordinator.

The GitHub PR feedback loop uses a Project owner/admin-configured policy and an owned SCM credential handle. Policy and credential references are frozen for each remote PR admission. External feedback is stored as untrusted provider data; only trusted, current-head items enter coordinator triage, while public SSE events omit provider-authored bodies. Same-PR rework returns through normal WorkUnit, review, Gate, and integration checks. Push or summary actions default to Human approval; automatic execution requires an owner/admin repository policy. Forge does not provide a merge action.

Coordination envelope v2 also accepts explicit phase-3 preauthorizations for
bounded micro-fixes, formal reviewers, per-TaskRole fallback Agents, and
coordinator replanning. Unset fields remain absent from canonical serialization,
so historical v1 digests stay stable. Pin validation requires fallback/reviewer
Agents to be active members of the exact TaskRole under the Project owner's
account and excludes the coordinator Agent from fallback chains. V180 persists
immutable fallback and micro-fix receipts; a micro-fix bounds receipt can move
once from `pending` to a terminal outcome. The coordinator-replan ledger remains
the V172 record. Runtime handling admits cross-Agent fallback only after an
exhausted route and revalidates the exact TaskRole, membership, envelope, and
Provider Start authority. A bounded micro-fix records its source and exact
correction WorkUnit, measures the completed result diff against the reviewed
commit, and sends every result through formal review and a fresh Gate. A
coordinator replan opens a typed plan request under the `CoordinatorReplan`
origin; Rust compares objective, team, WorkUnit budget, repository/path scope,
and envelope grants. A scope or authority delta opens an exact Human decision
and remains unmaterialized until approval. The replan ledger enforces two
proposals per Task.

Each quality chain also has a persisted quality-routing budget (four for
historical Tasks, thirty-two by default for new Tasks).
Review requests on one `work_unit_review_line` share the same route identity
across new reports, corrections, category changes, and destination-role
changes. When three unresolved requests target roles A, B, A in order, Forge
records a durable `requires_human` escalation with the exact request and
TaskRole IDs. Budget exhaustion, a pending escalation, and failures discovered
by the durable quality consumer also persist a concrete reason on the request.
Replays do not consume another
global or route round; `BEGIN IMMEDIATE` serializes concurrent admissions.
The rework/reassessment round limit remains separate (eight for historical
Tasks, 64 by default for new Tasks since V199, configurable to 1000). Persisted range
rework and correction-batch rounds use that same 1..1000 storage bound; the
current per-Task maximum still authorizes each write. Migration V161
backfills route accounting for existing quality requests without changing their
states or replaying them.

Range ReviewFindings uses the persisted range report to select its schema-3
prompt and finding-level completion contract. The exact context is nested under
`review_findings` in the runtime envelope. Typed review completion owns both
its Execution and WorkUnit completion events, preventing a second generic turn
from fabricating an unlinked correction. The WorkUnit writer also rejects such
coordinator Actor-provenance inserts while the exact report awaits triage.

Canonical range corrections carry Artifact provenance, exact finding links,
repository scope, and explicit Actor allocation. V191 pins their report,
triage, round, finding set, author attribution, base, and result version before
automatic local integration. Their correction scope remains eligible while
checkpoint consumers wait. A subsequent review covers the corrected integrated
head; blocking findings need explicit resolution at that head or an integrated
ancestor before consumers become eligible. V198 adds a durable SQL-backed
ownership and same-repository prerequisite fence: a pending correction (open, or
completed without a terminal integration receipt) blocks overlapping correction
preparation, Execution admission, and provider Start for that repository only.
A correction Workspace prepared before a later integration advances HEAD is
fenced rather than rebased. Successful integration releases ownership, so a
genuinely newer failing review can request the next correction; reports from an
older HEAD cannot reapply stale automatic corrections. Concurrent triage defers
an overlapping finding through its exact persisted triage row without spending
another provider turn or rework round.

V192 allows one fresh coordinator turn to repair the historical range schema-3
prompt failure while the exact source and current authorization remain valid.
The immutable retry ledger preserves the failed request, wake, Execution, and
response. Normal turn accounting applies. This recovery excludes Project batch
origins, which require their existing batch-specific authorization path.

Materialization prepares runnable, assigned Agent repository scopes through the
existing WorkUnit workspace service before requesting launch. The running
dispatcher prepares later dependent plan scopes and exact quality/rework
corrections when they become ready. Manual Tasks and unassigned or Human scopes
are not automatically prepared. A materialization replay reuses its receipt and
can retry preparation and launch; it never duplicates WorkUnits. Workspace
preparation does not itself grant an Execution or provider Start.

The explicit plan execute action is the only route that may reuse an approved
plan after its original authorization version changed. A compatible non-manual
authorization change records a durable Human binding of
the exact original plan digest to the current authorization under the same
`BEGIN IMMEDIATE` transaction that materializes WorkUnits. The binding proves
the same Task version, team, envelope, coordinator TaskRole/Actor (derived from
the plan request's coordinator Execution authority), and review policy. The
source Artifact, original plan authorization version, request identity,
instructions, and digest stay immutable; materialization and launch use the
current authorization with that proof. Revoked, stale, manual,
team/envelope/Task/coordinator/review-policy changes, and newer authorization
races fail closed. Approval alone never rebinds or executes the plan; the
separate materialize route still requires its original authorization.

Materialization also creates a durable review line and a WorkUnit-scoped
`review_approval` Gate for each formal review subject. Any materialized WorkUnit
that directly depends on the review consumes that Gate and line, so it cannot
start until the latest review verdict passes. Technical completion by the
Orchestrator runtime is opt-in and fenced: it requires a current non-manual
Task coordination authorization, no revocation or team staleness, and either a
plan-materialized delivery, an exact quality-request-linked correction, or a
completed automatic-rework intent. Historical/manual Tasks and arbitrary
Artifact/review rows stay untouched. The exact authorization version, mode,
revocation, and team staleness are revalidated again inside the same
`BEGIN IMMEDIATE` transaction that completes the WorkUnit and freezes its
result, so a revocation or mode change winning the race leaves zero automatic
effect. Completion is not approval.

The current product includes Task coordination, quality routing, coordinator verification, PR feedback and same-PR rework, and the phase-3 fallback, micro-fix, and replan paths. Phase-specific implementation and verification evidence is recorded in the [coordinator verification and PR loop plan](plans/coordinator-verification-and-pr-loop.md) and [delivery fluency plan](plans/autonomous-delivery-fluency.md). The phase-3 plan records its new tests and builds as NOT RUN; implementation presence does not establish full-branch CI or real-provider acceptance.

Automatic Orchestrator execution requires the Agent owner and Task Project owner to be the same account, with a current Project owner/admin/member membership. Global Agent visibility supports discovery and TaskRole membership; it does not grant cross-account execution. Forge has no cross-account Agent execution grants, so a missing or mismatched owner or membership fails closed at Execution admission and the transactional Provider Start claim.

## Harnesses and Executions

The [Project Copilot](concepts/project-copilot.md) is an explicitly configured
harness-bound Agent helping Humans organize a Project. Its persistent
conversation and Project management runs are separate from Task Executions;
they create no synthetic Task, TaskRole, WorkUnit or WorkspaceLease. A live,
Project-scoped MCP delegation permits bounded WorkUnit management with exact
Agent attribution and current ownership checks. Task execution and lifecycle
authority continue to use the contracts below.

`HarnessAdapter` is the boundary for supported harness detection, profile/configuration translation, capability evidence, Start/Resume, cancellation, normalized results, and usage observations. Forge fails closed when a required capability is unknown or unsupported. It does not read a harness's private credential store.

Agent-facing prompt and context builders name a Project repository by id, name,
and default branch only. They never include the stored source `local_path`.
A worker receives the paths of its exact WorkUnit Workspace or WorkspaceGroup,
not a path to the Project's source repository, so repository work remains inside
its isolated checkout.

A Human Execution has no HarnessSession. An Agent Execution references a HarnessSession explicitly when continuity is used. Resume never selects a session by Task, Role, Agent model label, or latest Execution.

Execution admission and external provider Start are separate durable boundaries. Forge commits the Running Execution, its exact WorkspaceLease when required, the `execution.started` event, and a pending Provider Start receipt together. Before sending Start, it atomically records that one attempt has been claimed. An accepted or rejected result is replayed from the receipt. An uncertain result is exposed as `execution_start_uncertain` and does not authorize another provider Start. Execution updates, exact review-subject freezing, HarnessSession result binding, durable event checkpoints, and Orchestrator attempt reservation acquire the SQLite writer before reading the state they will mutate. This prevents WAL read-to-write upgrade failures while preserving the same authority and version checks.

The [Execution inactivity monitor](concepts/executions.md#quiet-executions)
uses the persisted activity of the exact attempt. OpenCode can report its
live process for a bounded quiet interval. This does not claim progress,
extend authority or change an independent review result. The host, lease and
provider-start checks remain independent (INV-008, INV-010, INV-016,
INV-030, INV-033 and INV-034).

## Workspaces and integration

A repository WorkUnit that requires integration receives its exact isolated Workspace and short-lived WorkspaceLease. Its branch and base commit are tied to that WorkUnit. Completing it does not integrate changes by itself. Integration is a separate serialized Git operation with a durable outcome.

While a Task dispatch intent is `running`, the dispatcher may continue one
exact completed repository result from a current `prepare_and_execute`
authorization. This local continuation applies only to an exact plan
materialization (including its compatible V188 authorization binding), an exact
quality-request-linked correction, or an exact automatic-rework correction. A
delivery correction linked by both its quality request and rework intent selects
the rework intent only when both prove the same ReviewReport and correction. It
requires the current non-revoked, non-stale team and envelope, an
`allow_repository_write` and `allow_integration` grant, current caller Project
write authority, a pinned `backlog`, `ready`, or `active` lifecycle and running
dispatch, and one unambiguous completed Execution for the WorkUnit version. The deterministic receipt and the
parent `work_unit_integration` row commit in one `BEGIN IMMEDIATE` transaction;
the idempotency key is derived from the exact source and result, so restart
replay reuses the same operation. Success feeds the existing review-range
scheduler and reviewer preparation. A conflict or failure stays terminal under
that key, and this path never approves review, merges a Task, publishes, or
selects an unassigned Agent.

A non-repository WorkUnit may have no Workspace and no WorkspaceLease. The current Agent path requires an online embedded host and a supported local CLI adapter. Unsupported remote daemon/provider combinations are rejected before the Execution enters `running`. This path is not a general remote no-Workspace execution feature.

Dependencies form a same-Task directed acyclic graph. Readiness is derived from WorkUnit state, dependencies, Execution results, workspace state, and integration outcomes. A Task transition or completed Execution does not silently complete or integrate a WorkUnit. An open WorkUnit with a completed result is `awaiting_acceptance` and receives no automatic retry until that result is accepted or the unit is cancelled.

Task dispatch is a durable intent owned by TaskLifecycle authority. An authenticated launch binds the exact Task and TaskLifecycle versions and an idempotency key. The TaskDispatcher admits exact assigned Agent WorkUnits while the intent is `running`; pause blocks new admissions and provider starts, and resume dispatches currently ready units. A Human-assigned WorkUnit is pending human work with no synthetic Execution. A bounded rework operation over an exact request-changes ReviewReport creates correction plus new review units and consumes one per-Task round atomically. Automatic routes are explicit, durable, replay-safe, and revalidated after pause or configuration changes.

The optional [Project plan](concepts/project-plan.md) organizes ordinary Tasks
as versioned work packets with canonical dependency edges, proposals, and
provenance. It does not replace the WorkUnit DAG inside a Task or TaskLifecycle.
Applying a proposal can create or map Tasks but does not authorize work. A
separate owner/admin batch authorization grants bounded scheduling; readiness,
dispatch, and batch state remain distinct projections.

TaskCoordination authorizations minted by a Project batch retain an immutable
binding to that exact batch. The generic Task coordination request route rejects
such a version with `409 project_plan_batch_inactive`, including after the batch
is paused, revoked, or completed; a fresh explicit TaskCoordination authorization
restores the standalone request path. Scheduler, Quality Replan, Human Replan, and ReviewTriage
continuations retain their exact claim token or source Artifact,
producer Execution, or explicitly selected plan Artifact. Human Replan requires
approval valid in the active authorization/batch and an exact materialization
receipt when the plan is materialized. Multiple plans may remain valid in one
authorization; authority is never selected by latest timestamp. The origin is
recorded directly and is never inferred from an authorization-version change.

While that authorization version remains batch-bound, generic Task events do
not create Agent coordinator wakes. Batch-bound Agent coordination starts only
from its typed Scheduler, Quality Replan, Human Replan, or ReviewTriage request,
or from the exact queued repair of an invalid range report; Human-targeted
collaboration remains available. Terminal events for existing batch-linked
coordinator Executions continue to reconcile against their exact durable wake,
attempt, and request. A fresh explicit Human authorization with a new version
restores generic standalone coordination after the batch is inactive. Provider
Start checks the batch request and Execution link in its write transaction, so
a generic wake racing with batch authorization fails closed.

An Agent range review has a frozen subject independent of plan Artifact
provenance. In the admission transaction Forge follows the successful
per-repository integration at the frozen head to its producer's batch link.
The head producer must be a recorded contributor. All contributing Executions
must belong to the same Task, batch and current authorization. An attribution
alone grants no execution authority. Without that proof the entire admission
rolls back, including pending Start and checkpoint changes. This also applies
when retrying an in-review checkpoint. Provider Start still independently
revalidates the live grant (INV-008, INV-016, INV-018, INV-030 and INV-033).

## Review, validation, and Gates

V215 separates missing prerequisites from actionable range triage. The
coordinator can describe a wait. Only an independent review or an allowed
existing resolution operation can resolve the finding (INV-018–020, INV-030).
The V185 aggregate records no executable action (`defer`) for wait-only
reports. V215 records the exact typed reason in `review_finding_wait`, never
as a P0/P1 deferral in the correction authority table. The read projection
combines both ledgers and promotes the primary wait in the aggregate API.
Existing Task lifecycle, admission and authority checks stay in force.

Formal review is an Execution admitted under a TaskRole snapshot with `formal_review`. Its ReviewReport is an Artifact with exact Execution provenance. Review judgment remains distinct from deterministic checks. A durable review line follows the source result and each correction; a typed approval requirement is satisfied only by a favorable report for the line's latest result.

A ValidationRun represents a deterministic command or check and its exact workspace, commit, status, output, and Evidence. Project owners/admins publish immutable validation-check catalog versions; an authorized coordinator can request only an exact check pinned in the Task envelope, and Forge can run configured checks after integration. Optional baseline comparisons distinguish regressions from existing failures. Agent validation-related cognition remains ordinary WorkUnit work, not deterministic validation evidence.

A Gate is a deterministic policy over exact durable records. Its immutable GateEvaluation records the exact policy revision, inputs, and outcome. Policy schema 2 can require passing ValidationRuns for pinned check keys and definition digests; each check resolves against the exact candidate subject. A Gate does not run a test, perform a review, integrate a WorkUnit, or merge a Repo. Lifecycle transitions and merge admission use the exact current evaluation where required. See [review and validation](concepts/review-and-validation.md) and [Gates](concepts/gates.md).

### Acceptance checks (V220)

Dispatch projects missing validation prerequisites as repository-scoped
dependencies. It leaves TaskLifecycle, leases and provider-start authority
unchanged (INV-016 and INV-017). Bounded triage history supplies advisory
recurrence evidence. Only a repeated action on the same finding and exact
inputs becomes a durable evidence wait. Existing Human decisions retain
priority (INV-019, INV-020, INV-029 and INV-031).

Exact catalog pins bind definition, criterion and trigger within the current
coordination authorization. The validation runner rechecks authority after
acquiring the workspace lock. SQLite checks the writable repository, project,
authorization and current definition at admission. A selected before-review
pin defers automatic scheduling on that repository until the exact check
passes. Review, validation and Gate evidence remain independent (INV-018,
INV-028, INV-030 and INV-034). See [acceptance checks](concepts/review-and-validation.md#executable-acceptance-criteria).

## Persistence and history

SQLite is the current persistence layer. Numbered migrations V001–V189 and their receipts remain in migration order; do not edit historical migration files (V176 is unused because V177–V179 already exist). V181 adds ordered Task repository scopes, mirrors the primary repository to `task.repo_id`, and stores explicit WorkUnit repository selections. PR13 preserved exact legacy provenance in dedicated history tables and removed retired runtime schemas after history cutovers. V135 repairs the canonical Project owner membership representation without inventing owners for ownerless Projects. V149–V156 add versioned TaskRole capability configuration and admission snapshots, durable automatic rework intents, Project defaults, review lines, exact approval inputs, immutable Artifact input/manifests, and audited reconciliation with an exact manual rework receipt. V157 advances a review line from its exact reviewed result across reports. V158–V160 add Task coordination, plans, materialization, quality requests, interventions, and resolution records; V161 adds durable quality-route counters and Human-escalation evidence. V167 adds optional Project plans and batch authorization. V171–V172 add the validation catalog, request kinds, and coordinator-replan ledger; V173–V175 add SCM credential references, PR feedback, Human decisions, and same-PR rework records. V180 adds immutable fallback and micro-fix receipts. V184–V185 add the review-range model and its authority; V186 narrows the PR6 orchestrator action effect guard to effect-creation events. V187 admits the WorkUnit integration parent row from the exact persisted repository result when a completed Execution has no scalar Workspace/SHA, while preserving the historical scalar binding. V188 adds immutable binding receipts for explicit execution of an approved coordination plan after a compatible authorization change. V189 adds immutable receipts for deterministic automatic local continuation of exact authorized plan, quality, and rework results. V198 adds a SQL-backed pending-correction ownership view and same-repository preparation, Execution-admission, and provider-Start fences for exact commit-range corrections.

Historical `agent_session_history`, immutable Execution records, ProjectRelease snapshots, Artifact and Evidence references, HarnessSession identities, cross-record IDs, migration decisions, ADRs, and upstream license attribution remain readable history. History does not regain runtime authority. ProjectRelease is a read-only historical snapshot and does not create a current Charter, milestone, readiness workflow, or release operation.

V167 stores immutable source bindings for TaskCoordination grants and batch
requests. A grant records the exact Project, batch, Task, authorized Human,
versions, Task objective, team/envelope snapshot, and coordinator Role/Actor in
the same write as the authorization change. Each batch request additionally
records whether it came from a scheduler claim, a Quality Replan Artifact and
producer Execution, an approved Human Replan Artifact, or an exact ReviewTriage
Report and reviewer producer Execution.

Configuration or data path changes can affect installed users. The current local identifiers include the `forge` brand, `FORGE_*` variables, `~/.forge`, `forge.yaml`, `forge.db`, `jwt_secret.bin`, `server.json`, workspace roots, and log locations. Changing them requires a separately reviewed discovery and preservation strategy; no such rename has been authorized.

## Runtime topology

| Part                                        | Current responsibility                                                                                                           |
| ------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- |
| `forge-cli` (`forge`)                       | Local server, web assets, REST and optional MCP endpoint, and embedded daemon startup.                                           |
| `api` and `api-types`                       | REST routes, permissions, serialization contracts, and public request/response types.                                            |
| `services` and `db`                         | Domain authority and SQLite persistence. `TaskLifecycleService` owns Task lifecycle decisions.                                   |
| `events`                                    | Event delivery and wake hints; durable domain records remain authoritative.                                                      |
| `mcp-server`                                | MCP tools over the same domain services and permissions.                                                                         |
| `forge-client` (`forge-ctl`)                | Command-line client for the REST API. It currently has no WorkUnit creation command.                                             |
| `forge-daemon`, `cli-adapters`, `executors` | External host transport, process supervision, and harness translation.                                                           |
| `workspace`, `git`                          | Repository isolation, path guards, workspace leases, and serialized Git integration.                                             |
| `config`                                    | Local settings, data paths, credentials, and defaults.                                                                           |
| `web/`                                      | React interface for Projects, Tasks, Executions, Agents, daemons, operations, settings, and historical ProjectRelease snapshots. |

## Public and local surfaces

The server binds by default to `127.0.0.1:0`: it selects an available loopback port and persists the bound address in `server.json` under the data directory. A later launch reuses that address when available. `FORGE_SERVER_BIND` or the config file can provide a fixed address.

The local configuration file is `~/.forge/forge.yaml` by default. Precedence is defaults, config file, environment variables, then explicit CLI overrides. `FORGE_DATA_DIR` selects the local data directory; `forge --data-dir` overrides it. The workspace root defaults to the operating system temporary directory under `forge/worktrees`. SQLite is stored as `forge.db`; the generated JWT secret is `jwt_secret.bin`; server discovery state is `server.json`. Execution logs, sessions, and media are also kept under the data directory. CLI login credentials use `<data-dir>/forge_ctl_credentials.json`. MCP client configuration is written to the selected client's project, local, or user config file.

The public surfaces are:

- REST under `/api/v1`, with authenticated resource authorization.
- MCP through the server's registered tool set; `tools/list` is authoritative.
- `forge-ctl`, which calls the REST API. It supports Projects, Repos, Tasks, Roles, Agents, provider settings, daemons, and MCP client setup; WorkUnits are managed through REST/MCP.
- The web UI, whose actual routes and navigation are defined in `web/src/router.tsx` and `web/src/components/app-shell.tsx`.
- Authenticated SSE at `/api/v1/events`, a bounded projection of durable events plus an allowlist of safe runtime hints.

The API and UI do not expose the retired Main Agent, Project Agent, Agent Chat, Product Genesis, Project OS, Attention, or legacy WorkflowEngine as operational features. Historical references in migration records, old changelog entries, generated ProjectRelease snapshots, or upstream material are retained as history.

## Configuration defaults

| Setting                        | Default                                                                                                     |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------- |
| Server bind                    | `127.0.0.1:0`; a free loopback port is selected and saved.                                                  |
| Data directory                 | `~/.forge` (or `.forge` when no home directory is available).                                               |
| Config file                    | `<data-dir>/forge.yaml`.                                                                                    |
| Database                       | `<data-dir>/forge.db`.                                                                                      |
| JWT secret file                | `<data-dir>/jwt_secret.bin`, created with restricted permissions when no configured secret is present.      |
| Server state                   | `<data-dir>/server.json`.                                                                                   |
| Workspace root                 | system temporary directory + `/forge/worktrees`.                                                            |
| Web assets                     | `web/dist` in a checkout, then installed `share/forge/web/dist`; `FORGE_WEB_DIST_DIR` overrides the lookup. |
| Default agent concurrency      | `1`.                                                                                                        |
| Default missed heartbeat limit | `3` intervals.                                                                                              |
| Default heartbeat interval     | `30` seconds.                                                                                               |

Supported settings are defined in `crates/config/`. Common environment variables include `FORGE_SERVER_BIND`, `FORGE_PUBLIC_BASE_URL`, `FORGE_DATA_DIR`, `FORGE_WORKSPACE_ROOT`, `FORGE_WORKSPACE_CLEANUP_DELAY_SECONDS`, `FORGE_AGENT_MAX_CONCURRENT_TASKS`, `FORGE_AGENT_HEARTBEAT_INTERVAL_SECONDS`, `FORGE_AGENT_MAX_MISSED_HEARTBEATS`, `FORGE_JWT_SECRET`, `FORGE_BCRYPT_COST`, `FORGE_CORS_ORIGINS`, and `FORGE_MEDIA_UPLOAD_LIMIT_BYTES`. `RUST_LOG` and `FORGE_LOG_FORMAT` configure logging.

## Container execution privilege

The container image runs Forge and its embedded shell as the unprivileged
`forge` user (UID/GID `10001`). The entrypoint starts as root only to inspect
`/data`, fails closed on an unapproved root-owned volume, and drops privileges
before `exec`; the application process is never root. An explicit
`FORGE_MIGRATE_ROOT_OWNED_DATA=1` one-time run authorizes ownership repair only
under `/data`. Workspace and repository mounts are never recursively rewritten.

Compose binds the host port to `127.0.0.1` by default. Public exposure requires
an explicit bind override, a reviewed proxy/TLS boundary, and the deployment
controls in [deployment](deployment.md). Do not infer daemon or Project
ownership for historical records during a container migration.

## Upstream

Forge originated from [ForgeAILab/forge](upstream.md). The origin and MIT attribution remain. This repository is independently maintained and does not promise architectural or release compatibility with upstream. See [upstream relationship](upstream.md).

## Task operating model and delivery

The [task operating model](concepts/task-operating-model.md) describes the current relationship between Project setup, explicit Task authorization, coordinator turns, assigned WorkUnits, review, validation, Human decisions, and delivery. Project Copilot remains a separate Project-scoped assistant and does not gain worker Execution or Task coordination authority. The [delivery fluency concept](concepts/delivery-fluency.md) summarizes the autonomous delivery path and its boundaries.

### Guided delivery and verification

Agent review independence is enforced through Task/role HarnessSession isolation; Human contributors cannot review their own result. Coordinators triage exact immutable findings through bounded typed outputs without becoming the approval authority. Validation checks, Human decisions, PR feedback, fallback, micro-fixes, and replans retain their own durable receipts and budgets. See [orchestration](concepts/orchestration.md), [review and validation](concepts/review-and-validation.md), [PR feedback](concepts/pr-feedback-loop.md), and [WorkUnits](concepts/work-units.md).

Phase 1 and phase 2 full CI results and the phase 3 NOT RUN boundary are recorded in the linked implementation plans. Acceptance with a real GitHub provider is not inferred from implementation or fixture evidence. The authority invariants remain in [Architecture V2](migration/architecture-v2.md).


## UI operation and recovery

[Operating Tasks from the UI](concepts/task-operations.md) specifies versioned
Project defaults and Task counters, the explicit same-request saved range-triage
effect retry, immutable Human context pinned at range activation, and exact
Proposal/Decision retry-exhaustion recovery. These preserve INV-016/INV-018
(scope and independent review), INV-030 (deterministic admission) and INV-038
(current authority). No migration launches work or changes existing Task limits.
Human context is supporting input and has no Artifact producer or verdict
identity. Its immutable revision is pinned by the range activation transaction
and included by the existing WorkUnit consumption-context renderer.

Coordinator availability recovery reuses exact durable wake/Execution bindings.
The periodic terminal scan repairs missed terminal delivery without moving the
event cursor. Review checkpoint budget exhaustion is local to that repository;
it never disables the global event consumer. Manual coordinator probes are
immutable Human intents for one next wake attempt, retaining INV-016, INV-017,
INV-019 and INV-038 and all normal provider-Start fences.

## Orchestrated integration recovery

V207 links a terminal integration conflict to one durable recovery plan under the
current `prepare_and_execute` authorization. The normal coordinator turn budget,
team/envelope checks and plan materialization remain authoritative. The coordinator
selects an eligible Agent for exactly one isolated repository WorkUnit in the
original role and repository scope; instructions pin every original source commit.
A result that drops original ancestry is rejected before integration. A declared
checkpoint independently reviews the exact integrated head before a reserved,
authority-checked ordinary integration records the original result as integrated.
The prior failure, original Execution and Human decisions stay immutable.
Recoveries serialize per Task and resume after restart; conflicts inside recovery
produce another bounded source-linked plan rather than repeating a terminal
receipt. No default-branch merge, external action or review waiver is granted.
Touched invariants: INV-016/017 (scope/isolation), INV-018/020 (independent review),
INV-019/022 (orchestrated work boundaries), INV-029/030 (durable idempotent
admission), and INV-038 (current authority at materialization/provider Start and
settlement admission).


Invalid range report output creates a source-bound repair record with the exact
WorkUnit version, independent reviewer, checkpoint, frozen range/input findings,
and current coordination grant. The existing failure receipt wakes the current
orchestrator; only its typed `repair_review_report` action can authorize the next
normal reviewer admission. The dispatcher supplies the validation failure and
full frozen contract to the fresh attempt. No report verdict or failed attempt
is rewritten. In a Project batch, the failed reviewer Execution's batch link and
the repair's pinned authorization version are the exact origin. Wake admission
checks that live grant under its write lock, and the coordinator Execution is
linked to the same batch in its admission transaction, so Provider Start applies
the normal batch fence. A paused batch defers the turn; a revoked or completed
batch cannot start it. A durable scan admits a repair whose event was already
acknowledged, and wake identity prevents a second turn. Result capture for already-running work remains separate from the
failure-budget fence on new admission and Provider Start. INV-016, INV-017,
INV-018, INV-030 and INV-038 remain binding.

### Automatic worker and review recovery (V212)

The durable failure policy must grant rework before the dispatcher considers a
confirmed OpenCode socket reset. Only a system-recorded terminal transport
failure on the latest assigned repository worker with an accepted Start, exact
active native session, unchanged profile, running dispatch and current
prepare-and-execute authorization qualifies. The admission transaction
revalidates these facts and the authorization-bound follow-up key. The ordinary
workspace, capacity, membership, retry, session and provider checks still apply.
No new external permission or review authority is inferred. Quota handling
continues to require its own typed routing evidence.

Automatic plan boundaries use the current integrated delta to avoid repeatedly
reserving an obsolete head. The scheduler and coordination overview use the
same chargeable checkpoint view. All original records remain auditable.
Touched invariants are INV-008, INV-010, INV-016–018, INV-030, INV-033 and INV-038.

### Manual recovery after a worker stalls

The coordination overview and the SQLite admission transaction use the same
stalled worker query. Only an explicit Human request can replace an unusable
session with a fresh one under manual recovery policy. The exact blocking
Execution, accepted provider Start, Actor, current profile, WorkUnit version,
old leases and retained workspaces must agree. The writer compares the old
and new workspace sets before issuing fresh leases, activating the Task and
recording the child and Human receipt together. A coordinator reaction has
no worker scope and cannot consume this recovery. The normal provider claim,
retry limits, independent review and external action checks remain in force.
This preserves INV-008, INV-010, INV-016–018, INV-030, INV-033 and INV-038.

### Development evidence authorization

V218 stores a separate Human grant in the answer transaction. The exact
decision, source triage, finding digest, current review head, team, policy,
authorization and owner/admin membership are checked at answer and provider
claim. The first matching worker consumes it with the provider attempt
receipt, after the normal Actor, WorkUnit and lease checks. V219 requires a fresh local adapter preflight before owner consent and
again before claim. Missing readiness never issues the permit. The authorized
adapter handles collection once after claim. The first worker and the exact
contributing range reviewer receive bounded evidence, never authority to run
the collection themselves. Failure after issuance is never replayed. The Task envelope, review verdict and Gate remain unchanged.
