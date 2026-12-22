# API Reference

## Task overview projections

Coordination blockers include `work_unit_id` for integration and review waits and
`repo_id` for a recovery with one explicit repository. Join these IDs to the
Task coverage candidate and exact checkpoint head. A checkpoint on a previous
revision cannot prove acceptance of the latest one. Human decisions expose
`range_question` from the private subject binding. The list also includes
`continuation_failed` for linked resumes so clients only need to fetch details
for failed continuations. Compare range question authorization to the current
Task before offering an answer. The server rechecks it on write.

### WorkUnit review submission

`POST /api/v1/work-units/{id}/review-report` accepts
`{ "expected_version": number, "report": SubmitReviewReportRequest }` and
returns `SubmitReviewReportResponse`. It requires the exact assigned Human
reviewer and an available, independent, same-Task subject. Result reviews use
the legacy `findings: string[]`; range reviews must name the review range frozen
on the reviewer WorkUnit, set `structured_findings` and `resolutions` (empty
arrays are allowed), and leave legacy `findings` empty. Forge derives the
technical attempt and verifies the exact frozen subject; request fields cannot
replace it.
For repository subjects, submission freezes each repository result and prepares
the exact read-only WorkspaceGroup before admitting the Human review attempt.
The Human attempt remains workspace-free.
The operation stores the ReviewReport and completes the reviewer WorkUnit;
`request_changes` completes the review work without approving the delivery.
An identical retry reuses the same provenance attempt and Artifact.

Review Gate candidates may pin `subject.reviewed_result` with
`work_unit_id`, the admitted `work_unit_version`, `execution_id`, optional
`artifact_id`, `commit_sha`, `workspace_id`, and `workspace_snapshot_digest`.
Those fields identify the delivered result, independently of the reviewer's
own workspace. Gate evaluation verifies the report against the durable
review-subject relation and source attempt. A WorkUnit-scoped review Gate
targets the reviewed WorkUnit, rather than its separate reviewer WorkUnit.

Forge exposes the versioned REST API at `/api/v1`. This reference describes the 0.9.3 public contract through migration V190 for Project, Task, Actor, TaskRole, RoleMembership, Execution, HarnessSession, WorkUnit, Workspace, collaboration, Artifact, Review, Validation, Evidence, Gate, and TaskLifecycle records. M1 adds Task and WorkUnit repository associations from V181; M2 adds grouped WorkUnit workspaces, exact per-repository Execution results, and repository-scoped review and validation projections from V182; M3 adds per-repository integration/PR batches, repository-aware dependency handoffs, and repository-set replan projections from V183; review ranges, coverage, policy and finding authority are recorded from V184–V185.

> The orchestrator owns work. The harness owns cognition.

Main/Project Agent, Product Genesis, Agent Chat, Attention, Charter, baseline,
milestone governance, legacy review rows, workflow state, and native runtime
controls are not operational REST resources. PR13 migrations V121–V134 complete
the persistence cutover and provider-start receipt changes. V135 repairs the
canonical Project owner membership representation. Retired runtime
schemas were removed after exact-history cutovers; preserved legacy records
remain in dedicated immutable history and migration ledgers. Unknown `/api/v1`
paths return the normal API `404 not_found` response;
removed routes are not retained as aliases or `410` dispatchers. Request DTOs
reject unknown legacy fields.

## Authentication, errors, and pagination

REST resources require a Bearer access token unless the route is part of the
public authentication or OAuth bootstrap flow. Reusable JWT, PAT, OAuth, and
daemon credentials are accepted only in the `Authorization: Bearer` header;
`?token=` credentials are rejected on REST, MCP, and daemon WebSocket routes. A
valid Authorization header always wins, and an invalid query value never
overrides it.

The browser EventSource cannot set an Authorization header. It first calls
`POST /events/ticket` with its Bearer token, then connects to
`GET /events?ticket=...`. The ticket is opaque, scoped to that user, expires
after 30 seconds, and is consumed on first use. It is not a JWT or a reusable API
credential. SSE reconnects request a fresh ticket. Terminal WebSocket attach
tokens remain short-lived and single-use, and daemon command WebSockets use the
daemon registration credential in the Authorization header.

Errors use `{ "code": string, "message": string, "details": object | null,
"request_id": string }`. Common outcomes are `400` for invalid input or an
unsupported lifecycle request, `401` for missing/invalid credentials, `404`
for absent or invisible records, `409` for version or authority conflicts,
and `422` for malformed DTOs or unknown request fields.

Repository-scope errors use `task.repositories.invalid` (`400`) for a missing
or repeated primary and duplicate repository IDs, `task.repositories.repo_not_in_project`
(`422`) for a repository outside its Project, `task.repositories.replan_required`
(`409`) after an Execution or when a change would invalidate an explicit
WorkUnit repository selection, `work_unit.repositories.invalid`
(`422`) for duplicate or non-writable WorkUnit repository IDs, and
`project.primary_repo_not_in_project` (`422`) for a primary repository outside
its Project. Coordinator replans return
`task.repositories.replan_primary_immutable` (`409`) for a primary change and
`task.repositories.replan_removal_blocked` (`409`, with `repo_id`) when a
removed repository may still have in-flight work. Stale Task or Project
versions return `409 version_conflict`.

Automatic Task coordination accepts only a Codex CLI coordinator supported by
the PR6 dispatcher. Authorization rejects other harnesses with
`coordination.coordinator_harness_unsupported` (`422`). If the selected Agent
becomes unsupported before the wake starts an attempt, the exact coordination
request transitions to `failed` with the same failure code and message.

If a provider Start may have taken effect but its response is uncertain, Forge
does not send another Start. A launch response can admit an Execution without
listing it in `started_execution_ids`; read that exact Execution and its
`execution_start_uncertain` state. Do not create another attempt or resend the
Start automatically.

An orchestrator action effect whose exact wake, Execution attempt, or TaskRole
snapshot changed before the effect committed is rejected as
`409 orchestrator_action.stale`; the effect is not written. This guard applies
only to the action's creation event (`message.created`, `handoff.created`,
`work_unit.created`, `proposal.created`), so later Human events on that entity
remain independent.

REST WorkUnit creation currently has no idempotency key. The MCP creation tool
uses an explicit caller-scoped key. Validation of PR14's
original head observed `POST /tasks/{task_id}/work-units` return
`500 internal_error` with SQLite code 517 (`database is locked`) after the
WorkUnit row had committed. A deterministic two-connection reproduction
located the failure in `TaskIntegrationOperationRepo::finish`: a deferred
read-then-write transaction could not upgrade after a concurrent commit. The
finish transaction now starts with `BEGIN IMMEDIATE`. If a create response is
ambiguous, inspect `GET /tasks/{task_id}/work-units` before retrying; a blind
retry can create a duplicate.

Paginated endpoints return `items`, `has_more`, `next_cursor`, and, where
requested, `total_count`. Cursors are opaque. The default page size is 20 and
the maximum is 100.

## Projects, repositories, hooks, and media

| Method and path | Contract |
| --- | --- |
| `POST /projects` | Create an ordinary Project from `{ name }`. It does not create a Charter, Genesis session, baseline, Agent binding, or Task. |
| `GET /projects` | List Projects visible to the authenticated user. |
| `GET /projects/{id}` | Read a Project and its generic Project hook configuration. |
| `PATCH /projects/{id}` | Update Project identity, pause state, supported generic hooks, nullable `primary_repo_id`, or nullable `default_review_policy`; include the expected `version`. The selected repository must belong to the Project. A primary or review-policy default change affects future Tasks only. A configured review policy is copied into each new Task, not inherited live. A null policy restores the standard automatic R1 fallback for future repository Tasks. |
| `GET /projects/{id}/task-role-defaults`, `PUT /projects/{id}/task-role-defaults` | Read or replace the role-to-worker template copied into new ordinary Tasks. Reads require Project visibility; updates require owner/admin membership and `expected_version`. Humans must be current Project members. Agents must be owned by the canonical Project owner; global visibility alone is not consent to run an Agent from another account. |
| `GET /projects/{id}/copilot`, `PUT /projects/{id}/copilot` | Read or assign the Project Copilot. Assignment accepts `expected_version` and nullable `agent_id`, requires current Project owner/admin authority and same-account Agent ownership. |
| `GET /projects/{id}/copilot/messages`, `POST /projects/{id}/copilot/messages` | Read the durable Project conversation using an opaque cursor, or send `{content, idempotency_key, task_id?}`. Sending requires Project write authority and enabled MCP, returns HTTP 202 with the durable run and user message. An optional Task must belong to the same Project. |
| `GET /projects/{id}/copilot/runs/{run_id}`, `DELETE /projects/{id}/copilot/runs/{run_id}` | Poll the exact run and its response, or cancel it. Cancellation revokes delegation; an uncertain or interrupted turn is not automatically replayed. |
| `GET /projects/{id}/copilot/activity` | Read the Project's Copilot tool outcomes and domain mutations, newest first, with `limit` and an opaque keyset `cursor`. Includes the run, exact entity and optional Task reference; excludes tool argument bodies and credentials. |
| `GET /projects/{id}/plan` | Read the optional Project work-packet DAG, its proposal/batch history and forecast. The initial graph version is `1`, including before a plan exists; the graph always includes every Project Task and canonical dependency edge. Each node reports `planned_work_units` and `completed_planned_work_units` across materializations, excluding cancelled work and separately tracked reviews, corrections and recoveries. Only lifecycle `done` counts as a completed Task. |
| `POST /projects/{id}/plan/proposals` | A Project writer submits `{ expected_version, document, idempotency_key }`. The typed document preserves sources and distinguishes inferred edges. A proposal does not authorize execution. |
| `POST /projects/{id}/plan/proposals/{proposal_id}/apply` | A Project writer applies an exact proposal with `{ expected_version, idempotency_key }`. It creates or maps Tasks and records graph history; it does not create worker Executions or authorize a batch. |
| `POST /projects/{id}/plan/batches` | A current Project owner/admin explicitly authorizes `{ expected_version, task_ids, max_parallel_tasks, idempotency_key }`. The service revalidates membership and canonical owner authority inside its transaction. |
| `POST /projects/{id}/plan/batches/{batch_id}` | A Project owner/admin sends `{ expected_version, action, idempotency_key }`, where `action` is `pause`, `resume`, or `revoke`. Copilot cannot authorize or change a batch. |
| `DELETE /projects/{id}` | Delete a Project under the existing workspace cleanup contract. |
| `POST /projects/{id}/pause`, `POST /projects/{id}/resume` | Pause or resume the Project. |
| `GET /projects/{id}/repos`, `POST /projects/{id}/repos` | List or add repositories. Create accepts PR provider settings, including `pr_provider_config.credential_id`; a Repo, provider config, credential reference, and primary-Repo selection are committed atomically. The Project's first Repo becomes its primary Repo; later Repos are added as non-primary Project repositories for multi-repository Tasks and leave the primary selection unchanged. The credential must be a configured GitHub SCM API key owned by the authenticated Project owner/admin. |
| `GET /repos/{id}`, `PATCH /repos/{id}`, `DELETE /repos/{id}`, `POST /repos/{id}/sync` | Read, update, remove, or sync a repository. `PATCH` can set `pr_provider`, polling/base URL configuration, and `pr_provider_config.credential_id`; setting the provider to `null` removes its configuration. Responses expose `has_credential`, `credential_handle_id`, and the handle label, never a secret. Sending `token` or `token_secret_ref` returns `400 repo.pr_provider_token_retired`. Deleting a Repo with any associated Task returns `409 repo_in_use` and leaves the Repo, primary-Repo selection, and Tasks intact. Deleting a Task-free Repo returns `204` and clears its primary-Repo selection atomically. |
| `GET /repos/{id}/pr-feedback-policy`, `PUT /repos/{id}/pr-feedback-policy` | Read or replace the PR feedback policy; owner/admin only. GET and PUT return `{policy, updated_at}`. PUT accepts `{expected_updated_at?, policy}` and atomically compares the supplied timestamp before writing; schema version, polling limit, trusted associations and logins are validated. Policy changes do not widen existing PR admissions. A stale timestamp returns `409 pr_feedback.policy_version_conflict`; invalid policy returns `400 pr_feedback.policy_invalid`. |
| `GET /projects/{id}/project_hook_runs` | Read generic Project hook run history. |
| `GET /projects/{id}/media`, `POST /projects/{id}/media` | List or upload Project media. |
| `GET /projects/{id}/media/{asset_id}` | Read an exact media asset. |
| `POST /projects/{id}/media/{asset_id}/redact`, `.../purge` | Record the existing media redaction or purge action. |
| `GET /projects/{id}/integration`, `POST /projects/{id}/integration`, `PATCH /projects/{id}/integration`, `POST /projects/{id}/integration/sync` | Manage the Project's external issue integration. Create accepts and GET/PATCH return `credential_env_var`, the environment variable name Forge reads during sync; the credential value is never returned or stored. Optional `default_implementer` is an exact `ActorRef`; imported issues create ordinary Tasks and add that Actor to the copied `implementer` TaskRole, creating the role only when the Project has no default for it. Sync fails closed if the configured Actor is not valid for the Project. Lifecycle begins at the normal Task creation state; legacy `default_task_state` and singular assignment fields are rejected. |
| `GET /projects/{id}/members`, `POST /projects/{id}/members`, `PATCH /projects/{id}/members/{user_id}`, `DELETE /projects/{id}/members/{user_id}` | Manage Project membership. |

An untouched default manual TaskCoordination may have a stale placeholder team
snapshot after Project TaskRole defaults are copied. Batch authorization may
refresh only that unconfigured manual default, using its exact coordinator
Role/Actor and the current team generation under compare-and-swap. A Human-
customized envelope or team snapshot stays strict. This default is identified
by its semantic values, not by `authorization_version=1`.

The Project graph version covers Tasks and canonical dependencies even when no
plan has been applied. A partially imported plan Task remains visible with
`plan:apply_incomplete` and cannot be admitted or prepared until application
completes. A retry of the same proposal apply must keep its original
`expected_version` and `idempotency_key`; the stable proposal/node import keys
resume the Task import while the graph remains at the proposal's base version.
If another graph mutation advances the version, the retry returns
`409 version_conflict`; refresh and review the proposal instead of rebasing it
or changing the retry key. A `409 project_plan_apply_incomplete` from an attempt
to prepare a staged Task identifies this same fail-closed condition.

Project reads require an exact `project_member` row for a Project with a
canonical owner; every membership role, including `viewer`, can read. Ownerless
system Projects retain public read behavior. The canonical owner is represented
by that owner membership (INV-040), not by an authorization shortcut.
Invisible reads return the normal `404 not_found` response. Project lists filter
by this read rule before pagination and report counts only for the caller's
visible Projects.

Visibility does not grant mutation authority. Ordinary Project-derived work
requires an explicit `owner`, `admin`, or `member` membership. Project
membership add/update/remove already requires owner/admin in
`ProjectMemberService`. Viewers retain reads but no longer inherit writes from
visibility. Project administration and
sensitive configuration, including Project update/delete/pause/resume, generic
hooks, Repo/PR provider configuration, and integrations, require owner/admin.
Membership administration keeps its existing owner/admin checks. `owner_id` is
the canonical owner and must have an exact `project_member` row with role
`owner`; V135 repairs historical representation without inventing an owner for
an ownerless Project. Additional owner memberships are allowed. Removing or
demoting the canonical owner atomically transfers canonical identity to another
current owner, or returns `409 last_owner`. All owner mutations revalidate the
caller, target, role set, and Project inside one `BEGIN IMMEDIATE` transaction,
so a stale preflight cannot authorize a last-owner race. Ownerless Projects
remain readable, but are writable only through an explicit membership with the
role required for that operation; public visibility does not select or create
an owner, and first-user bootstrap does not claim historical ownerless
Projects. Media upload and evidence attachment use ordinary write
authority; redaction and purge keep the existing media owner/admin disposition
check. Foreign private Project reads continue to return `404`; visible callers
without write authority receive `403`.

MCP uses the authenticated `McpContext.user_id` for the same read, write, and
admin rules as REST. `McpContext.project_id` only narrows resource scope. A
Project-scoped call cannot gain authority from its scope, and user/local calls
still authorize each exact resource. Creating a Project through REST or MCP
records the authenticated Human as owner and creates the owner membership in
the same SQLite transaction as the Project.

Repo and integration endpoints resolve the owning Project before access. Task,
Workspace, Execution, dependency, external-link, Review, ValidationRun,
Evidence, Gate, and collaboration endpoints resolve their exact parent Task
and apply the same Project visibility rule before reads or mutations. A known
resource UUID does not grant access to another user's Project. Project-scoped
MCP configuration also checks visibility before reading or writing repo config.
REST and MCP Agent rosters filter private identities before pagination, so
cursors and page metadata do not reveal other users' Agents. Provider runtime
projections include only visible Agents and Daemons.

Project media remains a Project resource. The retired Task comment/media
attachment surface is not part of this API. Project task-role defaults are a
template, not a replacement for Task-scoped authority: ordinary Task creation
and subtask creation copy the configured roles, coordination modes, and active
memberships in the Task creation transaction. Later Project default edits do
not change existing Tasks, and Task role edits do not change the Project
template. Automation Tasks do not inherit these defaults. Legacy state-driven
lifecycle hook settings are preserved as history but are no longer dispatched.
Generic Project hook rules are a separate target surface.

External issue integration secrets are accepted only on create/update and are
never returned. Legacy integration default-state and singular-assignee values
are no longer runtime columns; V123 preserves exact source values as migration
provenance and active defaults use an exact `default_implementer` ActorRef.

## Tasks and TaskLifecycle

| Method and path | Contract |
| --- | --- |
| `POST /projects/{project_id}/tasks` | Create a Task. Supported fields include `title`, `description`, `parent_task_id`, `priority`, and optional `repositories: [{repo_id, role}]`, where role is `primary`, `affected`, or `context`. Omission inherits the parent scope or Project primary; `repositories: []` creates a repo-less Task. Project task-role defaults are copied atomically. Tasks copy an explicit Project review policy. If absent, repository Task creation atomically pins the standard R1 automatic commit-range policy (required coverage, one reviewer, thresholds 800 lines/25 files) without changing Project configuration; the Task source is `project_default` and a system event records `policy_origin: forge_default`. Saved team defaults determine its reviewer role for each new Task. Clearing a Project policy restores this fallback for future repository Tasks; existing Tasks remain unchanged. Fallback requires a canonical Project owner; historical ownerless Projects retain their previous behavior. |
| `PATCH /tasks/{id}/repositories` | Replace the repository scope with `{expected_version, repositories}`. A non-empty set has exactly one primary; all repositories must belong to the Task Project. After an Execution, an authorized replan is required. Before an Execution, the update cannot remove or make read-only a repository explicitly selected by an existing WorkUnit. |
| `GET /tasks/{id}` and Task list responses | Include the active `repository_set_revision` and `repository_set_digest`, repository rows with `change_state` (`pending`, `changed`, or `unchanged`) and exact integration/merge/PR identity, plus the full `repository_merge_batches` history. Context repositories remain read-only. |
| `GET /projects/{project_id}/tasks` | List Tasks. Filter with `lifecycle_state`, `priority`, and `q`; order with the supported Task sort fields. Task classification is not a filter. `status`, `include_cancelled`, and `include_archived` are rejected. |
| `GET /tasks/{id}`, `PATCH /tasks/{id}`, `DELETE /tasks/{id}` | Read, update, or delete a Task. Updates require the Task `version`. |
| `GET /tasks/{id}/review-policy`, `PUT /tasks/{id}/review-policy` | Read or set the versioned Task review policy. PUT accepts `{expected_revision?, policy}` and requires Project owner/admin authority. The Task policy is authoritative; changing a Project default does not alter existing Tasks. |
| `GET /tasks/{id}/review-coverage` | Read per-writable-repository coverage with `checkpoints_used` (chargeable attempts) and `waiting_work_unit_ids` (unique consumers still waiting for a current plan pass) in both REST and MCP. These are separate from the coverage digest. Includes policy revision, base/candidate/frontier, reviewed ranges and reports, unreviewed commit count, open findings by severity, active checkpoint, status, and snapshot digest. A range is covered only when an acceptable report satisfies the policy quorum over that exact integrated range. |
| `GET /tasks/{id}/review-checkpoints`, `POST /tasks/{id}/review-checkpoints` | List checkpoints or request a range review with `{repo_id, reason, idempotency_key}`. Forge resolves commits from durable Task/repository facts; callers cannot supply SHAs. Requests require a current review policy and a successful integrated head. |
| `POST /tasks/{task_id}/review-checkpoints/{checkpoint_id}/retry` | Retry a blocked checkpoint with `{expected_version}`. Project owner/admin only; the service checks the current integrated head and checkpoint version. |
| `POST /tasks/{task_id}/review-checkpoints/{checkpoint_id}/attributions` | Record `{expected_version, attributions, rationale}` for unrecorded commits. Each attribution binds a commit SHA to an ActorRef; Project owner/admin authority and an exact Human Decision are required. |
| `GET /tasks/{id}/review-findings` | List findings with optional `repo_id`, `severity`, `open`, `cursor`, and `limit` filters. Responses include current openness, locations and attribution, triage, correction links, and resolutions. Optional `total_findings` counts all recorded findings in the repository scope before filtering by severity, open state or cursor. The Task overview requests `open=true` and follows all cursors. The Review tab keeps the full history. |
| `POST /tasks/{task_id}/review-findings/{finding_id}/waiver` | Record `{expected_coverage_revision, rationale, reference}`. Requires an active Human Task-team membership or Project owner/admin authority and a non-empty reference. P0 findings cannot be waived. |
| `POST /tasks/{id}/review-base` | Re-baseline one writable repository with `{repo_id, expected_coverage_revision, rationale}`. Project owner/admin only; Forge records a Human Decision and derives the base from repository facts. |
| `POST /tasks/{id}/subtasks/reorder` | Reorder exact child Task IDs. |
| `GET /tasks/{id}/dependencies`, `GET /tasks/{id}/dependents` | Read same-Project Task dependencies. |
| `POST /tasks/{id}/dependencies` | Add a same-Project dependency using `{ depends_on_id, expected_graph_version, idempotency_key }`. Writes pass through the Project DAG service. |
| `DELETE /tasks/{id}/dependencies/{dep_id}` | Remove a dependency using JSON body `{ expected_graph_version, idempotency_key }`. Writes pass through the Project DAG service. |
| `GET /tasks/{id}/workspace`, `GET /tasks/{id}/diff` | Read the primary repository's Task integration workspace or inspect its current diff. The scalar workspace route keeps its single-repository projection; WorkUnit integration results identify each repository. Workspace mutation and recovery require an exact WorkUnit and Workspace identity. |
| `GET /tasks/{id}/lifecycle` | Read the authoritative aggregate TaskLifecycle and its version. |
| `POST /tasks/{id}/lifecycle` | Request a deterministic TaskLifecycle edge with `to_state`, `expected_lifecycle_version`, and `idempotency_key`; use `gate_evaluation_id` for an edge admitted by that exact evaluation. `reason_kind` and `reason_ref` must be supplied together, with non-empty values, or both omitted. |
| `GET /tasks/{id}/lifecycle/transitions` | Read exact durable transition receipts and facts. |
| `GET /tasks/{id}/gates`, `POST /tasks/{id}/gates` | List or create Task-scoped Gates. |
| `GET /gates/{id}`, `PUT /gates/{id}/policy`, `POST /gates/{id}/evaluate` | Read a Gate, revise its policy against the expected revision, or evaluate its exact current inputs. |
| `GET /gate-evaluations/{id}` | Read one immutable GateEvaluation and its frozen input facts. |
| `POST /tasks/{id}/merge` | Request merge admission using the exact satisfied GateEvaluation. The response retains the 0.9.1 scalar fields and adds `repository_merge_batch_id` and per-repository results. The service rechecks its current policy and input identities under the Task integration lock; merge remains a Human action. |
| `GET /task-role-capabilities` | Read the closed capability catalog and editable role templates. The web client uses this response instead of maintaining its own catalog. |
| `GET /tasks/{id}/task-roles`, `POST /tasks/{id}/task-roles`, `PATCH /tasks/{id}/task-roles/{role}` | Read or update TaskRole definitions, including versioned `configuration` with `display_label`, `capabilities`, and optional `rework` route. Capability and orchestration policy changes require Project owner/admin authority and exact TaskRole version. |
| `GET /projects/{id}/task-role-defaults`, `PUT /projects/{id}/task-role-defaults` | Read or replace Project TaskRole templates. Defaults store route references by role name and resolve them to Task-local IDs on Task creation. Updates require Project owner/admin authority and the expected defaults version. |
| `POST /tasks/{id}/task-roles/{role}/members`, `PATCH /tasks/{id}/task-roles/{role}/members/{membership_id}` | Add or update an exact RoleMembership. Memberships name a Human or Agent Actor. |

When present, `parent_task_id` must identify a root Task in the same Project;
the parent and child `repo_id` values must match, including when both are null.
Only one subtask level is supported, and a Task with children cannot itself
become a subtask. TaskService enforces parent-backed create,
batch create, attach, reparent, detach, and Task soft-delete in one SQLite
`BEGIN IMMEDIATE` transaction. A Task with live subtasks cannot be deleted;
move, detach, or delete those subtasks first. New attachments and reparents
append at the next destination `subtask_order`; detach clears both fields. An
ordinary Task update leaves the existing structure untouched.

TaskLifecycle is aggregate progress and the sole persisted Task state
authority. V129 removed `task.status`, task state configuration, and entry
barrier compatibility columns after archiving their exact values. Workflow
templates, transition logs, and legacy GateConfig do not advance TaskLifecycle;
their source records remain only in migration history where preserved.

## Task coordination

Task coordination prepares work from a Task objective without requiring the
Human to create implementation WorkUnits first. It is separate from worker
Execution. `manual` keeps the existing flow; `proposal` produces an
inspectable `work_unit_plan` and waits for Human approval; `prepare_and_execute`
materializes an in-envelope plan and records the normal Task launch intent. The
coordinator turn is a workspace-free, read-only Execution admitted through the
existing Orchestrator wake machinery. It is not a WorkUnit and does not grant
repository, worker, Gate, review, merge, or TaskLifecycle authority.
TaskLifecycle remains the sole aggregate Task state authority.

Requests expose an immutable `kind`: `work_unit_plan` retains the existing plan
Artifact flow, while `review_findings` binds `review_report_artifact_id`,
`review_report_digest`, and `review_producer_execution_id` to one exact immutable
request-changes report. These nullable source fields are absent in meaning
(`null`) for plan requests. The report producer is the reviewer Execution;
`execution_id` on the request is the coordinator Execution that decides how to
route the findings. Review requests are generated by the authorized durable
consumer, not accepted through the generic planning request endpoint.

A review-findings turn accepts exactly one bounded `correct`, `recheck`, or
`human` decision for that source and ends in `triaged`. It creates no
`work_unit_plan` Artifact. `correct` permits the existing exact correction and
fresh-review chain; `recheck` creates a fresh isolated formal review of the same
frozen result; `human` requires an explicit decision. The decision and terminal
request state commit together. `triaged` never means review PASS, a satisfied
Gate, integration, merge or Task Done. Subsequent request-changes reports return
through a new exact source-bound request under the same current authorization
and separate budgets. A passing reassessment satisfies only the current formal
review policy; the coordinator cannot waive the first report or a Gate.

The review-findings harness response is a separate strict JSON envelope:
`schema_version: 1`, exact `request_id`, `task_id`, `authorization_version`, and
one-element `review_findings`. Its decision contains the same authorization
version, `review_report_artifact_id`, `report_digest`, `disposition`, bounded
`rationale` and `instructions`. Unknown fields, generic `actions`, plan outputs,
multiple decisions and mismatched sources are rejected. Generic Orchestrator
responses retain their `actions` schema and cannot carry review triage.

Batch review requests use `review_triage` origins with exact source report and
reviewer Execution, current Project/batch/graph/Task versions and authorization.
Generic wakes remain fenced. Admission and Provider Start revalidate the source
and authority; pause, revocation, stale teams and uncertain Starts retain their
existing fail-closed recovery semantics. Replays reuse the same request and
budget charge. Task Done and successor release still require the exact
successful TaskMerge and required delivery/handoff evidence.

All routes require Task visibility; mutations require current Project write
authority and exact expected versions. Record shapes and the authority matrix
are in [the PR0 contract](plans/pr0-task-coordination-contract.md).

| Method and route | Effect |
|---|---|
| `GET /tasks/{id}/coordination` | Read the current authorization version, resolved team (names, harness/host, capabilities), envelope, blockers, latest turn, latest plan, lifecycle, dispatch intent, and `project_plan_batch_scope` (`null` or `{ batch_id, batch_state, task_state, blocker }`) from the exact current authorization binding. Batch-scoped versions expose `can_request: false` because the generic turn route rejects their origin. `can_authorize` reports caller eligibility; it does not bypass a batch binding or its active-state preconditions. `0 WorkUnits` is a valid starting state. |
| `GET /tasks/{id}/fallback-receipts` | Read Task-visible fallback receipts with the replaced and selected Actor, TaskRole, failure class, chain index, cost class, and exact authorization/envelope/route-attempt digests. |
| `GET /tasks/{id}/micro-fixes` | Read bounded micro-fix receipts, declared findings and paths, diff counts, bounds outcome/violation, reviewer profile cost class, and exact commit references. |
| `GET /tasks/{id}/coordinator-replans` | Read coordinator replan ordinal, reason, evidence links, deterministic classification and measured facts, state, and any linked Human decision. |
| `POST /tasks/{id}/coordination/authorize` | Create or replace the versioned authorization. In envelope v2, each `validation_checks` item can additionally carry `definition_id` (active Project or exact writable repository definition, owner/admin), `criterion` (1–512 UTF-8 bytes) and `before_review` (default false, requires both fields and `after_integration`). Before-review pins can declare optional string arrays `required_tools` and `required_fixtures` (up to eight distinct values each). The coordination overview reports repository-scoped `validation.missing_tool`, `validation.missing_fixture`, `validation.workspace_pending` or `validation.check_authority` blockers. See [execution semantics](concepts/review-and-validation.md#executable-acceptance-criteria). Body: `expected_task_version`, `expected_coordination_version`, `mode`, optional exact `coordinator_task_role_id` and `coordinator_actor`, optional `envelope`, `idempotency_key`. The coordinator TaskRole must currently have `orchestration` capability, the Actor must be an active member, and automatic modes require a Codex CLI Agent accepted by the PR6 dispatcher (`422 coordination.coordinator_harness_unsupported` otherwise). If the current authorization is bound to a running or paused Project batch, the generic route returns `409 project_plan_batch_inactive`. Explicitly revoke the Task authorization or revoke/complete the Project batch before creating a fresh standalone Human authorization. The old batch grant then becomes stale and admits no further work; the new authorization does not revive it. |
| `POST /tasks/{id}/coordination/revoke` | Revoke the authorization, advance its version, and preserve existing WorkUnits, plans, and history. Running Executions are not silently stopped. |
| `POST /tasks/{id}/coordination/requests` | Request one bounded turn. Body: expected Task/coordination versions, `objective`, optional free-text `constraints`/`context`, `acceptance_criteria`, idempotency key. Plain context is not treated as an internal replan binding. Required range-review policy also checks reviewer role capability and assignment before admitting the planning turn; `review.checkpoint.reviewer_unavailable` reports missing or ambiguous configuration. A Human coordinator returns `422 coordination.human_turn_unsupported`; use manual editing. Replays return the same request. A version minted by a Project batch is scoped to that batch and returns `409 project_plan_batch_inactive` through this generic route, even after batch revocation or completion; create a fresh explicit TaskCoordination authorization to restore the standalone request flow. |
| `GET /tasks/{id}/coordination/requests/{request_id}` | Read the exact turn state, wake, Execution, failure reason, plan Artifact, and brief. |
| `GET /tasks/{id}/coordination/plans/{artifact_id}` | Read the inspectable plan and its parsed WorkUnits, roles, Actors, dependencies, review subjects, optional per-WorkUnit `repository_ids`, optional complete `repository_set` proposal, proposal/decision, and materialization receipt. Omitted or empty `repository_ids` means all writable repositories in the effective Task set. When the plan omits `repository_set`, the response omits it and uses the current Task set. |
| `POST /tasks/{id}/coordination/plans/{artifact_id}/approve` | Approve or reject one exact plan by digest. Approval records a `Decision` on the exact open Proposal; a changed digest or Proposal version returns a typed conflict. |
| `POST /tasks/{id}/coordination/plans/{artifact_id}/materialize` | Atomically create WorkUnits, dependencies, review subjects, and Artifact input pins from one approved plan, with a deterministic replay receipt. Every non-empty `repository_ids` list must contain unique writable IDs from the current Task set or proposed `repository_set`; duplicate, unknown, or `context` IDs return `422 coordination.invalid_plan`. A non-review WorkUnit with non-empty `repository_ids` and `requires_integration: false` returns `422 coordination.plan_repository_requires_integration`. The selection and immutable repository-set revision pin are written in this transaction. An approved coordinator replan may also materialize its complete `repository_set`; the exact Human decision and base revision are revalidated in the same transaction, and new WorkUnits pin the new immutable revision. Removing a repository or downgrading a writable repository to `context` while open WorkUnits, running Executions, active leases/batches, or nonterminal PR/admission state may depend on it returns `409 task.repositories.replan_removal_blocked`. Primary changes return `409 task.repositories.replan_primary_immutable`. The operation also records the normal launch intent; dispatch still revalidates every worker assignment, capability, and lease. A paused Task returns `409 coordination.paused`. This route keeps its strict binding to the plan's original authorization version; it never rebinds a changed authorization. |
| `POST /tasks/{id}/coordination/plans/{artifact_id}/execute` | Explicit current Human approval and execution of one exact plan. Body: `expected_task_version`, `expected_coordination_version`, `expected_plan_digest`, `expected_plan_version`, `expected_request_version`, `idempotency_key`. A `proposed` plan is approved by this exact action before execution; an already approved plan is reused without a new planner Execution. If the plan's original authorization version differs from the current one, Forge records a durable binding of the exact original plan digest to the current authorization in the same `BEGIN IMMEDIATE` transaction as WorkUnit materialization. Reuse requires a non-manual authorization with the same Task version, team digest, envelope digest, coordinator TaskRole/Actor (proved from the request's coordinator Execution authority), and current review policy. Revoked, stale, manual, team, envelope, Task, coordinator, or review-policy changes return a typed `409` and create no WorkUnits. The plan Artifact, its original authorization version, request identity, instructions, and digest remain immutable; the materialization and launch intent use the current authorization with the binding proof. A replay returns the same materialization and WorkUnit IDs, retries only launch preparation, and does not duplicate WorkUnits, Decisions, or bindings. Failed preparation or dispatch remains retryable with that exact receipt. Generic execution rejects Project-batch authorizations (`409 coordination.batch_execution_not_permitted`); use the Project batch controls. Scope/authority replans require their exact Human decision before execution; generic approve/reject returns `409 coordination.replan_human_decision_required`. Paused, ready-to-merge and terminal Tasks admit no new plan work. Late transactional races can return generic `version_conflict`; refresh the current facts before retrying. |
| `GET/POST /tasks/{id}/coordination/quality-requests` | List or create structured quality requests. Categories are `delivery_correction`, `plan_revision`, `specialist`, and `human_decision`; targets are `implementation`, `orchestrator`, `specialist`, or `human`. Creation records routing facts and consumes the Task-global and exact-route budgets atomically; a deterministic Handoff is informational. An optional `source_execution_id` attributes a ReviewReport-sourced request to the exact reviewer Execution instead of the calling Human. The durable consumer creates or links a correction/specialist WorkUnit or opens a plan-revision turn. Responses include `work_unit_id`, `coordination_request_id`, exact resolution evidence, and `quality_route` with stable `id`, `round`, `limit`, and source TaskRole. Review reports on the same review line share a route even when category or destination role changes. |
| `POST /tasks/{id}/coordination/quality-requests/{request_id}/resolve` | Resolve, cancel, or escalate one exact request using its version. |
| `GET/POST /tasks/{id}/coordination/interventions` | Read or create one versioned Human/Copilot intervention. Kinds are `instruction`, `decision`, `pause`, `resume`, `cancel`, `revoke_authorization`, and `request_replan`. Project Copilot may record an instruction through this same circuit; it cannot request a replan, pause, cancel, revoke, approve, or decide. |

Coordination authorization envelopes default to schema version 1. Version 2 may
include `micro_fix: {enabled, max_files, max_changed_lines, max_per_task,
extra_forbidden_globs}`, `micro_fix_reviewer: {task_role_id, agent_id,
cost_class}`, `fallback_agents: [{task_role_id, agent_id, cost_class,
max_wait_seconds}]`, and `allow_coordinator_replan`. Product maxima are 3 files,
60 changed lines, and 3 micro-fixes per Task; fallback accepts at most three
Agents per TaskRole and a wait of at most 86400 seconds. `cost_class` is
`economy`, `standard`, or `premium`. Authorization validates that fallback and
reviewer Agents are active members of the exact TaskRole and belong to the
Project owner's account; the coordinator Agent cannot be in a fallback chain,
and a micro-fix reviewer needs `formal_review` in an allowed review role.

Unset v2 fields are omitted from serialization, preserving the historical
canonical JSON and digest for envelopes that do not use these fields. The phase-3
runtime uses these grants for exhausted-route fallback, bounded micro-fix
corrections, and coordinator replans. A micro-fix is available only when the
envelope grant and explicit TaskRole action both allow it. Forge checks the
completed diff against the reviewed commit and declared paths; bounds violations
emit a typed `micro_fix.bounds_exceeded` event and return the result to ordinary
triage. Every correction still receives formal review of its exact result and a
fresh Gate. `propose_replan` requires `allow_coordinator_replan` and an explicit
TaskRole action. Its plan is classified against the captured Task objective,
team, WorkUnit budget, repository/path scope, and envelope; a scope or authority
change requires an exact Human decision before materialization. The V172 ledger
limits coordinator replans to two per Task.

The coordinator receives the Task's repositories as `{ id, name, role }` entries
and returns the ordinary `work_unit_plan` JSON shape. Each `work_units[]` entry
may optionally include `repository_ids: ["repo-id"]`; the IDs must be unique
`primary`/`affected` members of the effective Task set. A replan validates
against its proposed `repository_set` when present. Empty or omitted arrays are
omitted from serialized plans, preserving older plan digests and selecting all
writable repositories.

A replan `WorkUnitPlan` may carry `repository_set: [{repo_id, role}]` as a
complete replacement. Its roles are `primary`, `affected`, and `context`; the
primary must remain the Task's current primary, and the input order determines
positions after it. Omitting the field preserves the existing plan wire shape
and repository set. Rust classifies any membership, role, or ordering change as
`scope_or_authority_change`, which requires the exact Human approval. A change
to `repository_ids` on a stable existing WorkUnit key has the same
classification. Resume
rechecks the captured revision/digest and decision inside materialization,
creates the immutable revision, and pins only new WorkUnits to it. Removal or
downgrading a writable repository to `context` is rejected while any open
WorkUnit, running Execution, active lease/batch, or nonterminal PR/admission
may still depend on that repository. Old revisions
and their pins remain immutable; removed catalog rows stay as `context` for
historical references. Direct repository PATCH still returns
`409 task.repositories.replan_required` after the first Execution.

The coordination overview returns the authorized `fallback_agents` chain and
optional `micro_fix_reviewer`; each grant includes its `cost_class`, which the
team/coordination view displays so preauthorized lower-cost profiles remain
visible.

After atomic materialization commits, ready assigned Agent repository scopes
are prepared through the existing WorkUnit workspace service before launch.
Preparation failures are returned in `launch_blockers`; the plan receipt and
WorkUnits remain durable. Replaying materialization reuses that receipt and
retries preparation/launch under its exact current authorization. It creates no
duplicate WorkUnits. The running dispatcher prepares later dependent plan and
exact quality/rework scopes when ready. Manual Tasks and Human/unassigned
scopes retain their existing preparation path.

Typed coordination errors use `403 coordination.not_authorized`,
`409 coordination.version_conflict`, `409 coordination.authorization_stale`,
`409 coordination.plan_digest_mismatch`, `409 coordination.idempotency_conflict`,
`409 coordination.already_materialized`, `409 coordination.plan_not_approved`,
`409 coordination.plan_authorization_incompatible`,
`409 coordination.turn_running`, `409 coordination.plan_pending_materialization`,
`409 coordination.paused`, `422 coordination.invalid_plan`,
`422 coordination.unsupported_plan_item`, `422 coordination.human_turn_unsupported`,
`429 coordination.budget_exhausted`, `503 coordination.host_unavailable`,
`coordination.output_not_permitted`, and `coordination.replan_limit_reached`.
`coordination.turn_running` is returned when a Task-scoped Execution,
workspace lease, or integration terminal still holds legacy Task workspace
authority during WorkUnit creation or plan materialization; retry after the
current coordination turn finishes. A coordination plan Decision does not wake
the event-driven Orchestrator, and `coordination.plan_pending_materialization`
rejects an orchestrator WorkUnit-creation action while an approved plan has no
materialization receipt.
The generic coordination request route can also return
`409 project_plan_batch_inactive` when the supplied authorization version belongs to
a Project batch; batch continuations must retain their exact scheduler, quality,
approved-plan, or review-triage origin binding.

Every batch continuation records its origin directly. A Human `request_replan`
must supply the exact plan Artifact ID; it qualifies only while approval is
valid in the active authorization and batch. If already materialized, its
receipt must bind that exact Artifact, Task, request, digest, and authorization
version. Several plans can remain approved in one authorization; the resolver
uses the supplied ID, never the latest-plan projection or timestamp ordering.

The coordinator turn output is one JSON `work_unit_plan` object with
`schema_version: 1`, exact request/authorization/team/envelope/objective
digests, and at most four WorkUnits. WorkUnit IDs are generated by Forge during
materialization; the model cannot choose IDs, create TaskRoles, change
memberships or capabilities, request merge, or grant worker authority.

Public SSE events are `task.coordination_authorized`,
`task.coordination_revoked`, `task.coordination_requested`,
`task.coordination_turn_started`, `task.coordination_request_state_changed`,
`task.coordination_plan_proposed`, `task.coordination_plan_approved`,
`task.coordination_plan_rejected`, `task.coordination_plan_materialized`,
`task.quality_requested`, `task.quality_request_resolved`,
`task.intervention_recorded`, `task.intervention_state_changed`,
`task.validation_check_requested`, `task.validation_check_completed`,
`task.validation_comparison_recorded`, `task.human_decision_requested`,
`task.human_decision_answered`, `task.human_decision_closed`, and
`task.work_unit_fallback`, `task.micro_fix_bounds_exceeded`, and
`task.coordinator_replan_proposed`, and `task.repository_set_replanned`. The
repository-set event carries only Task/revision/digest, plan Artifact, and
HumanDecision IDs. Fallback events carry the WorkUnit and origin
Execution IDs, receipt and TaskRole IDs when reassigned, source and destination
Agent IDs, chain index, cost class, authorization version, envelope and route
attempt digests, and outcome/reason state. An exhausted or no-longer-authorized
chain remains blocked and emits its safe reason code. Events carry
IDs, states, versions, digests, route counters, and safe escalation codes; never
plan content, prompts, briefs, free-form escalation text, credentials, or paths.
`task.quality_requested` carries `state`, `route_id`, `route_round`,
`route_limit`, the safe escalation code, and exact cycle request/TaskRole IDs
when present. The free-form reason remains available on the durable request
response only.

The internal `micro_fix.bounds_exceeded` event is projected publicly as
`task.micro_fix_bounds_exceeded`. Phase-3 event payloads use an explicit
allowlist of identifiers, digests, classifications/statuses, cost class, and
bounded counters; they contain no plan or findings bodies, declared paths,
prompts, or credentials.

Quality requests are limited to four admissions per durable source chain,
in addition to the existing Task-global budget. The exact rework round budget
remains independent and is governed by the Task's current
`max_rework_rounds` (1–1000); stored range rework and correction-batch rounds
use the same bound. If unresolved route requests target roles
A, B, then A, the third request is persisted as `requires_human` with
`quality_route.escalation.reason_code = "coordination.quality_route_ping_pong"`.
The escalation includes the exact cycle request IDs and TaskRole IDs. Route or
global budget exhaustion, and failures discovered by the durable quality
consumer, also return a durable `requires_human` state with an inspectable
reason; these conditions do not create an unlinked WorkUnit or replace review
evidence. V161 marks older `requires_human` requests with an explicit
`coordination.legacy_reason_unavailable` reason when no original reason was
stored, without changing their state.

Example response fragment:

```json
{
  "state": "requires_human",
  "quality_route": {
    "id": "review_line:line_123",
    "round": 3,
    "limit": 4,
    "source_task_role_id": "role_reviewer",
    "escalation": {
      "reason_code": "coordination.quality_route_ping_pong",
      "reason": "pending quality targets alternate between TaskRoles ...",
      "cycle_request_ids": ["quality_1", "quality_2", "quality_3"],
      "cycle_task_role_ids": ["role_a", "role_b", "role_a"]
    }
  }
}
```

## Task dispatch

Task dispatch is the durable intent to admit prepared WorkUnits. It is owned by
TaskLifecycle authority and does not create Executions directly in the request.

| Method and path | Contract |
| --- | --- |
| `GET /tasks/{id}/dispatch` | Read the current dispatch intent, launch/pause/resume/cancel availability, blockers, and each WorkUnit's derived dispatch state. |
| `POST /tasks/{id}/dispatch/launch` | Record or replay the exact launch intent using `expected_task_version`, `expected_lifecycle_version`, and `idempotency_key`. The response separates admitted intent, admitted Executions, and provider Starts accepted in this request. Repeating the same key replays without creating another Execution. |
| `POST /tasks/{id}/dispatch/pause` | Record pause intent and optional reason. Pause prevents new admissions and provider starts. Unstarted Agent notifications remain queued without spending coordinator turns. Resume rechecks authority. Already admitted work retains its history and budget use. |
| `POST /tasks/{id}/dispatch/resume` | Resume a paused dispatch intent and dispatch currently ready WorkUnits. |
| `POST /tasks/{id}/dispatch/cancel` | Request Task cancellation and record the dispatch receipt. Execution cancellation and observed results remain separate exact records. |
| `POST /tasks/{id}/rework` | Create or replay one correction plus new-review round from an exact request-changes ReviewReport whose subject names the reviewed WorkUnit and version. Supply `correction_role_id`; the next review role comes from the producer role's persisted route. The operation checks current authority, independence, and the per-Task rework budget, then returns the exact units and review subject. A transaction that observes concurrent pause or cancellation returns `409 task_dispatch_paused` or `409 task_dispatch_cancelled`. |
| `GET /tasks/{id}/rework/automation` | Read durable automatic rework intents and their `pending`, `completed`, `blocked`, or `cancelled` state. A paused Task retains a pending intent; after resume the processor revalidates the captured TaskRole configuration, Execution snapshot, membership, exact subject, Actors, and round budget. `reconciled_manual_receipt_id` identifies the exact manual receipt when it fulfilled an automatic intent. |

Worker quota and availability waits apply even when TaskLifecycle is `active`.
The dispatch/preflight projection uses the existing `waiting_dependency` state
and its reason for a future, missing or invalid typed retry deadline on the
newest exact WorkUnit/Actor/profile attempt. A due deadline uses the same-Agent
idempotent follow-up path; it does not admit a fresh root Execution. Thus
`ready` means the Task dispatcher can progress the unit, including a due
same-Agent renewal; manual root Execution creation remains retired. For a
historical missing/invalid deadline or externally restored quota, an authorized
Project owner/admin can use the exact availability-retry operation below. The
ordinary follow-up operation keeps its strict native-session semantics. Typed
availability failures do not enqueue generic coordinator turns. See
[harness availability waits](concepts/orchestration.md#harness-quota-and-availability-waits).

While dispatch is `running`, a current `prepare_and_execute` authorization
with repository-write and integration grants also permits deterministic local
integration of exact completed plan, quality, and rework results. V189 records
the exact source, WorkUnit version, completed Execution, authorization and
idempotency key alongside integration admission. A compatible V188 plan binding
preserves the original plan. Pause, revocation, stale authority, and terminal
integration failures prevent a fresh automatic attempt. This operation updates
the local Task integration workspace; publication and final Task merge retain
their separate authority.

Coordination overview blockers include `integration.pending`,
`integration.running`, `integration.conflict`, `integration.failed`, and
`integration.rejected`, plus `coordination.orchestrator_failure` for an
unresolved failed coordinator wake. Their messages identify the durable cause.
Dispatch intent alone does not establish an active Agent Execution.

Automatic rework is created only from a newly recorded exact `request_changes`
ReviewReport produced under an unchanged admitted role configuration. Replay and
concurrent consumers share one policy/report/subject key and the atomic rework
receipt. A missing Actor, ambiguous destination, revoked authority, or exhausted
budget becomes a durable blocker with a reason. Changing a role from manual to
automatic does not process earlier reports. The endpoint is read-only and is
available to Project readers; changes to capabilities and routing remain
Project owner/admin operations.

`GET /tasks/{id}/review-lines` returns each stable review-line ID, its current
WorkUnit result, latest exact report and manifest, and immutable revision
history. A Gate review policy may bind `review.review_line_id`; each evaluation
records that line's exact revision as an immutable input. A later correction
advances the line and makes the earlier evaluation ineligible for a consumer.

A WorkUnit state in the preflight response is one of `ready`, `running`,
`waiting_dependency`, `waiting_human`, `awaiting_acceptance`,
`awaiting_review_approval`, `awaiting_review_checkpoint`, `awaiting_integration`, `unassigned`, `blocked`,
`completed`, or `cancelled`.
An open WorkUnit with a completed result is `awaiting_acceptance` and receives
no automatic retry. A Human-assigned WorkUnit is `waiting_human` and creates no
synthetic Execution. A consumer waiting for a declared plan boundary is
`awaiting_review_checkpoint`; its reason names the checkpoint, repository and
integrated head. The coordination overview exposes the same cause as
`review.checkpoint.pending`. Its workspace preparation and Execution admission
wait for that exact boundary's current passing review. Reviewer WorkUnits and
members still producing the boundary can run without waiting on their own pass.
Provider Start rechecks the boundary after admission.

## Executions and HarnessSessions

| Method and path | Contract |
| --- | --- |
| `GET /tasks/{id}/executions` | List exact historical Task Executions, including `repository_results` with each selected `repo_id`, `workspace_id`, `before_sha`, `after_sha`, and `snapshot_digest`. |
| `POST /tasks/{id}/executions` | Retired. Returns `410 Gone` with code `execution.manual_launch_retired`; use Task dispatch and prepared WorkUnits. |
| `POST /tasks/{task_id}/executions/{execution_id}/recovery` | Explicitly select one cancelled exact crash-recovery, Agent-timeout, or graceful-shutdown Execution for a fresh child attempt. Supply its exact `work_unit_id`, expected Task, TaskLifecycle, and WorkUnit versions, and an `idempotency_key`; an optional `context` is included in the request identity. The selected Execution's Agent must still be the WorkUnit's current assignee and active role member. The requesting Human must be authorized to mutate the Task and is recorded in the decision receipt. A same-key retry returns the exact admitted child without dispatching it again. Selecting one candidate from an ambiguous aggregate block resolves that block and admits the child in one transaction; remaining WorkUnits keep their own pending Execution history and can be selected afterward. This human selection may explicitly override an Auto candidate when the operator chooses a fresh attempt; dispatcher Auto recovery itself resumes only the parent's exact reusable HarnessSession. |
| `GET /executions/{id}` | Read one exact Execution, including its Actor, role, WorkUnit, HarnessSession reference, frozen execution configuration, scalar workspace identity, and `repository_results` for each exact repository result. |
| `POST /executions/{id}/follow-up` | Create a child from the exact parent Execution. `idempotency_key`, `message`, and `agent_id` are required. Repeating the same key and request replays the exact child; reusing the key with different request content conflicts. A new authorized follow-up uses a new key. A same-Agent continuation can reuse only the exact compatible HarnessSession; it never substitutes a current role member or latest Execution. An explicitly selected different Agent profile under the same harness starts a fresh session and preserves the exact parent prompt, WorkUnit, Actor, repository scope and current admission checks. An unchanged profile still requires its explicit session to be resumable; a model override alone does not discard it. |
| `GET /executions/{id}/availability-retry` | Read server-derived `is_current_failure`, `can_retry_now`, `reason`, saved `retry_at`, exact WorkUnit/version, Task version and lifecycle version. Historical/superseded sources offer no action; unknown session identity, revoked/paused authority and uncertain Starts stay fenced. |
| `POST /executions/{id}/availability-retry` | A current Project owner/admin who owns the Agent account (or a current global admin) requests one exact attempt, even before a saved wait expires. Supply `expected_task_version`, `expected_lifecycle_version`, `expected_work_unit_version`, and `idempotency_key`. An immutable Human intent precedes normal child admission, and the exact follow-up receipt binds a server-only `availability_probe` Start flag. Same-key/same-request replays the child without another Start; changed payloads or stale scopes conflict. A matching pending session with no native ID starts fresh; usable native continuity is reused. Quota rejection restores normal waiting. No counters, roles, scopes, verdicts or old records are reset. This action is for Agent WorkUnits; workspace-free coordinator wakes use the separate Task-level availability-retry operation above. |
| `POST /executions/{id}/cancel` | Cancel the exact Execution. |
| `GET /executions/{id}/logs`, `GET /executions/{id}/hook-logs` | Read the exact Execution's persisted log output and hook logs. OpenCode can emit a system entry on the `heartbeat` stream with payload `type=opencode_process_heartbeat` and integer `quiet_seconds`. This indicates process liveness only. See [Quiet executions](concepts/executions.md#quiet-executions). |
| `GET /executions/{id}/usage`, `GET /tasks/{id}/usage` | Read Execution or aggregate Task usage. |
| `GET /workspaces/{id}/diff` | Read an exact Workspace diff. |

When the WorkUnit selects the primary repository, scalar `workspace_id`,
`before_sha`, and `after_sha` retain their legacy meaning. A WorkUnit that does
not select the primary leaves those scalar fields unset; its `repository_results`
still expose every selected result. A single-repository WorkUnit returns one
repository result and preserves its scalar response.

The public Execution projection identifies the participant through `actor_ref`;
it does not expose a purpose classification or the legacy AgentSession identity.
A Human Execution has no HarnessSession. Historical purpose values remain
migration evidence only. Unsupported harness capabilities fail closed.

## Review, ValidationRun, Evidence, and Artifact

Formal Review is an Execution admitted under a TaskRole whose immutable
admission snapshot contains `formal_review`, with its exact ReviewReport
Artifact output. Role names do not grant this capability. The legacy Review
table does not authorize a decision or satisfy a Gate.

| Method and path | Contract |
| --- | --- |
| `POST /tasks/{id}/review-executions` | Start a Human Review Execution with `{ "task_role_id": "...", "workspace_id": "..." }`. The exact role must currently grant `formal_review` and contain the caller as an active member. `workspace_id`, when supplied, must name the exact Ready Workspace to review; `null` starts a Workspace-free review and never selects a Task Workspace implicitly. |
| `GET /tasks/{id}/review-executions` | List exact Executions admitted with `formal_review`, their per-repository results, and ReviewReport Artifact outputs. |
| `GET /review-executions/{id}` | Read one exact formal Review Execution, its per-repository results, and report. |
| `POST /review-executions/{id}` | Submit a ReviewReport to that exact reviewer Execution. Optional `reviewed_work_unit_id` and `reviewed_work_unit_version` pin the exact WorkUnit subject; both must be supplied together. |
| `GET /work-units/{id}` and WorkUnit list responses | Include `review_range` for checkpoint reviewers, with the exact checkpoint, immutable range, digest, and frozen input finding IDs. |
| `GET /tasks/{id}/validation-runs`, `GET /validation-runs/{id}` | List or read exact ValidationRuns. Each response includes `repo_id` resolved from its exact Workspace. |
| `GET /evidence/{id}` | Read exact Evidence and its producer ValidationRun identity. |
| `GET /tasks/{task_id}/artifacts`, `POST /tasks/{task_id}/artifacts` | List or create generic Artifacts with exact provenance. |
| `GET /artifacts/{id}` | Read one exact Artifact. |
| `GET /tasks/{task_id}/review-lines` | Read stable review lines, current exact results, and immutable revision history. |

### Validation catalog, check requests, and human decisions

Validation definitions are immutable Project catalog versions. A check request may come from an authorized coordinator turn or the after-integration hook; REST does not expose an arbitrary command enqueue. Catalog commands are run by the core `ValidationCheckRunner` against the exact accepted WorkUnit result or Task integration subject. Optional baselines create immutable comparisons. All lists return `{items, next_cursor}` with opaque keyset cursors and `limit` from 1 to 100.

| Method and path | Contract |
| --- | --- |
| `GET /projects/{id}/validation-checks` | Project members list catalog versions; optional `repo_id` and `state` (`active` or `retired`) filters. |
| `POST /projects/{id}/validation-checks` | Project owner/admin publishes a version using repo_id?, check_key, command, timeout_seconds, and idempotency_key. A new version retires the old active version. Existing envelope pins remain tied to their definition digest. |
| `POST /validation-checks/{id}/retire` | Owner/admin retires a check with {expected_state:"active"}. |
| `GET /tasks/{id}/validation-check-requests` | Read the Task's queued and terminal runner requests; optional state filter. |
| `GET /tasks/{id}/validation-comparisons` | Read immutable baseline classifications: regression, pre_existing_failure, fixed, both_pass, or inconclusive. |
| `GET /tasks/{id}/coordination/availability-retry` | Read a nullable `CoordinatorAvailabilityRetryResponse` for the latest exact workspace-free coordinator quota failure: source Execution/wake, Task/lifecycle/wake/authorization versions, saved retry time, permission and reason. No provider work. |
| `POST /tasks/{id}/coordination/availability-retry` | Current owner/admin with Agent-account authority supplies `RetryCoordinatorAvailabilityRequest` (source Execution/wake, all expected versions, idempotency key). Returns 204 after one immutable Human intent queues the exact next normal wake attempt. Cached usage may be bypassed once only by that intent; TaskRole, scope, profile, capacity, budget, lease and provider-Start checks remain. Same-key replay creates no second attempt; uncertain Starts and stale or revoked authority stay fenced. |
| `GET /tasks/{id}/human-decisions` | Read structured Human decisions, evidence links, recommendation, state, and version. |
| `GET /tasks/{id}/human-decisions/{decision_id}` | Read one exact Task decision. List and detail include `capture_finding_id` and `capture_instructions` on eligible development evidence decisions. Saved permits include `development_capture_scope` and, once issued, `capture_execution_id`. |
| `POST /tasks/{id}/human-decisions/{decision_id}/capture-preflight` | Owner/admin only, no body. Check local development readiness for the exact open decision. Returns `status` (`not_configured`, `unavailable`, `access_missing`, `fixture_missing`, `both_missing` or `ready`). Only ready responses include a non-null `scope` and `preparation_digest`. No permission, work or provider request is created. |
| `POST /tasks/{id}/human-decisions/{decision_id}/answer` | Answer one stored option with expected_version, option_id, optional note, and idempotency_key. Only a Project owner/admin can explicitly include `capture_finding_id`, `capture_preparation_digest` and the exact verified `development_capture_scope` (1–2048 UTF-8 bytes, no secrets) with `correct` for a single eligible evidence finding. Missing fields or stale provenance reject the entire answer. Saved decisions expose `capture_title`, optional `capture_work_unit_id` and `capture_status`. Issuance alone is never evidence. States cover pending, collecting, collected, declined, uncertain, unverified, not_issued, changed, unavailable, access_missing, fixture_missing, both_missing, fixed and closed. See [development capture](concepts/review-and-validation.md#one-time-development-evidence). The authenticated Human is the answerer. Options with authority_effect=scope or authority require Project owner/admin authority. |

Equivalent unanswered commit-range review questions can be closed as `superseded`
by deterministic reconciliation. The original question, report binding, options
and any existing correction work are preserved. An immutable V196 receipt and
`task.human_decision_closed` event name the exact replacement decision/request;
the event includes `supersession_id`, `replacement_decision_id`,
`replacement_request_id` and `authorization_version`. This is not a Human answer,
a waiver or a preparation turn. V202 also permits an already-answered exact
replacement with its own bound continuation; it never copies the answer. An
older Task version may be superseded while the replacement pins today's Task
and all current authorization/scope checks still match. Changed
scope/options/findings remain distinct.

ValidationRunResponse includes `repo_id` resolved from the exact Workspace, `run_origin` (legacy_command|coordinator_request|after_integration|baseline), `definition_digest`, `catalog_check_id`, and `check_request_id`. A requested catalog check binds `(repo_id, check_key)` to that repository's exact Workspace, commit, and snapshot. Coordination request responses include exact nullable source_subject_kind/id/digest and resumes_request_id fields.

A terminal run in failed, error, or stale state, or a baseline comparison in regression or inconclusive state, can create an exact validation_findings coordinator request. The coordinator may choose correct, recheck, or human. A recheck stays on the pinned check and subject. Passing checks and non-regression comparisons do not wake the coordinator. Answering a resumable decision creates at most one resume request for its original authorization; Project Copilot never answers Human decisions. Its `task.coordination_requested` event addresses the `task_coordination_request` entity, so normal coordinator admission can dispatch it. Recovery appends one canonical event for an exact pending resume whose historical event incorrectly addressed `human_decision_request`; the original event, saved answer, request, authorization and turn count are preserved. Paused, cancelled, revoked and stale coordination is not resumed by this repair, and normal admission checks remain authoritative.

Gate policy schema_version 2 adds required_checks entries with check_key, definition_digest, and required_outcome=passed. POST /tasks/{id}/gates and PUT /gates/{id}/policy accept the schema-2 policy. A required check is resolved for the exact Gate candidate and pinned definition; a latest or mismatched run cannot satisfy it. Schema 1 behavior is unchanged and does not accept required_checks.

### Fallback, micro-fix, and coordinator replan receipts

All phase-3 reads require Task visibility and return {items, next_cursor} with opaque keyset cursors and limit from 1 to 100. Fallback receipts are newest first; micro-fixes and replans use Task-local ordinal order.

| Method and path | Contract |
| --- | --- |
| `GET /tasks/{id}/fallback-receipts` | Read exact Agent substitutions or blocked fallback outcomes, with the route reason, chain index, cost class, and authorization digests. |
| `GET /tasks/{id}/micro-fixes` | Read correction receipts, declared findings and paths, diff bounds, outcome, and formal reviewer evidence. |
| `GET /tasks/{id}/coordinator-replans` | Read deterministic classifications and facts, state, and any linked Human decision. |

Read-only MCP mirrors are forge_list_task_fallback_receipts, forge_list_task_micro_fixes, and forge_list_task_coordinator_replans. Decision answers remain Human REST operations.

### PR feedback, rework, and external actions

Task lists below return {items, next_cursor} with opaque keyset cursors and limit from 1 to 100. Reads require Task visibility. Feedback bodies are available only through the Task read; SSE projections contain no provider-authored text.

| Method and path | Contract |
| --- | --- |
| `GET /tasks/{id}/pr-feedback` | Read feedback across the Task's PR admissions, including trust class, head state, disposition, scope classification, Human decision, and follow-up Task references. |
| `GET /tasks/{id}/pr-rework` | Read same-PR rework supersessions, state, PR identity, head, and convergence decision reference. |
| `GET /tasks/{id}/pr-actions` | Read durable external PR actions; optional state filters the list. Responses expose identifiers, digests, authorization/state, and version, not provider result bodies or secrets. |
| `POST /tasks/{id}/pr-actions/{action_id}/approve` | Project owner/admin approves a proposed action with expected_version, optional note, and idempotency_key. |
| `POST /tasks/{id}/pr-actions/{action_id}/reject` | Project owner/admin rejects a proposed action with expected_version, optional note, and idempotency_key. Stale versions return pr_action.version_conflict. |
| `GET /repos/{id}/pr-feedback-policy` | Read {policy, updated_at}; owner/admin only. |
| `PUT /repos/{id}/pr-feedback-policy` | Replace the versioned policy with {expected_updated_at?, policy}; owner/admin only. The timestamp is compared atomically. Policy changes do not widen an existing remote PR admission. |

The policy schema is version 1. Its defaults are ingest=false, trusted_author_associations=[OWNER,MEMBER,COLLABORATOR], trusted_logins=[], max_items_per_poll=50, push_corrections=human_approval, and post_summary=off. Project owners/admins may select automatic push corrections or summary comments in repository policy. The active policy is frozen into a remote PR admission. Feedback is untrusted external data; only trusted items on the current PR head enter coordinator context. A coordinator can extend the authorized Task in the same PR, propose a follow-up Task for separate scope, ask for a Human decision, or dismiss an item. Forge records the decision and normal Task/review/Gate path; it has no merge action.

Connect GitHub with `POST /providers` using the `provider`, `label`, and `credential` request fields. The secret is accepted for connection and is never returned. `GET /providers?purpose=scm` lists SCM handles; the ordinary provider list excludes them. Set `pr_provider_config.credential_id` when creating `POST /projects/{id}/repos` or updating `PATCH /repos/{id}`. Both Project administration and credential ownership are checked. Responses expose `has_credential`, `credential_handle_id`, and `credential_label`, never the secret. The retired `token` and `token_secret_ref` PR configuration fields return `repo.pr_provider_token_retired`.

The REST and MCP error codes include credential.invalid, credential.purpose_invalid, credential.owner_not_authorized, repo.pr_provider_forbidden, repo.pr_provider_credential_invalid, repo.pr_provider_token_retired, pr_feedback.policy_invalid, pr_feedback.policy_forbidden, pr_rework.not_authorized, pr_action.not_authorized, pr_action.version_conflict, review_correction_prerequisite_pending, and review_correction_owner_active. PR feedback, actions, and rework records identify both `repo_id` and the exact `admission_id`. A pending same-repository range correction or stale preprepared correction Workspace returns `409 review_correction_prerequisite_pending`; a concurrent duplicate active correction link returns `409 review_correction_owner_active`. See the [PR feedback loop](concepts/pr-feedback-loop.md) for the lifecycle and policy boundaries.

## WorkUnits and generic collaboration

List and individual WorkUnit responses include `retired_by_review: true`
only for a system cancellation at the returned version with reason
`review_findings_already_fixed`. It is otherwise omitted. The status stays
`cancelled`. The cancellation event identifies the integrated commit,
repository, authorization version and the resolving report for each finding.
A cancellation alone grants no review, integration or Gate credit.


| Method and path | Contract |
| --- | --- |
| `GET /tasks/{task_id}/work-units`, `POST /tasks/{task_id}/work-units` | List or create Task-scoped WorkUnits. The list includes ordered `dependencies` and newest-first `completed_execution_ids` for the current revision (the producing revision immediately before completion for completed work). The list also includes `progress_kind` for grouping by durable records. In priority order, review subjects or ranges are `review`, integration recovery units are `recovery`, correction links or rework receipts are `correction`, remaining materialization members are `planned` and unclassified work is `other`. This field is omitted on single-item responses. These read projections grant no execution or integration authority. Creation accepts `repository_ids` as a subset of the Task's primary/affected repositories; omission or an empty list means all writable Task repositories. Context repositories cannot be selected. It also accepts optional `execution_instructions` passed to the assigned harness instead of the generic Task/WorkUnit prompt, exact `artifact_inputs` IDs to pin on every Execution, and `review_approval: { gate_id, review_line_id }` to require a current satisfied review Gate before admission. |
| `GET /work-units/{id}`, `PATCH /work-units/{id}` | Read or update an exact WorkUnit. A formal `review_subject` includes `repository_results`, one exact row for each repo in the reviewed result. |
| `GET /work-units/{id}/artifact-package` | Read the WorkUnit's exact immutable Artifact input bindings and result manifests, including producer Executions and digests. |
| `POST /work-units/{id}/allocation`, `POST /work-units/{id}/status` | Allocate a WorkUnit or request its target state transition. |
| `GET /work-units/{id}/dependencies`, `POST /work-units/{id}/dependencies/{prerequisite_id}`, `DELETE /work-units/{id}/dependencies/{prerequisite_id}` | Read or update exact WorkUnit dependencies. |
| `GET /work-units/{id}/readiness` | Read deterministic WorkUnit readiness, including `awaiting_acceptance` and `awaiting_review_approval`. |
| `POST /work-units/{id}/workspace` | Prepare or rebuild the exact WorkUnit workspace group before launch, with one Workspace per writable repository and pinned read-only Workspaces for selected context repos. |
| `POST /work-units/{id}/integrations` | Integrate an explicitly scoped WorkUnit under the existing integration lock. The response retains its primary-repository scalar fields and adds ordered `repositories` results. A partial result preserves successful repositories; retry the same completed Execution with the same idempotency key to continue pending repositories. `GET` WorkUnit responses expose all child integration records after a timeout or partial result. |
| `GET /tasks/{task_id}/messages`, `POST /tasks/{task_id}/messages`, `GET /messages/{id}` | Create or read generic collaboration Messages. |
| `GET /tasks/{task_id}/handoffs`, `POST /tasks/{task_id}/handoffs`, `GET /handoffs/{id}`, `POST /handoffs/{id}/status` | Create, read, or update generic Handoffs. |
| `GET /tasks/{task_id}/proposals`, `POST /tasks/{task_id}/proposals`, `GET /proposals/{id}`, `POST /proposals/{id}/withdraw` | Create or read generic Proposals. |
| `GET /tasks/{task_id}/collaboration/decisions`, `POST /tasks/{task_id}/collaboration/decisions`, `GET /decisions/{id}` | Record or read a Decision with exact Proposal provenance. |

These are generic domain records. They do not recreate Agent Chat, Charter,
AgentAction, the historical Project readiness workflow, or Main/Project Agent
workflows. WorkUnit readiness is a current deterministic projection.
Execution admission that reaches a formal repository review without its exact
ready WorkspaceGroup returns `409 work_unit_review_group_unavailable`.

## Agents, providers, credentials, and daemon transport

| Method and path | Contract |
| --- | --- |
| `GET /agents`, `POST /agents`, `GET /agents/{id}`, `PATCH /agents/{id}`, `DELETE /agents/{id}` | Inspect or manage external harness Agent identities. |
| `POST /agents/{id}/pause`, `POST /agents/{id}/resume`, `GET /agents/{id}/availability`, `GET /agents/{id}/usage`, `GET /agents/{id}/discovered-options` | Manage or inspect current Agent/provider capability. There is no manual usage-refresh writer. |
| `GET /agents/{id}/profiles`, `POST /agents/{id}/profiles/{profile_id}/select` | Inspect/select supported external Harness profiles. Native/embedded runtime profiles are hidden and cannot be selected. |
| `GET /providers/catalog`, `GET /providers`, `POST /providers`, `PATCH /providers/{id}`, `DELETE /providers/{id}`, `POST /providers/{id}/test`, `GET /providers/{id}/usage` | Inspect or manage provider configuration and usage. |
| `POST /provider-authorizations`, `GET /provider-authorizations/{id}`, `POST /provider-authorizations/{id}/cancel` | Manage provider authorization. Secret values are not returned. |
| `GET /executor-types`, `GET /executor-types/{type_name}/discovered-options`, `GET /clis` | Inspect supported executor/provider capabilities. |
| `GET /daemons`, `POST /daemons/register`, `GET /daemons/{id}`, `GET /daemons/{id}/connect`, `POST /daemons/{id}/report` | Register and communicate with daemon harness hosts. |

Daemon registration requires an existing authenticated account. The embedded
machine identity is reserved for server startup or an explicit administrator
registration. `visibility = global` affects record visibility only; it does not
grant execution. An Agent can use a daemon with a verified owner only when both
belong to the same account. Orphaned historical daemons remain stored but are
ineligible to ordinary accounts. Agent availability and discovered options
apply the same account and authenticated-capability checks as dispatch.
Selecting a profile with a fixed daemon applies that check before the profile
becomes active.
Discovered model options run on the account's authorized online daemon, where
the harness CLI and provider configuration live. A missing or older daemon can
return a warning and an empty catalog; callers may enter a model ID directly.
Catalog entries are suggestions, not proof that the account or provider grants
access to a model. The harness validates access when it starts an Execution.
Adapters use the installed harness's model-list command where one is available;
Forge does not keep fallback lists of model IDs. Claude Code currently has no
supported non-interactive model-list command, so its catalog is empty with a
warning and callers can enter an alias or full model ID. Refreshing model
options re-queries the daemon; the daemon must be running the updated CLI for
the new version's catalog to appear.
Claude Code's optional Router mode uses the system-installed `ccr` executable.
`claude_code_router_profile` selects a profile in profile-based Router CLIs;
omitting it uses the legacy `ccr code` pass-through.
OpenCode v2 stores provider credentials in its SQLite data store; daemon
detection checks for an active provider credential in read-only mode and never
loads or returns the credential value.

Credential and provider infrastructure remains usable after PR10. It does not
restore Forge-owned cognition or native runtime dispatch.

Agent roster and availability responses expose `active_execution_count`. It
counts only `running` Execution rows whose immutable Actor is that exact Agent;
TaskLifecycle state and TaskRole membership do not imply running work.

## Authentication, settings, operations, and notifications

| Method and path | Contract |
| --- | --- |
| `POST /auth/register`, `POST /auth/login`, `POST /auth/refresh`, `POST /auth/logout`, `GET /auth/me`, `PATCH /auth/me` | Account authentication and profile. JWT verification resolves the durable user and current `is_admin`; deleted users are rejected and degraded administrators lose authority without waiting for expiry. Refresh resolves the same current user. |
| `GET /auth/tokens`, `POST /auth/tokens`, `DELETE /auth/tokens/{id}` | Manage personal access tokens. |
| `POST /events/ticket` | Issue a 30-second, single-use SSE ticket for the authenticated user. |
| `GET /users/search` | Search users available for Project membership. |
| `GET /admin/users`, `PATCH /admin/users/{id}`, `DELETE /admin/users/{id}`, `GET /admin/settings`, `PUT /admin/settings/{key}`, `DELETE /admin/settings/{key}` | Administrative account/settings operations. Last-admin demotion/deletion returns `409 last_admin` inside the write transaction. Deleting an account that is the canonical owner of a Project transfers ownership to another current owner in the same transaction, or returns `409 last_project_owner`. |
| `GET /settings`, `PUT /settings` | Read or update supported server settings. |
| `GET /config/mcp`, `POST /config/mcp` | Read or update MCP connection configuration. `scope=project` requires a non-empty `project_id` and Project admin; `user`/`local` scope requires a server administrator. Claude Code uses `.mcp.json` for project, and `~/.claude.json` under `projects[<canonical path>].mcpServers` for local or top-level `mcpServers` for user; local requires `project_id` so the canonical key is explicit. Returned URLs redact credential-like query parameters and userinfo; a legacy tokenized URL is reported as not installed. Configuration paths stay inside the selected Project/repo, cwd, or home root; symlinks in intermediate directories or the final file are rejected. |
| `GET /operations/status`, `POST /operations/refresh` | Read or refresh operational health. Blocked Tasks carry TaskLifecycle state/version and an exact transition ID when a current receipt exists. Retry pressure lists exact immutable retry receipts and source/receipt DomainEvent IDs; it does not count legacy transition-log rows or read Task status. Active Executions expose only their exact `harness_session_id`. |
| `GET /notifications`, `GET /notifications/unread-count`, `POST /notifications/mark-all-read`, `PATCH /notifications/{id}/read`, `DELETE /notifications/{id}` | Read and manage notifications for visible Projects. Unscoped lists/counts and mark-all-read operate only on the caller's visible Project set; an explicit invisible Project or another user's notification returns `404`. |
| `GET /fs/list`, `GET /fs/branches` | Inspect supported local filesystem paths and branches. |
| `POST /tasks/{id}/terminals`, `GET /tasks/{id}/terminals`, `GET /tasks/{id}/terminals/availability`, `GET /terminals/{id}`, `POST /terminals/{id}/attach-token`, `POST /terminals/{id}/resize`, `POST /terminals/{id}/terminate`, `GET /terminals/{id}/ws` | Manage a terminal bound to a Task workspace and its exact active lease. Attach tokens are short-lived and single-use. The WebSocket rechecks current Project write authority on attach and every five seconds; membership removal or account deletion closes access. |
| `GET /tasks/{id}/external-links`, `POST /tasks/{id}/external-links`, `DELETE /tasks/{id}/external-links/{link_id}` | Manage generic external Task links. |

OAuth endpoints for MCP clients are `/oauth/register`, `/oauth/authorize`,
`/oauth/token`, the `.well-known` metadata routes, and the authenticated
`/oauth/authorize/context` and `/oauth/authorize/approve` routes.

## Historical Release snapshots

`GET /projects/{id}/releases/{release_id}` and
`GET /projects/{id}/milestones/{milestone_id}/releases` read stored immutable
ProjectRelease snapshots and pinned references. They do not recompute
readiness, create or mutate a Release, or authorize current Gate or Task work.
These are `HISTORICAL_READ_ONLY` and use the normal Project owner/member
visibility rule, including public ownerless system Projects. The reader uses
`project_release` plus self-contained `project_release_history_*` snapshots,
shared media assets, and tombstones; it does not query Project OS tables or
recompute a snapshot.

## Server-Sent Events

`GET /events` emits a bounded public projection. Durable `DomainEvent` records
are the ledger; EventBus notifications only wake the projector. Internal
`ForgeEvent`/`EventContext` variants are never serialized wholesale.

Public durable event types are:

- `task.lifecycle_changed` with exact lifecycle states, versions, cause, and
  optional exact GateEvaluation reference;
- `gate.created`, `gate.policy_revised`, and `gate.evaluated` with exact Gate,
  policy revision, outcome, and input digest facts;
- `execution.started`, `execution.completed`, `execution.failed`,
  `execution.cancelled`, `execution.repository_results_recorded`, and
  `execution.stalled`. The repository-results event contains only exact repo
  and Workspace IDs, commit SHAs, and snapshot digests;
- `work_unit.repository_integration_changed`,
  `task.repository_merge_batch_changed`, and
  `task.repository_pr_status_changed` expose allowlisted Task, repository,
  revision, batch, integration, admission, and PR metadata IDs, along with the
  relevant repository and batch states and versions, so clients can refresh
  partial progress. PR status events include the provider admission status and
  PR state. An individual event never advances TaskLifecycle;
- `validation_run.started`, `validation_run.completed`, `evidence.created`,
  and `artifact.created`;
- `task.review_policy_updated` and `review.checkpoint_created`,
  `review.checkpoint_state_changed`, `review.range_reported`,
  `review.findings_triaged`, `review.finding_resolved`, and
  `review.coverage_changed`. Payloads contain only allowlisted Task/repository,
  checkpoint/range/report/finding IDs, revisions, states, verdicts, severity
  counts, and disposition counts; clients refetch detailed review data;
- `project.plan_changed` for plan proposals, applies, dependency mutations, and
  batch changes. It contains only a Project ID so clients refetch the authorized
  graph rather than receiving source excerpts or instructions over SSE.
- generic collaboration events `message.created`, `handoff.created`,
  `handoff.status_changed`, `proposal.created`, `proposal.withdrawn`, and
  `decision.recorded`.
- Coordinator verification events: `task.validation_check_requested`, `task.validation_check_completed`, `task.validation_comparison_recorded`, `task.human_decision_requested`, `task.human_decision_answered`, and `task.human_decision_closed`.
- PR feedback events: `task.pr_feedback_ingested` and `task.pr_feedback_triaged`; rework events: `task.pr_rework_superseded`, `task.pr_rework_resumed`, `task.pr_rework_converged`, and `task.pr_followup_proposed`; external action events: `task.pr_action_requested` and `task.pr_action_completed`. Their payloads contain only allowlisted identifiers, digests, heads, kinds, and states.
- Phase-3 events: `task.work_unit_fallback`, `task.micro_fix_bounds_exceeded`, and `task.coordinator_replan_proposed` carry allowlisted receipt and authorization facts. They omit provider text, paths, plan contents, prompts, and free-form reasons.

Runtime hint names include `task.repositories_changed`, emitted after the Task
repository scope transaction commits with payload `{task_id, task_version,
repositories}`; each repository contains `repo_id` and `role` (`primary`,
`affected`, or `context`). Other runtime hint names are `project.created`,
`project.updated`, `project.deleted`,
`project.paused`, `project.resumed`, `project_hook.run_changed`,
`notification.created`, and `operations.status_changed`.
`events.resync_required` asks clients to refetch active queries after an EventBus
gap. Agent Chat, Attention, old workflow transitions, `task.status`, and
legacy Review-row events are not public event types.

SSE requires authentication through either a Bearer header or a single-use
`ticket` issued by `POST /events/ticket`; a JWT/PAT in `?token=` is not accepted.
Both transports resolve current durable user authority. SSE filters Project- and
Task-scoped events through the same read visibility rule as REST. Before deleting a Project, Forge captures
the exact owner and Project member recipients. After teardown it sends a
per-user `project.deleted` invalidation hint to that snapshot. The public payload
contains no recipient list, outsider streams receive no hint, and recipient
authorization does not query the deleted Project. Operations status hints are
limited to administrators; resync hints carry no Project data.

## MCP

Project Copilot harnesses receive a separate short-lived `fgc_` Bearer
credential tied to an exact active Project management run. `GET /projects/{id}/copilot`
reports `supported_executor_types` and the exact
`supported_daemon_id`: harnesses are listed only when their adapter supports
scoped Project management and the Project owner's current authority permits
that harness on the online embedded host. Assignment UI filters to Agents owned
by the Project owner that have no host pin or name that daemon; an unpinned
Agent resolves to the embedded host when the run is admitted. The credential is
accepted only
by MCP and never as a REST credential. Each use rechecks the binding,
current requesting Human, current Agent ownership and expiry. Project scope is
fixed by the authenticated delegation rather than client arguments. The
`GET /api/v1/projects/{id}/copilot/runs/{run_id}/logs` returns the exact run's
redacted harness JSONL trace with opaque sequence paging (`tail`, `limit`) for
Project viewers. It includes reasoning, tool, session, stdout/stderr, output,
and error events and does not expose runtime secrets.
The project-wide Copilot's `tools/list` exposes plan read/propose/apply and
bounded Git-object reads from exact Project repository commits, along with its
scoped WorkUnit tools. Repository tools require a full commit ID, return bounded
UTF-8 blobs of any extension, reject binary data and known credential
paths/content, and exclude symlinks and submodules. They cannot access arbitrary
filesystem paths or network sources. No DAG syntax or file extension is
required; conversation and pseudodag text work without repository access. A
Task-linked Copilot run omits the project-plan and repository-source tools.
Copilot cannot authorize, pause, resume, or revoke a Project batch. Execution
start, WorkUnit completion, lifecycle, Gates, TaskRole configuration, global
administration, and membership changes remain outside its tool set.
An attached Task also removes Project-wide Task listing and fences Task reads
and mutations to that exact Task. The management runner uses only registered
harness adapters that disable native tools and configure the exact Forge MCP
tool allowlist for the run. Remote hosts are not accepted.
WorkUnit mutations are attributed to the Agent, and durable activity events
correlate them with the run and requesting Human. See
[Project Copilot](concepts/project-copilot.md).

MCP accepts the same current-authority Bearer credentials as REST: a PAT, an
access JWT, or a valid OAuth MCP token. Query-string credentials are not
accepted. OAuth access tokens are checked against their issuer, audience, and
`mcp` scope and then against the current user row, so account deletion or
administrator degradation applies immediately. OAuth MCP tokens carry
`token_use=mcp` and are not accepted as general REST access tokens.
`tools/list` is authoritative.

The MCP server advertises only registered tools. The current tool names are:

- Projects: `forge_create_project`, `forge_list_projects`, `forge_get_project`,
  `forge_update_project`, `forge_update_project_hooks`,
  `forge_get_project_plan`, `forge_propose_project_plan`,
  `forge_apply_project_plan`, `forge_list_project_repo_tree`,
  `forge_read_project_repo_file`.
- Tasks and lifecycle: `forge_create_task`, `forge_create_sub_tasks`,
  `forge_list_tasks`, `forge_get_task`, `forge_update_task`,
  `forge_get_task_diff`, `forge_get_task_lifecycle`,
  `forge_list_task_lifecycle_transitions`, `forge_transition_task_lifecycle`,
  `forge_add_task_dependency`, `forge_remove_task_dependency`,
  `forge_list_task_dependencies`. Direct dependency mutations require
  `expected_graph_version` and `idempotency_key` and call the Project DAG
  service. There is no MCP tool for authorizing a Project batch.
- Executions and roles: `forge_list_executions` (including exact per-repository
  results), `forge_get_task_dispatch`,
  `forge_launch_task`, `forge_pause_task`, `forge_resume_task`,
  `forge_cancel_task`, `forge_request_rework`, `forge_follow_up_execution`,
  `forge_list_task_roles`, `forge_create_task_role`, `forge_update_task_role`,
  `forge_add_task_role_member`.
- WorkUnits: `forge_create_work_unit`, `forge_list_work_units`,
  `forge_get_work_unit`, `forge_get_work_unit_artifact_package`,
  `forge_list_task_review_lines`, `forge_update_work_unit`, `forge_allocate_work_unit`,
  `forge_transition_work_unit`, `forge_list_work_unit_dependencies`,
  `forge_add_work_unit_dependency`, `forge_remove_work_unit_dependency`.
  Creation requires a caller-scoped `idempotency_key`; an exact retry returns
  the current WorkUnit from its immutable creation intent, even after later
  updates. Reusing the key with changed request content conflicts. Mutations
  require exact expected versions where applicable and use the same domain
  services as REST.
- Review ranges: `forge_get_review_coverage`, `forge_get_task_review_policy`,
  `forge_set_task_review_policy`, `forge_request_range_review`,
  `forge_list_review_checkpoints`,
  `forge_retry_review_checkpoint`, `forge_attribute_review_commits`,
  `forge_rebaseline_review`, `forge_list_review_findings`, and
  `forge_waive_review_finding`. `forge_update_project` accepts
  `default_review_policy`; `forge_submit_work_unit_review` accepts structured
  findings and resolutions for an exact range WorkUnit. Mutations retain the
  same Human, Project, Task-team and expected-version checks as REST.
- Gates and evidence: `forge_create_task_gate`, `forge_get_gate`,
  `forge_revise_gate_policy`, `forge_evaluate_gate`,
  `forge_get_gate_evaluation`, `forge_list_task_review_executions`,
  `forge_get_review_execution`, `forge_list_validation_runs`,
  `forge_get_validation_run`, `forge_get_evidence`,
  `forge_list_task_artifacts`.
- Verification (read-only): `forge_list_validation_checks`,
  `forge_list_task_validation_check_requests`,
  `forge_list_task_validation_comparisons`, `forge_list_task_human_decisions`,
  `forge_list_task_fallback_receipts`, `forge_list_task_micro_fixes`,
  `forge_list_task_coordinator_replans`,
  `forge_list_task_pr_feedback`, `forge_list_task_pr_actions`,
  `forge_list_task_pr_rework`.
  No MCP tool publishes a catalog version, answers a decision, or enqueues a
  check, and none is in the Project Copilot allowlist.
- Agents and collaboration: `forge_register_agent`, `forge_list_agents`,
  `forge_list_agent_profiles`, `forge_list_task_messages`,
  `forge_list_task_handoffs`, `forge_list_task_proposals`,
  `forge_list_task_decisions`.
- Task coordination: `forge_get_task_coordination`,
  `forge_authorize_task_coordination`, `forge_revoke_task_coordination`,
  `forge_request_task_coordination`, `forge_approve_task_coordination_plan`,
  `forge_materialize_task_coordination_plan`,
  `forge_list_task_quality_requests`, `forge_create_task_quality_request`,
  `forge_resolve_task_quality_request`, `forge_list_task_interventions`,
  `forge_create_task_intervention`. They call the same service and authorization
  boundaries as REST. The Project Copilot delegation exposes only
  `forge_get_task_coordination`, `forge_list_task_interventions`, and
  `forge_create_task_intervention`; the last accepts only an instruction for a
  live Task-scoped run.

`forge_launch_task` requires the Task ID, expected Task and TaskLifecycle
versions, and an idempotency key. It records dispatch intent; the dispatcher
admits prepared Agent WorkUnits. `forge_pause_task`, `forge_resume_task`, and
`forge_cancel_task` use the same version and key contract. `forge_get_task_dispatch`
reads the preflight and per-WorkUnit blockers. The descriptor schemas are
returned by MCP `tools/list` and are implemented in
`crates/mcp-server/src/tools/descriptors.rs`. Retired tool names return MCP
`-32601 method not found`; they are not forwarded to a different tool.

`forge_create_task` accepts a Task title and Markdown description, with
optional parent Task and priority. Task classification and access modes are
not part of the MCP contract. Repository WorkUnit Executions receive write
capability when the Agent meets the current TaskRole and authority checks.

`tools/list` is authoritative for the deployed descriptor set. Tools that
start work require an exact Actor or explicit Agent identity and do not infer a
current member or latest Execution. In user/local mode, Project lists contain
only visible Projects and Task, Execution, Gate, Review, ValidationRun,
Evidence, Artifact, and collaboration tools resolve their exact parent Task
and Project before reading or mutating. Project-scoped connections reject
cross-Project IDs even when the user can access that other Project separately.
Agent lists contain global and caller-owned identities with visibility applied
before pagination; MCP registration binds the new Agent to the authenticated
Human. Only admins may pin an Agent to a daemon, and non-admin Agent projections
omit daemon IDs and redact sensitive configuration values.

An uncertain provider Start returns MCP error `-32029` with data code
`execution_start_uncertain` and the exact `execution_id`. Clients must not
retry that Start automatically because the provider may already have acted.

`forge_update_task` accepts an optional `parent_task_id`; omitting the field
preserves the current parent, while explicit `null` detaches the Task. Both
forms use the same TaskService structural transaction as REST.

## Related references

- [CLI reference](cli.md)
- [Architecture](architecture.md)
- [Architecture V2 migration register](migration/architecture-v2.md)
- [Plan PR12 public-surface ledger](migration/plan-pr12-public-surface-alignment.md)
- [Orchestrated delivery](concepts/delivery-fluency.md)
- [PR feedback loop](concepts/pr-feedback-loop.md)

### Task autonomy and review triage

`GET /api/v1/tasks/{id}/coordination/limits` returns `version`, `max_turns`,
`max_quality_requests`, `max_rework_rounds`, and `max_route_requests`.
`PUT` on the same route accepts `{ expected_version, limits, reason,
idempotency_key }`; `limits.version` must equal `expected_version`. Values must
be integers in 1–1000. A current Project owner/admin is required, including on
replay. Conflicting versions or idempotency payloads return 409. Counters and
history are preserved. These budgets are independent. Raising quality or route
limits can re-admit only quality requests blocked for those exhausted budgets;
raising rework rounds can resume matching blocked rework intents. Raising
`max_turns` does not create a generic RequestTurn or change the TaskCoordination
authorization version. For a batch-scoped Task, the scheduler retries only the
exact `coordination:coordination.budget_exhausted` blocker on its next tick, and
only while the same batch is running and the exact authorization, Task team,
and prerequisites remain current. Paused, revoked, completed, and differently
blocked batch Tasks are not resumed by that turn-budget increase.

Project role configuration adds optional `coordinator_actor` (an active Agent
member of an orchestration-capable role). Coordination overview adds
`review_triage`, the latest 30 immutable coordinator decisions: report ID,
Execution ID, disposition (`correct`, `recheck`, `human`), rationale, instructions,
optional reassessment WorkUnit ID, and timestamp. The SSE events
`task.review_triaged` and `task.autonomy_limits_changed` expose IDs, disposition
and limits; private instructions, rationale and reasons are excluded.

`quality_route.limit` remains the immutable admission-time ceiling on each
request. Extending autonomy changes the current Task/route budget returned by
the limits endpoint, without rewriting that historical snapshot.

Daemon `execution.start` also accepts `availability_probe` (default false).
Only the trusted server may derive true from an exact durable Human availability
intent and its child receipt. No public retry body, ExecutionOverrides, Agent
configuration or model output may supply this flag. The daemon forwards it to
the common executor for one availability attempt; it grants no filesystem,
identity, capability, session-resume or provider-Start authority. Deploy server
and daemon together for manual early retry support.

Daemon `execution.start` adds `review_read_paths` (default empty, omitted when
empty). Forge derives it from the exact Review WorkUnit subject and/or the
Execution's explicit review Workspace; profile settings and prompt text cannot
provide these grants. A daemon accepts nonempty paths only for `formal_review`
and resolves each within its registered filesystem root. OpenCode's separate
`external_directory` gate is limited to those exact roots; edit, shell and MCP
permissions remain denied. Server and daemon must be updated together for this
review capability.

### Range correction recovery semantics

Commit-range ReviewFindings coordinator turns use the schema-3 finding-level
contract. The rejected historical schema-2 range-prompt response can receive one
fresh coordinator request under the same current authorization and exact report
source. The retry relationship is durable; the original failed request, wake,
Execution, and response remain queryable. This is a bounded internal recovery,
uses the normal turn budget, and excludes Project batch origins.

A generic coordinator WorkUnit creation cannot replace a pending typed review
triage. Runtime rejection uses `coordination.output_not_permitted`; a concurrent
source change rejected by the WorkUnit writer maps to the existing version
conflict. Range-correction workspace preparation, local integration, and review
use the normal Task dispatch and WorkUnit contracts. Checkpoint release requires
a current passing integrated range and explicit valid resolutions for blocking
findings; technical completion alone leaves the consumer pending.


Mixed range triage exposes `review_triage[].retained_hold_finding_ids` in the
Task coordination overview. These are explicit hold-use receipts whose prior
Human decision remains valid under the current authority and review policy.
An operational Task version change alone does not invalidate these receipts.
A covered duplicate question transitions to `superseded` with no answer or
resume request. The original decision and unresolved finding remain visible.
Clients must not derive current applicability from historical `keep_open`
answers alone. A retained hold keeps the finding open and does not satisfy
review coverage, a required check or a Gate. Authorized local corrections may
continue independently of Human-routed findings.

`review_triage[].reviewed_repo_id` identifies the exact repository for range
reports (null for result-based reviews). Clients scope mixed-finding progress to
that repository rather than importing unrelated findings from the Task.

## Task UI operation controls (V199–V203)

These authenticated REST operations use current durable membership. They grant
no new MCP worker capability. `Authorization: Bearer` remains the only reusable
credential transport; Project media downloads use the same authenticated client.

| Method | Route after `/api/v1` | Contract |
| --- | --- | --- |
| GET / PUT | `/projects/{id}/autonomy-defaults` | Read/update `TaskAutonomyLimits` for future Tasks. PUT uses `UpdateTaskAutonomyLimitsRequest`, current owner/admin, expected version, bounded reason and stable idempotency key. Existing Tasks are untouched. |
| GET | `/tasks/{id}/coordination/usage` | `TaskAutonomyUsage`: `limits_version`, `coordinator_turns_used`, `rework_rounds_used`, `quality_requests_used`, `most_used_route_requests`. A single SQL snapshot binds consumption to the limit revision. |
| GET | `/tasks/{id}/coordination/requests/{request_id}/saved-effects` | `SavedTriageRecovery`: exact request/Execution, `can_retry`, `applied`, `applying`, reason, current Task/request/limits versions and preserved previous failure. This read has no effects. |
| POST | `/tasks/{id}/coordination/requests/{request_id}/saved-effects` | `RetrySavedTriageRequest`: `expected_task_version`, `expected_request_version`, `expected_limits_version`, `idempotency_key`, `reason`. Returns current `TaskCoordinationRequestResponse`. Owner/admin only, rechecked in `BEGIN IMMEDIATE` even on replay. |
| GET / PUT | `/tasks/{id}/review-context` | Read/append immutable Human evidence context. PUT uses `UpdateReviewContextRequest`: `expected_revision`, `entries`, `idempotency_key`. Current owner/admin required under the write lock. |
| GET | `/tasks/{id}/pr-actions/{action_id}/preview` | `PrActionPreview`: exact action/version/repository, frozen remote repository identity, kind, expected/subject SHAs, content and SHA-256. Comment content must match its pinned anti-loop body digest; push content is the exact local base..head diff, capped at 1 MiB. No provider or credential operation occurs. |
| GET | `/tasks/{id}/retry-exhaustions` | Pending `RetryExhaustionResponse[]`: exact receipt/failure, Task version, required action/policy/digest and existing exact Proposal/Decision identifiers when present. Empty unless blocked by retry exhaustion. |
| POST | `/tasks/{id}/retry-exhaustions/{receipt_id}/apply` | `ApplyRetryOverrideRequest { decision_id }`. The existing TaskFailureRetryService validates the exact exhaustion, policy-bound approved Decision, version and event order. The current owner/admin caller must be a Human author of that Decision in the same write transaction. Returns `{task_id, exhaustion_receipt_id, decision_id}` after normal lifecycle recovery. |

Project defaults start at `{version:1,max_turns:768,max_quality_requests:128,
max_rework_rounds:128,max_route_requests:32}`; every limit is bounded to 1–1000.
Task limits retain their existing route and request schema. No migration changes
installed Task limits or consumed counters. The most-used-route counter is a
maximum across quality chains, not a global sum.

Range ReviewFindings schema 3 accepts two additional per-finding dispositions.
For `wait_for_evidence` and `wait_for_design`, `instructions` is the required
resume condition (1–1024 UTF-8 bytes) and `rationale` explains the gap.
They are range-only. A wait is valid at any severity. `defer` remains
restricted to P2/P3. A wait cannot be used to poll via `request_range_review`.
The aggregate action prioritizes Human decisions, corrections and rechecks
before design and evidence waits, then backlog. Consult individual findings
for mixed reports. REST and MCP finding lists expose the latest disposition
and `resume_when` for open waits (absent or null otherwise). The existing
`review.findings_triaged` event adds counts for both dispositions. No
review resolution, authority, correction link or decision is implied.

The REST and MCP checkpoint reason `evidence_search` identifies an independent
read-only search of available recordings on a covered head. Automatic review
and current prepare-and-execute authority with findings triage, a permitted
Agent reviewer, running dispatch and available budgets are required. The
scheduler groups evidence waits on the latest reviewed head. A frozen search
consumes one ordinary checkpoint and prevents further automatic searches for
those same finding IDs across subsequent reports. The source must still be
current at activation. A design wait alone never starts a search. The
coordinator sees the same pinned repository context as the reviewer and can
route a specific permission gap to the owner. Proof, decisions, holds and
external access remain subject to their existing rules.

An explicit Human checkpoint request can revisit an already covered head
when the latest reviewed report at that head has an open design or evidence
wait under the current policy and authorization. A new review-context
revision must supply new text or source material applicable to this repository.
Changing only titles, deleting entries or updating another repository does
not qualify. Forge pins that revision at activation and rechecks the full
range from the Task base with the regular reviewer, budget and admission checks.
A context save alone schedules nothing. The automatic scheduler and
coordinator cannot poll covered heads using this exception.

Saved effect recovery accepts completed exact schema-3 range ReviewFindings
output or schema-2 range HumanDecisionResume output with no additional outputs
and a currently applicable report/authorization. V203 admits the latter after
`review_correction_owner_active`; the saved answer, exact resume binding and
report must match. It appends only unowned, unresolved corrections, preserving
existing technical correction owners, and includes the Human note in new scope.
It grants no external-action permission. V200 records the original failure, response, digest,
Execution and versions before the request moves from `failed` to `running` for
its normal transactional effect application. Success becomes `triaged`;
a new application error remains a recorded failure. The original Execution
summary never changes. It creates no Execution/provider Start, refunds no turn,
and does not answer Human questions. Project batch requests are excluded.
Stable retries reuse the same receipt and normal effect writer. Current
ownership is checked before idempotent replay. Changed source/versions/limits
return a typed conflict (`coordination.effect_retry_stale`); new exhausted
range-round application uses `coordination.rework_budget_exhausted` (HTTP 429).
The single known historical old code/message is recognized only for this
explicit operation, never as a general invalid-plan alias.

Each `ReviewContextEntry` contains `title` (1–200 bytes), nullable `repo_id`,
nullable `media_asset_id`, and nonempty `content`. Up to 16 entries / 64 KiB of
serialized entries are accepted. Repositories must be in the Task's current
scope; media must belong to its Project and be available with a stored checksum.
`ReviewContextResponse` includes `task_id`, `revision`, `digest`, `entries`,
`media_checksums`, nullable `created_by` and `created_at`. Revision zero means no
saved context. Content digests cover compact entries JSON, a newline and the
sorted compact source-checksum map. An empty initial response uses SHA-256 of
`[]`. Revision and idempotency conflicts return 409; invalid input returns 400;
unauthorized writes return 403 after normal hidden-resource checks.

The range-activation transaction pins its current immutable context revision
through `review_work_unit_context`; no prior reviewer receives later context.
The existing provider context renderer includes only entries applicable to the
reviewed repository, along with full-snapshot digest/provenance. Human text is
untrusted input, not an Artifact/ReviewReport/validation/verdict. Media source
references and checksums identify origin; a Human-selected excerpt is not a
server-verified ZIP extraction. Saved excerpts have their own durable history
and are not retracted by a later source-media disposition.

The UI uses existing versioned Project PATCH/Task PUT review-policy routes and
`POST /tasks/{id}/review-checkpoints/{checkpoint_id}/retry`, with
`expected_version` for that exact checkpoint. Existing question supersession,
WorkUnit allocation/create/cancel/prepare/complete/integrate, Proposal/Decision
and PR approval APIs retain their current authority. Grouping duplicate question
cards in the UI is presentation only and does not propagate an answer.

### Human correction continuation after a checkpoint budget increase

V208 preserves an exact recorded Human `correct` answer when the current Task
policy differs from the report policy only by a strictly larger
`max_checkpoints_per_repo`. Every other policy field must match, as must the
current authorization, team, envelope, Task version, repository set, report,
triage and bound unresolved findings. Automatic range triage still requires its
current exact policy and head. New correction links use the current integrated
head; the historical review does not supply a workspace base.

The saved-effects endpoint also permits the exact completed Human continuation
that failed with `review.correction_batch_rejected` across this budget-only
increase. It reuses the saved output and Execution, retains the original failure
in the retry ledger, and consumes the ordinary correction budget. It does not
answer another question, call the provider, refund a turn, waive review or grant
external-action permission. Other rejection causes remain ineligible.

Coordination overview exposes `coordination.human_continuation_failed` for an
answered commit-range decision whose bound continuation remains failed under the
current authorization, even when a later request or unrelated worker is active.
An explicitly superseded decision is excluded. This operational blocker grants
no work or lifecycle authority. Overview groups recovery results sharing one
exact current checkpoint into one review card; Review shows its assigned reviewer,
actual active Execution, covered results and direct navigation to reviewer work.
Historical checkpoint evidence remains available in a disclosure.

### Integration recovery notifications

SSE `task.coordination_integration_recovery_changed` projects only `task_id`,
`recovery_id`, `work_unit_id` and `state`; instructions and conflict content are
not public event payloads. Task coordination blockers expose the recorded stage as
`integration.recovery.queued`, `.planning`, `.working`, `.integrating`, `.reviewing`
or `.finalizing`. These replace `integration.recovering`; a phase records a
workflow state, not a claim that a cognitive Execution is active. Blocked range
coverage and checkpoint evidence take priority over an automatic recovery wait.
The linked WorkUnit is the recovery work when materialized, otherwise the original
completed result. Terminal failed attempts remain immutable. Existing WorkUnit,
coordination-plan, repository integration and review endpoints retain authority.


### Failure retry status and invalid-report recovery (V209–V211)

`GET /api/v1/tasks/{id}/failure-retries` requires current Task visibility and
returns `TaskFailureRetryStatus`: current policy version, per-kind consumed
attempts/budget/epoch/pending exhaustions, and current `report_repairs` with the
source Execution, reviewer WorkUnit, checkpoint, state, coordinator/retry
Executions and exact validation error. Read has no effects. Repair states are
`queued`, `authorized`, `retrying`, `reported` and `superseded`; counts and stages
do not imply a passing verdict. Historical invalid output is retained.

The event-driven coordinator output set adds
`{"type":"repair_review_report","source_execution_id":"..."}`. It accepts
only the exact invalid range report named by the source wake under current
coordination authority. The ordinary dispatcher records a new independent
reviewer attempt on the same frozen subject; neither the action nor a retry
approves its result. Overview exposes `coordination.failure_retry_exhausted`
separately from coordinator-turn exhaustion.

New Project defaults (V210) are 768 coordinator turns, 128 correction rounds,
128 quality requests and 32 per chain, bounded by 1000. New standard automatic
review policy allows 64 checkpoints per repository; an owner may configure
1–128 checkpoints. Existing Project settings,
Task grants and counters are preserved. Failure policy v4 budgets are
`review_request_changes=16`, `validation_failed=12`, `execution_failed=32`,
`work_unit_integration_failed=8`, `task_merge_failed=1`; old receipts remain
immutable and an old exhaustion requires its existing exact retry-override flow.

If the Project plan denies a WorkUnit after admission but before provider
Start, the failed Execution remains in history. The Task can be blocked with
reason `project_plan_start_denied` and that Execution as the reason reference.
Forge excludes this failure from `execution_failed` retries only when the
dispatcher recorded the denial and no provider attempt exists.

### Recovery and decision visibility

The existing `POST /tasks/{task_id}/executions/{execution_id}/recovery` also
accepts a failed repository worker when the heartbeat monitor recorded
`execution_stalled` with manual recovery and the exact blocking annotation
allows re-execution. After a server restart, the same action is available
for a single `crash_recovery` block when the system cancelled the exact
repository worker with manual policy and no resumable session. Its recovery
annotation must permit re-execution. Both cases require a confirmed provider
start, unchanged Agent profile, retained workspaces, released leases and no
newer attempt or captured result. Admission rechecks these conditions before
clearing the block. The coordination overview exposes
`execution.fresh_recovery` with the WorkUnit and Actor to the authorized
operator. Use the lifecycle's exact `reason_ref` as the parent Execution.
Send the same expected versions and idempotency key as for crash recovery.
The response identifies the new child. Retrying the identical request returns
the recorded child without a second provider Start. A superseded block, changed
assignment or stale version requires a refresh. Ordinary follow-up still
requires a reusable session for an unchanged profile.

A coordination blocker with code `execution.transport_recovery` describes a
same-session recovery candidate, its failure budget and earliest retry time in
UTC. Only an admitted Execution indicates active work. A checkpoint reservation
superseded before an automatic plan reviewer starts is excluded from the
repository limit when its cancelled WorkUnit has no Execution, report or manual
request. The checkpoint history remains complete.

Answering a commit-range question from a previous coordination authorization
returns HTTP 409 without storing an answer. Clients should retain that question
for context and present the applicable request separately. Reauthorization
does not transfer a prior answer or grant permission for external actions.
