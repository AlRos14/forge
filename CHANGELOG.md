# Changelog

This changelog preserves the source repository's recorded history. Sections
from 0.9.0 onward describe releases of AlRos14/forge, published on GitHub
Releases from `v*` tags. Entries for 0.8.0 and earlier are inherited history
and do not assert that this fork published matching artifacts. The workspace
source version is 0.9.3.

## [Unreleased]

- An invalid range report produced inside a Project batch now wakes its exact
  coordinator. Repairs left queued by an earlier version resume without a new
  authorization or retry grant. The rejection names the finding ID that does
  not belong to the frozen input.
- An evidence search on an already inspected head no longer asks the reviewer
  to repeat the complete review. It resolves the frozen findings and reports a
  new finding only for a demonstrated P0 or P1 defect.

- Scheduled range reviews inherit the exact Project batch of the integrated
  work. If the batch cannot be verified, Forge stops before dispatch and
  preserves the Task's execution retry budget.

- Task Overview offers an explicit fresh session for an eligible stalled
  worker. The recovery preserves uncommitted work, the assigned Agent and
  original instructions, and records the new attempt against its parent.

- OpenCode reports bounded process heartbeats during quiet Task executions.
  Forge retains the last activity in a burst and checks for renewed activity
  before cancelling a stalled attempt.

- The review scheduler computes direct and recovered correction links once
  per boundary lookup, retaining the existing ordering and depth limit.
- Before-review checks can declare required tools and existing fixture files.
  Forge waits for missing inputs on the affected repository and checks again.
- Range triage identifies related prior fixes and pauses repeated actions on
  unchanged findings until the team has new evidence or a changed range.

- Project Plan can preview all dependencies of a goal across phases and
  select eligible tasks with or without the goal before batch authorization.
  Task Overview links to the check catalog and the authorization editor.

- Task validation pins can bind a catalog definition ID and an acceptance
  criterion. Owners can opt into checking the integrated revision before
  automatic review. A failed check leaves review and merge authority intact.
- Breaking change for catalog commands. The runner now passes only PATH,
  LANG, LC_ALL and TZ from the server to candidate and baseline commands.
  Review commands that depended on other variables before enabling them.
  Retired or superseded authorizations cannot start queued checks.

- Breaking change for development capture clients. Check readiness first and
  submit the matching preparation digest and exact scope. Forge requires an
  operator-configured adapter. Older issued permissions remain unverified
  without evidence. Ordinary decisions and local corrections are unaffected.

- An owner or admin can authorize one scoped development evidence collection
  after an independent evidence search. Ordinary answers confer no permission.
  Manual range rework now reserves the `human-decision:` idempotency prefix
  for Forge. Clients using this prefix must choose another key.

- REST and MCP checkpoint reasons now include `evidence_search`. Clients
  with exhaustive matches must handle this value. Automatic teams can
  inspect existing evidence once per open finding within the review budget.

- Forge skips untouched queued corrections after independent review confirms
  every linked finding is fixed on the integrated revision or its ancestors.
  Task history distinguishes these from other cancellations.
- An exact retry receipt can reopen a merge-ready Task under retry policy v4.


- Range triage adds `wait_for_evidence` and `wait_for_design`. Clients matching
  every disposition must handle both values. These prerequisites retain open
  findings without issuing a correction or asking for approval.
  Comparable earlier reports can focus the independent review on changes and
  affected invariants. The exact subject and acceptance rules are unchanged.

- Forge remembers a decision to keep a review finding open across Task
  recovery. V214 retires covered duplicate questions without answering on
  behalf of the owner. Open P0/P1 findings still block acceptance.

- Task detail now lets the operator recover interrupted Agent work after a
  restart. Each selected attempt uses its own versioned recovery request.

- Plan and Task Overview show searchable progress, dependent tasks and
  cancelled history separately. The browser defers hidden history reads
  and narrows refreshes on execution, coordination and review events.

- Project and Task progress now distinguish planned work across all plans from
  corrections, independent reviews and integration recovery. V213 indexes
  activity and review dependencies and retains the original checkpoint ordering.

- A review reserved during a coordinator turn can resume under its original
  checkpoint after workspace authority is released. Task navigation groups
  event refreshes and renews expiring browser credentials before parallel reads.

- A plan prerequisite with a historical pass now gets an independent review
  under the current policy. Range triage accepts up to 256 KiB of input and
  recovers unstarted requests stranded by the previous 64 KiB input limit.
  The output limit remains 64 KiB. Terminal context failures end the request.
- Task lists batch dependencies, execution evidence and repository details.
  Coverage reports separate checkpoint usage and blocked consumers from quorum.

- Task Overview separates team progress from decisions, identifies the active
  model and work, and links unresolved P0/P1 findings to evidence. Review
  questions from earlier team authorizations appear as read-only history.

- V212 schedules outstanding plan reviews at the current integrated revision
  and releases only superseded, unstarted automatic reviewer reservations.
  Historical attempts are preserved. The dispatcher can resume a confirmed
  OpenCode socket reset on the exact native worker session within retry policy.
- **Breaking:** answering a range question from an older coordination
  authorization returns HTTP 409. It can no longer save an unusable answer.

- Following up an exact WorkUnit after selecting a different profile for the
  same Agent and harness now starts a fresh session with the retained original
  instructions. Prior sessions and failed attempts remain unchanged; ordinary
  same-profile follow-up and model-override continuity remain strict.


- Invalid-review authorization now completes its exact coordinator action receipt
  in the same transaction. Recovery reconciles a previously retained receipt
  only from its existing exact authorization and typed action digest.


- Review checkpoint policies now accept 1–128 checkpoints per repository;
  the UI exposes the same range. Retry-exhaustion approvals use the canonical
  collaboration Decision endpoint, so the approval button can complete its flow.


- Invalid range reports now have durable recovery owned by the orchestrator:
  the typed `repair_review_report` action authorizes a fresh normal reviewer
  attempt on the unchanged independent subject, with exact validation feedback.
  Source failures and retry consumption are preserved (V209).
- A running repository Execution can record its result after the Task exhausts
  its failure budget. New launches and Provider Starts remain fenced, and result
  capture retains exact Actor, WorkUnit, repository, membership and lease checks.
- Increase new Project autonomy defaults to 768 coordinator turns, 128 correction
  rounds, 128 quality requests and 32 requests per chain (V210); new standard
  Task policies allow 64 checkpoints per repository. Installed grants stay intact.
- Failure retry policy v4 permits 32 Execution failures, 16 request-changes
  reviews, 12 failed validations and 8 integration failures per authorized series.
  Task merge remains Human controlled with its existing one-attempt allowance.
  The Task UI shows actual failure budgets and invalid-report recovery stages;
  historical exhaustion requires its exact Human-approved recovery.


- Preserve exact Human correction answers across checkpoint-budget-only policy
  increases (V208), including explicit retry of the original completed saved
  continuation. Other policy/authority changes remain rejected; failures and
  consumed budgets are retained.
- Surface failed Human continuations even alongside newer work, group recovered
  results sharing one current review, and show the actual reviewer, covered work
  and next step with direct reviewer-work navigation.


- Review waits no longer block the next integration-recovery plan. This avoids a
  circular wait when passing full-range coverage needs another queued P1 fix;
  serialized integration and independent exact-head review remain required.

- Breaking: coordination blocker `integration.recovering` is replaced by explicit
  `integration.recovery.{queued,planning,working,integrating,reviewing,finalizing}`
  stages. Overview prioritizes blocked review evidence, shows the exact recovery
  wait, and opens the affected checkpoint instead of claiming active recovery.
- Automatic range scheduling reevaluates current reviewer eligibility instead of
  inheriting a historical availability failure. Under a fresh running automatic
  authorization, obsolete unavailable-reviewer preflights without a frozen range
  are superseded through versioned writes; no review is approved or refunded.

- V207 routes authorized integration conflicts into bounded coordinator recovery
  plans and isolated, explicitly allocated WorkUnits. Original commit ancestry and
  independent passing review are required before a new integration receipt can
  release the original result; failed receipts and Human decisions are preserved.
- Task UI distinguishes team-owned integration recovery from Human intervention,
  links to recovery work, and stops presenting terminal conflicts as successful
  partial integrations or suggesting that replay resolves their code conflicts.
- SSE adds `task.coordination_integration_recovery_changed` with bounded recovery
  identifiers and state for live UI updates.

- Coordinator terminal recovery starts with indexed live wakes (V206), retaining
  exact current-attempt, Task and terminal-event bindings instead of scanning
  historical Execution events on every recovery tick.
- Unchanged review coverage no longer republishes old committed wakeups. The
  browser ignores duplicate durable event IDs and resynchronizes on SSE connection.
- Browser API requests reuse a concurrently refreshed token instead of rotating
  credentials again for delayed 401 responses. Rejected fresh credentials end the
  session, protected queries and SSE; authentication failures are not query retries.
- V205 adds an ordered Task Execution history index so pagination does not sort
  frozen prompts and configuration from the entire Task history.
- Task Execution statistics avoid materializing frozen prompt/configuration
  payloads when calculating the existing runtime and usage totals.


- Current situation now shows reviewer and integration blockers ahead of recorded
  continuation history, with visible recovery links to exact Task roles and
  WorkUnits. Dependency waits and grouped blocker counts remain distinct.


- Interactive CLI login hides terminal input before displaying its password prompt,
  preventing fast-input echo and the Ctrl-C readiness race.
- Work now displays running Actors and their WorkUnits in a larger, expandable
  dependency graph with state colours and active-work focus. Stale team warnings
  open the authorization controls directly and saving refreshes the displayed state.
- Reauthorizing coordination no longer admits historical range reports as fresh
  triage sources. Obsolete unanswered range questions are retired only with
  transactionally checked current review resolutions and retained Human questions;
  previous answers and external-action authority remain unchanged (V204).


### Fixed

- Make the Task Work view browse existing WorkUnits first, with search, current
  Actor/readiness, selectable dependency graph and separate history. Keep team,
  creation and editing forms in explicit disclosures. Open launch blockers on
  their exact WorkUnit and show the actual repository scope and workspace action.
- Explain stale team authorization beside work and refresh it after membership
  changes; adding another reviewer does not silently configure a quota fallback.
- Display the frozen range subject of range-review WorkUnits and allow an
  explicit reviewer Actor change through normal allocation checks, without
  requiring a separate result-review subject or recreating the checkpoint.

- Recover terminal coordinator wakes after missed quota-failure delivery and
  keep exhausted repository review-checkpoint budgets from starving the global
  event consumer. Surface the exhausted checkpoint count in Task blockers.
- Expose an owner-authorized coordinator quota retry directly in the Task
  journey, with exact version/idempotency checks and one auditable same-account
  availability probe. Ordinary worker retries and all authority checks remain.

### Fixed

- Retire equivalent stale range questions even after their current replacement
  has been answered (V202), preserving exact authority and finding evidence.
  Human corrections reuse existing correction owners across reports and carry
  the saved Human instructions. Recover a completed Human continuation blocked
  by an existing owner through the Task's saved-effect action (V203), without
  another model turn, repeated answer, or duplicate correction.

### Added

- Update the locked serde_json dependency to 1.0.157 after the GitHub Security Audit flagged the previous 1.0.149 lockfile.

- Complete Task operation controls for Project/Task review policy, exact blocked
  checkpoint retry, Project media and immutable Human review context, precise PR
  comment/diff previews, and policy-bound retry-exhaustion recovery. Range
  reviewers pin their Human context at activation (V201); prior reviewers and
  reports remain unchanged. Context is untrusted supporting input, never a
  ReviewReport or approval.
- Versioned Project autonomy defaults (V199): 256 coordinator turns, 64
  correction/recheck rounds, 64 quality requests and 16 requests per chain for
  new Tasks. Existing Task limits, authorizations and consumption remain intact.
  Overview shows separate counters, 80/95 percent notices and direct bounded
  Human extensions.
- Explicit `GET/POST .../coordination/requests/{request_id}/saved-effects`
  recovery for a completed exact schema-3 range triage blocked by correction
  budget. V200 preserves its old failure/output before resuming the same
  request's effects. This deliberately adds a Human-authorized failed-to-running
  transition with an immutable retry receipt; it does not create another model
  turn or rewrite the original response. New exhaustion uses the typed
  `coordination.rework_budget_exhausted` error. Historical eligibility recognizes
  only the one exact recorded old code/message, not arbitrary invalid plans.
- Human finding counts distinguish unique findings from source-specific
  requests, retain grouped duplicate cards/history, and rely on the existing
  exact V196 supersession contract. Incomplete WorkUnits link to setup and can
  seed a bounded, provenance-preserving replacement draft after cancellation.
- Full server-backed Task search, complete Actor discovery, honest unknown
  catalogue states, readable repository names, valid Operations execution links,
  explicit integration after result selection, and localized primary Task and
  autonomy controls.

- Add `POST /api/v1/tasks/{id}/coordination/plans/{artifact_id}/execute` for an
  explicit current Human approval-and-execution action. It approves a proposed
  plan or reuses an already approved one, materializes and requests normal
  dispatch with an exact idempotent receipt, and never reruns a harness planner.
  An already approved plan remains reusable after a compatible authorization
  change, including `proposal` to `prepare_and_execute`, when the Task version, team,
  envelope, coordinator identity (proved from the request's coordinator
  Execution authority), and review policy are unchanged. The immutable plan
  Artifact, original authorization version, request identity, instructions, and
  digest stay original; a new V188 ledger records the explicit Human binding to
  the current authorization in the same `BEGIN IMMEDIATE` transaction as
  materialization. Revoked, stale, manual, or otherwise incompatible
  changes and authorization races fail closed. The existing approve and
  materialize routes remain separate operations; approval does not rebind or
  execute a plan, and materialization still requires its original authorization.
- A running Task dispatcher now deterministically continues one exact completed
  plan, quality-request, or automatic-rework repository result into the existing
  local WorkUnit integration operation when the current
  `prepare_and_execute` authorization, team, envelope, caller, running dispatch,
  normal lifecycle, and one exact completed WorkUnit version still match. A
  delivery correction linked by both its exact quality request and automatic
  rework intent selects the rework intent while pinning their coherent report;
  unrelated or ambiguous origins fail closed. A new V189 receipt and the parent
  integration row commit in one `BEGIN IMMEDIATE` transaction under a
  source-and-result-derived idempotency key; restart replay reuses it, and
  terminal conflicts or failures are not retried under a fresh key. Success
  enters the existing review-range scheduler; review approval, Task merge,
  publication, and Agent assignment are unchanged.

### Changed

- Declared plan checkpoints now hold dependent WorkUnits until their exact
  integrated prerequisite range has current passing review coverage. The
  boundary is checked during workspace preparation, Execution admission, and
  provider Start. Members producing their own checkpoint and independent review
  WorkUnits remain eligible; explicit critical checkpoints also schedule under
  R1. Scope is per plan key and actual repository writes, including corrected
  ranges after request-changes reviews. This replaces the earlier non-blocking
  interpretation of plan checkpoints; final Task merge still requires its Gate.
- Guided Task status distinguishes active Executions, local integration, and
  pending checkpoint review. Failed coordinator wakes and integration outcomes
  include their exact durable cause instead of implying progress from a running
  dispatch intent.

- **Breaking:** new repository Tasks use commit-range reviews by default. When
  no Project review policy is configured, Task creation pins a
  standard R1 automatic policy with required coverage without changing Project
  configuration. Explicit Project policies
  take precedence; clearing a default restores the standard fallback for future
  repository Tasks. Existing Tasks and their evidence are preserved. The fallback
  resolves reviewer roles from the current team defaults; coordination reports
  missing reviewer configuration before starting a planning turn.

### Fixed

- Serialize overlapping same-repository range corrections with a durable V198
  ownership and prerequisite barrier. Pending corrections (including completed
  results awaiting integration) defer preparation, Execution admission, and
  provider Start for that repository only; stale preprepared Workspaces are
  fenced instead of rebased. Successful or unchanged integration releases the
  fence, while conflict/failed/rejected stays explicit for authorized recovery.
  Across reports, a pending owner defers an overlapping correct finding through
  its exact triage row, preserving instructions and report provenance without a
  duplicate correction, extra provider turn, or extra rework round. Automatic
  triage from an older reviewed HEAD no longer reapplies stale corrections.

- Close a completed range-triage request with
  `review.correction_source_rejected` when exact correction-source guards reject
  its obsolete range or dispositions. The rejection no longer loops as a
  transient database failure and prevents the latest report from being triaged.
  The original response and authority fences remain intact; no extra provider
  attempt is started to replay the rejected output.

- Preserve the exact rendered WorkUnit prompt during quota recovery, including
  formal-review ranges, read-only boundaries and the required result schema.
  A fresh native session no longer receives only a generic retry instruction.

- Recover typed executor-unavailable WorkUnits whose failed native Start left a
  pending HarnessSession without an external ID. The exact continuation starts
  a fresh child session or reuses proven compatible native continuity; ordinary
  follow-up remains strict and uncertain or mismatched bindings stay blocked.
- Add owner/admin **Retry now** for the current failed Agent WorkUnit Execution,
  with exact version/idempotency checks and an immutable Human intent. Its
  server-only one-shot availability probe may bypass a stale account cooldown
  before the recorded deadline, while a fresh quota rejection parks again.
  Existing failure/session history, budgets, roles, scope and review evidence
  remain intact. Server and daemon require the matching probe transport support.

- Enforce persisted worker availability deadlines per exact WorkUnit, Actor and
  profile even when the aggregate Task is active, including formal range reviews.
  Due waits use the existing idempotent same-Agent continuation; missing or
  invalid deadlines withhold fresh admission. The common harness router uses
  its bounded cooldown for zero quota retry hints instead of immediately
  respawning the provider.

- Keep typed worker executor-availability failures out of generic cognitive
  coordination. Quota/cooldown failures use their exact retry/fallback circuit
  across harnesses; previously queued availability wakes are reclassified
  before reserving attempts or spending further coordination turns. Existing
  failure history, consumed budgets and explicit fallback authority remain intact.

- Admit authorized review rework and correction-batch rounds above eight. V197
  rebuilds only the two current range ledgers with the same 1..1000 storage
  bound as `task_autonomy_limits`, preserving every row, dependent foreign key,
  trigger, view, index, immutability guard and teardown guard. The current
  per-Task `max_rework_rounds` still authorizes each write; budgets are not
  raised, reset or refunded, and replay does not consume another round.

- Show review-finding evidence, requirements and file locations beside Human
  choices and in the Task Review section. Preserve exact report provenance for
  carried-forward findings. Reconcile equivalent unanswered questions from
  successive reports with durable supersession history and current-authority
  checks, without fabricating answers or duplicating corrections.

- Allow exact Human-approved corrections after a local integration advances the
  reviewed HEAD, while retaining current scope, authority, finding identity and
  budget checks in additive V195. Automatic triage recovery keeps its stricter
  HEAD check. Bind appended batches to their exact source request. Known batch
  guard rejections now fail the request and wake durably instead of indefinitely
  retrying their completion event and blocking later deliveries. Saved decisions, review
  barriers, budgets and transient database retry behavior are preserved.

- Focus Task Overview on the current situation and explicit Human actions. Keep
  full plans, closed decisions, cancelled work and diagnostics behind disclosures;
  show readable review-finding questions and direct, owner-authorized turn-budget
  extension without changing persisted decisions or execution authority.

- Treat Codex native quota errors as typed executor unavailability, preserving
  partial token usage and bounded retry deadlines without classifying assistant
  prose as a quota signal. Availability waits no longer consume ordinary
  cognitive-failure retries; same-Agent work can wait and retry without a
  cross-Agent fallback grant, and orchestrator wakes park until availability.
  Existing authority checks, historical attempt counts and coordination limits
  remain in force; no budget is reset, refunded or automatically enlarged.
- Expose current server-validated hold uses through
  `review_triage[].retained_hold_finding_ids`; clients no longer infer current
  hold applicability from historical Human answers.
- Continue authorized local range corrections independently of Human-routed
  findings. Retain applicable `keep_open` decisions with explicit provenance,
  recover exact pending mixed triages and avoid duplicate correction work.
  Unresolved P0/P1 findings still block coverage; no external-action, repository,
  team, budget or merge authority is expanded.

- Route answered Human decisions to the exact coordination-request event entity.
  Recover already-pending continuations with one canonical event, preserving
  the original event, answer, authorization, request and charged turn.
- Collapse answered decisions as history and show actual active WorkUnit
  execution as the current team progress after a Human continuation completes.
- Keep Task Overview focused on the current decision and continuation; distinguish
  queued resumes from running Agents and new planning. Hide unrelated setup and
  intervention forms behind advanced controls, and keep loading/error states
  distinct from empty work.

- Commit-range ReviewFindings prompts now select schema 3 from the persisted
  report subject and read the exact nested runtime context. A coordinator that
  follows the prompt can complete finding-level triage and create linked,
  allocated corrections. Result-review prompts retain their own schema.
- Running authorized Tasks prepare and locally integrate exact range-correction
  results through the same admission and recovery fences as other authorized
  work. V191 pins immutable correction provenance and preserves existing receipts.
- The known historical range-prompt/schema failure can create one fresh,
  source-bound coordinator request under the current authorization and normal
  turn budget. V192 records the retry relationship and preserves the failed
  request, wake, Execution, and response. Paused, revoked, stale, superseded,
  batch-bound, or already repaired sources remain ineligible.
- Formal review WorkUnit completion stays in its typed triage circuit. Generic
  coordinator actions cannot race that circuit to create unlinked corrections;
  V193 also checks the WorkUnit insertion transaction. A later pass releases a
  checkpoint consumer only after blocking findings have explicit resolutions
  valid for the integrated head.

- Generic Task execution no longer consumes Project-batch grants or approves
  scope-changing replans awaiting their exact Human decision. Ready-to-merge
  Tasks reject new plan materialization. Receipt replay remains scoped to its
  exact Task, and Project teardown removes coordination receipts under its
  deletion guard.
- Guided Task flow no longer treats cancelled WorkUnit history as completed
  execution or a pending review of the current plan. Cancelled records remain
  available in history, and current correction reviews remain visible.
- Coordination plans accept free-text brief context instead of rejecting it as
  malformed internal replan JSON. Structured replan bindings remain validated.

## [0.9.3] - 2026-12-01

Commit-range reviews, per-repository review coverage and Gate v4 for opted-in
Tasks. Includes forward migrations V184–V187.

### Added

- Add optional versioned Project-default and Task review policies, immutable
  per-repository commit-range checkpoints, structured findings and resolutions,
  review coverage projections, waiver/attribution/re-baseline decisions, and
  coverage-aware merge-readiness Gates. REST, MCP, SSE and the Task review panel
  expose the new review surfaces.

### Changed

- For Tasks with an opted-in review policy, merge-readiness now requires Gate
  schema v4 coverage evidence for each changed writable repository. Existing
  Tasks without a policy keep their current behavior. `TaskReviewDisposition`
  adds `defer` for non-blocking P2/P3 range findings; exhaustive clients must
  handle the new enum value. P0/P1 findings cannot be deferred. An authorized
  Human can waive P1 with a recorded reference. P0 cannot be waived.

### Fixed

- A completed commit-range Review Execution no longer persists an adapter-
  reported scalar `after_sha`. A range review keeps its exact frozen
  `WorkUnitReviewRange`/`ReviewRange` subject and the Execution's scalar
  Workspace/base/head fields remain NULL, so the V099 ReviewReport immutability
  guard accepts the terminal update. Historical scalar result reviews and
  normal repository WorkUnit results keep their exact commit bindings.
- A local embedded Execution whose dispatch task returns an error after its
  accepted provider Start now terminalizes as Failed instead of remaining
  Running indefinitely and consuming the Agent's Execution slot. The embedded
  provider records acceptance before starting local dispatch, so a pre-spawn
  failure cannot race that receipt. The write requires the exact
  embedded-daemon route and accepted Start receipt; attempted-only and
  uncertain Starts remain fail-closed.
- WorkUnit integration admission now accepts a completed Execution whose
  scalar Workspace and result SHA are absent when the exact persisted
  `execution_repository_result` matches the parent source Workspace and SHA.
  This unblocks `POST /work-units/{id}/integrations` for a WorkUnit that
  completed only a non-primary repository. Historical scalar single-repository
  integration rows remain admissible, and the source and target must still name
  one exact repository. (Migration V187.)
- A Task coordination plan Decision no longer wakes the event-driven
  Orchestrator to create WorkUnits outside the approved plan. An approved but
  unmaterialized plan rejects orchestrator WorkUnit creation, and deterministic
  plan materialization remains the only creator. A plan write that races an
  active Task-scoped Execution or workspace lease now returns the typed
  `409 coordination.turn_running` instead of an internal database error.
- The PR6 orchestrator action effect guard now applies only to
  `message.created`, `handoff.created`, `work_unit.created`, and
  `proposal.created`. Later Human events on an orchestrator-created entity no
  longer fail against stale action authority. A stale action reaching the API
  returns `409 orchestrator_action.stale`.
- Agent-facing coordinator prompt context now includes only repository id,
  name, and default branch; it no longer exposes a Project repository's source
  `local_path`. Worker prompts continue to name only their exact WorkUnit
  Workspace, never a source repository path.
- The shared MCP-only capability probe used by Project Copilot and read-only
  review runs now recognizes Claude Code 2.1.332's `--tools` help wording.
  Unknown empty-tools semantics still fail closed.
- Read-only Claude Code review Executions no longer install the mutable-worktree
  Stop hook. A single-repository range review starts in its reviewed checkout,
  whose write bits are removed, so hook installation failed with `os error 13`
  before any native session or execution log existed. Read-only invocations
  already pass `disableAllHooks` and retain their `Read,Glob,Grep` tool
  isolation.
- Commit-range reviewer prompts now define `evidence_considered` as exact
  persisted Forge Evidence/Artifact input references only, or `[]` when none
  are supplied. Diff/HEAD, path, command, and `AGENTS.md`/`CLAUDE.md`
  observations belong in summary, criteria, or findings. The strict version 2
  report validation and durable reference provenance are unchanged.

### Known limitations

- Gate policies with an explicit WorkUnit result requirement and Project Plan
  delivery completion still use the scalar Execution result SHA. A WorkUnit
  scoped only to a non-primary repository records its result per repository,
  so it can integrate and satisfy range coverage while those paths still
  reject the missing scalar.

## [0.9.2] - 2026-11-27

Multirepo Tasks, per-Agent Git attribution, and coordination fixes found in a
real multi-repository end-to-end run. Adds migrations V181–V183.

### Added

- Agent Executions in a repository Workspace now commit under a distinct Git
  identity (`<role> (<agent name>)`, `agent+<role>.<short agent id>@agents.forge.invalid`)
  injected through the harness process environment, with deterministic
  `Agent-Role` and `Agent-Run` commit trailers added by a per-Execution
  `commit-msg` hook. Agent-configured `GIT_*` identity or `GIT_CONFIG_*`
  entries cannot override it. Forge's own integration and merge commits use the
  fixed `Forge <forge@agents.forge.invalid>` identity.
- Add durable Task repository scopes with `primary`, `affected`, and `context`
  roles. Task creation inherits the parent Task scope or Project primary unless
  repositories are supplied; an explicit empty list creates a repo-less Task.
- `POST /projects/{id}/repos` adds further repositories to a Project that
  already has a primary Repo instead of returning `409
  project_already_has_primary_repo`; the first Repo still becomes the primary.
- Add versioned Task repository replacement, versioned Project primary-repo
  updates for future Tasks, and writable repository selection for WorkUnits in
  REST and MCP.
- Add grouped WorkUnit workspaces and per-repository Execution results,
  repository-scoped review subjects and rework bases, and exact-repository
  validation and integration responses. Existing scalar Execution fields
  remain populated for a selected primary repository.
- Add durable per-repository integration/merge batches, PR identity and state,
  exact repository-aware Task dependency handoffs, revision/digest-bound
  coordinator replan checks, and partial progress/retry projections in REST,
  MCP, SSE, and the web Task view. Human approval remains required for PR merge.
- Allow an approved coordinator replan to replace the Task repository set with
  an exact-Human-approved immutable revision, while preserving historical pins
  and failing closed when a removed repository still has in-flight work.
- Open one PR per changed writable repository; unchanged repositories open no PR
  and require no repository-scoped checks.
- Allow coordinator `WorkUnitPlan` entries to select an exact writable
  `repository_ids` subset. Empty or omitted values preserve the legacy plan
  wire representation and select all writable Task repositories; selections are
  validated against the effective Task set, shown in REST/MCP plan reads, and
  persisted with the WorkUnit's immutable repository-set pin.

### Fixed

- Reject coordinator plan WorkUnits that list `repository_ids` with
  `requires_integration: false` (a non-repository WorkUnit that would run with
  no Workspace and produce no commits) with
  `422 coordination.plan_repository_requires_integration`; formal review
  WorkUnits are exempt. The coordinator prompt now explains
  `requires_integration` and its example shows `true`.
- Reject unsupported automatic coordination harnesses during authorization
  with `coordination.coordinator_harness_unsupported`; a wake that becomes
  unsupported before an attempt now fails its exact coordination request with
  the durable request-state event.
- `PATCH /tasks/{id}/task-roles/{role}/members/{membership_id}` no longer
  fails with `500` (path extractor mismatch); suspending or ending a
  RoleMembership works again.
- Preserve 0.9.1 single-repository TaskMerge, PublishPr, and PR admission when
  the new repository identity and batch columns are omitted; multi-repository
  Tasks still require exact repository and batch bindings.

### Changed

- Suspending or ending a Task RoleMembership no longer makes a current
  coordination authorization stale. When the change only removes an active
  member and the coordinator stays active, Forge refreshes the authorization in
  the same transaction (new `authorization_version`, same mode, envelope and
  coordinator) and records a system-provenance `task.coordination_authorized`
  event referencing the previous Human authorization. Requests and plans bound
  to the old version become unusable. Any widening (new or reactivated member,
  role or capability change, coordinator removal) still returns
  `coordination.authorization_stale` until a Human re-authorizes.

## [0.9.1] - 2026-11-18

Packaging fix for 0.9.0. No runtime, API, or schema changes.

### Fixed

- The container image build now includes the vendored `sqlx-sqlite` patch in
  its build context. The 0.9.0 release published binaries and checksums but no
  GHCR image because of this; 0.9.1 is the first release with an image.

### Changed

- The release workflow builds both macOS archives (arm64 and cross-compiled
  x86-64) on one macOS runner, keeping the same archive names.

## [0.9.0] - 2026-11-17

Version 0.9.0 turns Forge into an orchestrated autonomous delivery platform:
coordinator verification runs deterministic validation and Gates can require
exact checks; Humans handle explicit decisions; GitHub SCM credentials support
a PR feedback and rework loop with policy-gated external PR actions; and
preauthorized cross-Agent fallback, bounded micro-fixes, and coordinator
replanning extend delivery while keeping merge a Human decision.

### Added

- Add a coordinator verification lane with immutable Project validation-check
  definitions, exact check pins in coordination envelopes, deterministic runs,
  optional baseline comparisons, and after-integration checks. Gate policy
  schema 2 can require a passing run for an exact check key and definition
  digest.
- Add structured Human decision requests bound to exact source evidence and
  coordination requests. Answers are versioned, attributed to the Human, and
  resume only the matching authorized work.
- Add GitHub SCM credential handles, repository PR feedback policies, external
  feedback ingestion and triage, same-PR rework, follow-up Task proposals, and
  durable external PR action proposals. Feedback, rework, and action receipts
  are visible through Task-scoped REST, MCP reads, SSE projections, and the
  web interface.
- Add coordination envelope v2 preauthorizations for up to three fallback
  Agents per TaskRole, bounded micro-fixes and their formal reviewer, and
  coordinator replanning. V180 adds immutable fallback and micro-fix receipts;
  replan records use the existing V172 ledger.
- Add optional Project work-packet plans, typed source-bound proposals, and
  explicit owner/admin batch authorization. Applying a plan does not authorize
  worker dispatch; batch grants remain scoped to their exact batch.
- Add Task coordination modes, a read-only coordinator plan turn, exact-digest
  Human approval, and atomic idempotent materialization of assigned WorkUnits,
  dependencies, review subjects, and Artifact inputs. Existing Tasks remain in
  manual mode unless a Human authorizes coordination.
- Add durable Task quality requests for corrections, specialists, plan
  revisions, and Human decisions, with exact source links, bounded budgets,
  replay-safe consumers, and one intervention circuit for Human operations and
  live Project Copilot runs.
- Add Project Copilot as a separate Project-scoped assistant with durable
  conversation and management runs, a run-scoped MCP delegation, and bounded
  reads from exact Project repository commits. It creates no placeholder Task
  or worker authority.
- Add Project role defaults for new Tasks and subtasks. Existing Task teams
  remain independent when Project defaults change.
- Extend Task coordination and quality routing with durable typed requests,
  exact review and validation findings, bounded rework, Human intervention,
  and replay-safe preparation and dispatch.

### Changed

- Keep review judgment, deterministic ValidationRuns, Gate evaluations,
  integration, merge, and TaskLifecycle as separate durable facts. Required
  validation checks resolve against exact subjects and digests; no latest run
  is substituted.
- Treat provider feedback as untrusted input. Only items admitted by the
  repository policy reach coordinator triage; SSE projections omit feedback
  bodies and credential material.
- Apply cross-Agent fallback only after an eligible route is exhausted and
  retry timing is outside the authorized wait bound. Fallback keeps the exact
  WorkUnit scope and goes through ordinary admission and Provider Start checks.
- Measure micro-fix diffs against the reviewed result. A correction outside
  its declared paths or configured bounds returns to ordinary review and
  triage; every micro-fix requires a fresh formal review and Gate.
- Classify coordinator replans in Rust against the authorized objective, team,
  WorkUnits, budgets, repository/path scope, and envelope. Scope or authority
  changes wait for the exact Human decision before materialization.
- Keep Project and Task views tied to durable receipts for validation, Human
  decisions, PR feedback and rework, fallback, micro-fixes, and replans.
- Remove upstream-era research reports, retired feature specs and the upstream
  npm bootstrapper (`npx-cli`) with its CI/release jobs; they remain in Git
  history.
- Keep TaskLifecycle as the sole aggregate Task progress authority. Dispatch
  intent, WorkUnit and Execution state, formal review, validation, Gate
  evaluation, integration, PR actions, and merge remain separate facts.
- Admit Agents only through the exact WorkUnit assignment, TaskRole capability,
  current membership, WorkspaceLease, and Provider Start checks. An uncertain
  provider start is not retried automatically.
- Use the canonical Project owner and its exact owner membership for Project
  administration. Owner changes and membership updates are revalidated in the
  same write transaction.

### Breaking

- Rust callers constructing CoordinationEnvelope with exhaustive struct
  literals must initialize the phase-3 fields micro_fix, micro_fix_reviewer,
  fallback_agents, and allow_coordinator_replan.
- PR feedback policy GET and PUT now return {policy, updated_at}; updates may
  carry expected_updated_at for an atomic stale-write check. PR action
  approve/reject requests carry expected_version. Repository PR configuration
  references an owned SCM handle with credential_id; PrProviderStatus uses
  has_credential and may expose the handle ID and label, never the secret.
- Connect GitHub SCM credentials through POST /providers and reference the
  owned handle from repository configuration. The retired token and
  token_secret_ref PR configuration fields are rejected with
  repo.pr_provider_token_retired.
- Task coordination request responses include kind and exact nullable source
  identifiers and digest. Clients must handle triaged as a terminal coordinator
  decision state, not a review pass or Task acceptance. Review triage is
  accepted only by its exact review_findings request.
- Direct Task dependency mutations require expected_graph_version and
  idempotency_key; DELETE requests also carry those fields in a JSON body.
  Project-batch coordination grants remain bound to their exact batch and
  return project_plan_batch_inactive through generic standalone request routes.
- Task launch uses durable dispatch intent and explicitly prepared WorkUnits.
  POST /tasks/{id}/executions is retired; use POST
  /tasks/{id}/dispatch/launch. Execution purpose is no longer part of active
  REST, MCP, CLI, event, or persistence contracts; historical values remain
  migration evidence.
- TaskRole names alone no longer grant formal review, orchestration, or rework
  authority. Clients must use the versioned capability configuration and
  exact admission snapshot. Agent review requires isolated Task/role
  HarnessSessions; Human contributors cannot self-review.
- Task progress uses TaskLifecycle instead of `task.status`; Task Agent starts
  use explicit WorkUnits and durable dispatch intent. `POST /tasks/{id}/executions`
  is retired, and Execution purpose is no longer an active public or persistence
  contract.
- Reusable JWT, PAT, OAuth, and daemon credentials cannot be sent in query
  parameters. REST, MCP, and daemon clients use `Authorization: Bearer`; browser
  EventSource clients request a short-lived, single-use ticket.
- Direct Task dependency changes require `expected_graph_version` and
  `idempotency_key`. Batch-bound coordination grants retain their exact batch
  origin and cannot be reused through the standalone Task coordination routes.

### Security

- Encrypt GitHub SCM credentials in CredentialService and require both current
  Project administration and credential ownership when attaching a handle to a
  repository. Preserve the resolved JWT secret with the database; the
  credential-encryption key is derived from that secret.
- Require reusable JWT, PAT, OAuth, and daemon credentials in Authorization:
  Bearer headers. Browser SSE uses a 30-second single-use ticket; reusable
  credentials in query parameters are rejected.
- Resolve current durable user authority for authenticated tokens. Token
  claims do not preserve stale administrator authority after account changes.
- Keep PR external actions Human-approved by default. Automatic push or summary
  actions require an explicit owner/admin repository policy; Forge has no merge
  action, and merge remains Human-controlled.
- Keep external PR text, credentials, prompts, paths, and raw context out of
  public SSE payloads. Project Copilot and coordination turns receive only
  their scoped tools and evidence.
- Revalidate current user, Project membership, canonical owner, credential
  ownership, Agent ownership, and daemon authority at each protected operation;
  visibility alone does not grant write or execution permission.
- Run the server container as unprivileged UID/GID 10001 and bind the published
  host port to loopback by default. Root-owned data migration requires an
  explicit one-time operator action.

### Detailed entries

The complete entries recorded under Unreleased before the 0.9.0 cut are kept
verbatim below.

#### Added

- Coordination envelope v2 accepts bounded micro-fix, reviewer, fallback-Agent,
  and coordinator-replan preauthorizations. V180 adds immutable fallback and
  micro-fix receipts, including the one-step bounds outcome transition. The
  dispatcher now applies cross-Agent fallback only after an exhausted route
  when `retry_at` is absent or exceeds its envelope wait bound, recording an
  immutable receipt and a public `task.work_unit_fallback` event. Micro-fix
  corrections now record diff bounds and require a formal review with a fresh
  Gate. The coordinator can propose a bounded replan; Rust classifies scope and
  authority changes, requiring an exact Human decision before materialization.

- Phase-3 receipts are available through paginated Task-visible REST and
  read-only MCP reads. Task details show fallback substitutions and cost
  classes, micro-fix bounds outcomes, and replan classifications/facts with
  Human decision links. The coordination view displays the preauthorized
  fallback chain and micro-fix reviewer cost classes; allowlisted SSE listeners
  refresh the receipt panels.

- Project repository settings can connect and select GitHub SCM credentials and
  edit per-repository PR feedback policy. Task details show paginated PR
  feedback, same-PR rework status, and proposed provider actions for owner/admin
  decisions. Forge never offers a merge action.

#### Breaking

- Rust callers constructing `services::task_coordination::CoordinationEnvelope`
  with exhaustive struct literals must initialize the phase-3 fields
  `micro_fix`, `micro_fix_reviewer`, `fallback_agents`, and
  `allow_coordinator_replan`.

- PR feedback policy GET and PUT now return `{policy, updated_at}` instead of a
  bare policy. Clients should send the returned `updated_at` as
  `expected_updated_at`; the service compares it atomically and returns the
  existing typed conflict when stale. Approve/reject actions carry
  `expected_version` through the service to the compare-and-set write.
  `PrProviderStatus` adds the referenced `credential_handle_id` and display
  label, never the secret. Repo creation can include
  `pr_provider_config.credential_id`, stored with the Repo and provider config
  in the same transaction.

- PR provider credentials now use the SCM credential flow: connect GitHub with
  `POST /providers`, then reference the owned handle with
  `pr_provider_config.credential_id`. `PrProviderStatus.has_token` is replaced
  by `has_credential`. Sending `token` or `token_secret_ref` in repository PR
  configuration returns `400 repo.pr_provider_token_retired`; remove those
  fields from clients before updating a repository.

- Task coordination request responses now expose `kind` (`work_unit_plan` or
  `review_findings`) and exact nullable ReviewReport source identifiers/digest.
  Clients must handle the new terminal `triaged` request state; it records a
  coordinator decision, not a passing review or Task acceptance. Review triage
  output is accepted only by an exact `review_findings` request; generic
  Orchestrator action responses no longer accept a `review_findings` array.

- Direct Task dependency mutations now use the versioned Project DAG service.
  `POST /tasks/{id}/dependencies` and the Project DAG MCP add/remove tools require
  `expected_graph_version` and `idempotency_key`; `DELETE` also requires a JSON
  body with those fields. Update clients before using the new contract.

- TaskCoordination versions minted by a Project batch require their exact batch
  origin. `POST /tasks/{id}/coordination/requests` returns
  `409 project_plan_batch_inactive` for those versions, including after batch
  revocation or completion. The generic `POST /tasks/{id}/coordination/authorize`
  also returns `409 project_plan_batch_inactive` while the batch is running or
  paused. Explicitly revoke the Task authorization or revoke/complete the batch
  before creating a fresh Human TaskCoordination authorization; the old batch
  grant becomes stale and the standalone grant does not revive it.

- Human Replan continuations from a Project batch now bind the explicitly
  supplied plan Artifact to the active authorization and batch. Materialized
  plans require their exact Task/request/digest/authorization receipt; several
  plans may remain approved in one authorization, and authority is not selected
  by latest timestamp. Batch authorization refreshes only the untouched manual
  default TaskCoordination using the exact coordinator and current team
  generation; customized Human configuration stays strict.

- Review independence for Agents now requires isolated Task/role HarnessSessions
  rather than different saved Agent identities. Reusing or forking a contributor
  session across roles is rejected. Human contributors still cannot self-review.
- The recommended Project workflow configures automatic correction routes and an
  explicit primary coordinator. New Tasks copy that preference; Start explicitly
  authorizes preparation and execution. Existing Tasks and saved Project teams are
  preserved until edited. New authorizations mediate review findings through the
  coordinator, who can request correction, independent reassessment, or Human help;
  the coordinator cannot change a review verdict or bypass a Gate.
- New Task autonomy defaults are 32 coordinator turns, 64 quality requests,
  16 correction/reassessment rounds, 16 requests per quality route, and 16 planned
  WorkUnits. Owners/admins can change limits or grant extra rounds without
  resetting consumption. Historical Task limits remain unchanged (V162–V166).
- Daemon `execution.start` carries optional `review_read_paths`, derived only
  from the exact persisted result/workspace. OpenCode external reads are limited
  to those roots; the daemon rechecks its registered filesystem root. Missing
  paths grant no external access. Update the daemon alongside the server.
- OpenCode reasoning effort uses the installed CLI's `provider/model#variant`
  syntax and automatic permission mode uses `--auto`. Formal Agent review is
  read-only with Codex, Claude Code and OpenCode; Claude coordination uses a native tool
  allowlist. Ordinary WorkUnit assistant output is captured as a Summary Artifact
  and exact pinned delivery evidence is passed to downstream work. Shell launches
  validate the same exact inputs while preserving literal command instructions;
  cognitive handoff prose is never appended to executable Shell commands.

- TaskRole names no longer define formal review, orchestration, or rework
  authority. Use typed `configuration` with the capability catalog and exact
  TaskRole version. `GET /api/v1/task-role-capabilities` returns the closed
  catalog and editable templates. A role named `reviewer` without
  `formal_review` cannot review; a custom role can when an owner/admin grants
  it. Executions preserve an immutable admission snapshot; Provider Start
  rejects revoked or changed configuration.
- Approval requirements follow an exact review line and latest result. A
  `request_changes` report and ordinary WorkUnit completion do not unlock the
  final consumer. Rework routes are manual by default; enabling automatic
  rework is an owner/admin configuration change. Project role defaults resolve
  role names to local TaskRole IDs when a new Task is created.

- Reviewer WorkUnits can name their initial `review_subject` during preparation;
  Forge freezes the accepted result rather than a mutable preparation version.
  Humans submit through `POST /work-units/{id}/review-report` without creating
  a manual Execution. Review independence, exact result availability, Task pause,
  recovery priority, and concurrency remain core-controlled boundaries.

- Task launch now uses durable dispatch intent. `POST /tasks/{id}/executions`
  is retired and returns `410 Gone` with code
  `execution.manual_launch_retired`; use `POST /tasks/{id}/dispatch/launch`
  after preparing and allocating WorkUnits. The CLI replaces `task execute`
  with `task launch|pause|resume|cancel`, and MCP replaces
  `forge_start_execution` with `forge_launch_task|pause_task|resume_task|cancel_task`
  plus `forge_get_task_dispatch` and `forge_request_rework`.
- Remove `ExecutionPurpose` from REST, MCP, CLI, DTOs, generated web types,
  events, and active persistence. V142 preserves historical values in
  `pr13_execution_purpose_history` and rewrites purpose-dependent triggers and
  views over Role, WorkUnit, Artifact, subject, and Wake facts. Execution
  responses now expose `work_unit_id` and `work_unit_version` instead of
  `purpose`.
- WorkUnit creation and update accept optional `execution_instructions`; when
  present, the dispatcher passes them to the assigned harness instead of the
  generic Task/WorkUnit prompt. An open WorkUnit with a completed result is
  `awaiting_acceptance` and receives no automatic retry.

#### Added

- Phase 1 of coordinator verification (API lane): validation catalog REST
  (`GET|POST /projects/{id}/validation-checks`, `POST /validation-checks/{id}/retire`),
  read-only `GET /tasks/{id}/validation-check-requests` and
  `/validation-comparisons`, human decisions (`GET /tasks/{id}/human-decisions[/{decision_id}]`,
  `POST .../answer` with `expected_version`), Gate policy schema 2 with
  `required_checks`, four read-only MCP tools, and public SSE events
  `task.validation_check_requested|completed`, `task.validation_comparison_recorded`,
  `task.human_decision_requested|answered|closed`. `ValidationRunResponse` and
  coordination request responses gain additive fields. Contract:
  `docs/plans/coordinator-verification-and-pr-loop.md`.
- Phase 2 of coordinator verification (API lane): GitHub SCM credential
  connection and repository credential references; PR feedback policy,
  task-wide feedback/rework/action reads, human approval/rejection routes,
  three read-only MCP listing tools, and public PR feedback/rework/action SSE
  projections. API coverage and focused workflow steps are added; local Cargo
  and web checks were not run under the phase's validation rule. Contract:
  `docs/plans/coordinator-verification-and-pr-loop.md`.
- Add an optional Project DAG for work packets, typed proposals with source
  provenance, explicit owner/admin batch authorization, deterministic dependency
  admission, and bounded Project Copilot tools for free-form interpretation and
  commit-pinned repository text. Applying a proposal creates or maps Tasks but
  does not authorize their dispatch. `project.plan_changed` SSE notifications
  expose only the Project ID and trigger an authorized graph refresh. Partial
  Task imports remain blocked with `plan:apply_incomplete`; retries retain the
  proposal's original graph version and idempotency key, and stale proposals
  require refresh and review. Task coordination grants minted for a batch stay
  scoped to it; the generic Task turn route returns
  `409 project_plan_batch_inactive` for those grants, including after batch
  revocation or completion. A fresh explicit Task coordination authorization
  restores the standalone request path. The coordination overview exposes the
  exact batch scope and suppresses generic `can_request` for batch-bound grants.
  Increasing `max_turns` does not mint a generic turn or change authorization
  version: the scheduler retries only the exact budget-exhausted Task in a
  running batch after revalidating its grant, team, budget, and prerequisites.
  The Task detail quick action adds eight coordinator turns only; quality and
  rework limits remain separate and individually editable.

- Add the Task coordination model: versioned Task authorization (`manual`,
  `proposal`, `prepare_and_execute`), a read-only Agent coordination turn over
  the existing Orchestrator wake/receipt machinery, inspectable
  `work_unit_plan` Artifacts, exact-digest Human approval, and atomic idempotent
  materialization of WorkUnits, dependencies, review subjects, and Artifact
  inputs. V158 preserves every existing Task as `manual` and adds no
  retrospective turn.
- Add structured Task quality requests (`delivery_correction`, `plan_revision`,
  `specialist`, `human_decision`) with category-specific targets, global
  budgets, versioned resolution, and a single durable intervention circuit for
  Humans and live Project Copilot runs. V159 adds the additive records.
- Add a durable quality budget of four requests per exact source
  chain, shared across category and target-role changes. Detect pending-role
  A→B→A cycles and persist the Human escalation reason, request IDs, and exact
  TaskRole IDs in `TaskQualityRequestResponse.quality_route`. V161 backfills
  route accounting without changing historical request states; the separate
  eight-round exact rework limit is unchanged.
- Prepare ready repository workspaces for already assigned, authorized plan and
  quality scopes through the existing WorkUnit service. Materialization replay
  retries preparation and launch without duplicating WorkUnits; the UI exposes
  recovery for a materialized plan whose dispatch is still idle.
- Supply typed action shapes to event-driven Orchestrator turns so the harness
  does not have to guess the existing output contract.
- Acquire SQLite write locks before reading mutable Execution, review-subject,
  harness-session binding, event checkpoints, and Orchestrator attempt state, preventing WAL
  read-to-write upgrade failures during concurrent dispatch and recovery.
- Make coordination authorization event deduplication version-specific and
  preserve a quality request's advanced state when its informational Handoff
  is attached after a concurrent consumer update.
- Add REST, MCP, CLI, and SSE coordination contracts, including
  `forge_get_task_coordination` and the `forge-ctl task coordination` commands.
- Add `GET/POST /tasks/{id}/dispatch*` Task launch, pause, resume, and cancel
  operations, a read-only preflight with per-WorkUnit blockers, and
  `POST /work-units/{id}/workspace` for explicit repository preparation.
- Add `POST /tasks/{id}/rework` and `forge_request_rework` for one idempotent
  correction plus new-review round from an exact request-changes ReviewReport.
  V143 adds bounded rework receipts and exact result/review subject relations.
- Add a Project Copilot available throughout the Project UI, with an explicitly
  assigned harness-bound Agent, durable conversation and Project management
  runs. The local runner advertises only harness adapters with per-run native
  tool restrictions and a revocable, run-scoped Forge MCP connection. The UI
  selects Agents owned by the Project owner; an Agent without a host pin
  resolves the authorized local embedded host at admission and the run
  snapshot freezes it. Agent creation now defaults to automatic host
  resolution, while administrators can still pin an existing Agent to an
  available host through editing, REST, or the CLI. WorkUnit management tools
  reuse domain services, preserve TaskRole eligibility and record the acting
  Agent. Forward migration V139 preserves existing Tasks and historical Agent
  data.

- Add `GET /api/v1/projects/{id}/copilot/runs/{run_id}/logs` and a Harness
  trace section in the Copilot panel. It exposes the run's redacted JSONL
  harness events, including reasoning, tool, session, output, and error events,
  and refreshes while the turn is active.
- Remove Task classification and Task-level read-only settings from the UI,
  persistence, REST, and MCP contracts. Eligible Agent Executions receive a
  `repository_write` WorkspaceLease; Task type and read-only columns are
  removed by additive migration V138 while the remaining Task data is kept.
  REST task creation and listing no longer accept or expose Task modes, and
  historical Project Release snapshots no longer expose their frozen task
  classification.
- Discover harness model options on the authorized online daemon that owns the
  CLI configuration. Model catalogs are suggestions, not execution entitlements;
  users can enter provider-specific model IDs supported by their harness.
- Use installed harness and optional Claude Code Router executables for
  execution and discovery. Forge does not download or pin their npm package
  versions. Remove baked-in model catalogs from adapters; use each harness's
  native catalog command, and report when it does not expose one. Claude Code
  Router profiles can be selected explicitly for installed profile-based CLIs;
  the legacy direct `ccr code` invocation remains available without a profile.
- Discover OpenCode V2's installed model catalog and per-model variants. The
  selected variant is passed through the installed CLI's native `--variant`
  option; Forge does not supply a generic reasoning ladder.
- Discover Claude Code's installed `--effort` choices from its CLI help and
  expose the per-Agent Effort setting in creation and editing. The selected
  value continues to use Claude Code's native `--effort` flag.
- Render Task descriptions as sanitized Markdown and let users edit a Task's
  concise title and Markdown brief from its detail page. Long pasted titles can
  be moved into the description with one action.
- Replace separate Task title and description inputs with one Markdown brief.
  Forge derives the title from an optional first-level heading or the first line.
- Add a Task Artifact browser that renders inline Markdown, shows exact Artifact
  IDs, and passes a selected Plan Artifact into the next Execution.
- Explain that Forge WorkUnits scope Task Executions and are distinct from
  domain work packets; clarify repository Workspace preparation and explicit
  integration for planning-only Tasks.
- Add Project worker defaults in Project settings. Owners and admins can set
  default Task roles, coordination modes, and Human or Agent members. New
  ordinary Tasks and subtasks copy these defaults transactionally; existing
  Tasks remain independent. Human defaults require Project membership, and
  Agent defaults require ownership by the canonical Project owner.
- Add `GET` and `PUT /api/v1/projects/{id}/task-role-defaults` with optimistic
  version checks. Issue integration's explicit `default_implementer` joins the
  copied `implementer` role when present instead of creating a duplicate.

#### Security

- Redact credential-like query parameters from MCP configuration responses, reject foreign-origin and tokenized installed URLs as unusable, reject symlinked configuration files, require Project admin for Project MCP config reads/writes, and require a server administrator for `user`/`local` MCP config scopes.
- Reject reusable JWT, PAT, OAuth, and daemon credentials in `?token=` on REST, MCP, and daemon WebSocket routes. Bearer Authorization is the only reusable credential transport. The browser SSE endpoint now requires a 30-second, single-use ticket from `POST /api/v1/events/ticket`; terminal WebSocket attach tokens remain short-lived and single-use.
- Resolve current durable account authority on every JWT, PAT, OAuth MCP, and refresh authentication path. Deleted users are rejected, and a degraded administrator loses `is_admin` immediately instead of retaining a frozen claim until token expiry. OAuth MCP access tokens are marked and rejected as general REST access tokens.
- Run the container as unprivileged UID/GID `10001` and fail closed on unapproved root-owned `/data` volumes. Existing root-owned data requires an explicit one-time `FORGE_MIGRATE_ROOT_OWNED_DATA=1` migration; workspace mounts are never recursively rewritten.
- Revalidate terminal WebSocket authority on attach, before every input/resize operation, and every five seconds while idle. Membership removal or account deletion now rejects the next keystroke immediately and closes the socket. Agent/orchestrator/Execution admission now requires the Agent owner's current Project membership instead of canonical owner equality alone.
- Never write literal Bearer tokens into project/local MCP client configurations. `forge-ctl mcp install` writes the client's environment-reference syntax instead (`${VAR}` for Claude, `${env:VAR}` for Cursor, `bearer_token_env_var` for Codex), fails closed when the referenced variable is unavailable, and writes `user`-scope configs with `0600` permissions.
- Write Claude Code MCP configuration to the locations and structures Claude Code actually reads: project `.mcp.json` at the project root, local `~/.claude.json` under `projects[<canonical project path>].mcpServers`, and user `~/.claude.json` under top-level `mcpServers`. Install/uninstall preserve all foreign keys, other projects, and other MCP servers. The Project-scoped API requires `project_id` for Claude local scope so it can key the canonical project path or fail explicitly.
- Apply descriptor-relative `O_NOFOLLOW` reads and writes to `forge-ctl mcp` configuration for Claude, Codex, and Cursor. A symlinked final file or intermediate directory fails closed without creating or modifying files outside the configured cwd/home root; missing destinations are created with `0600`.
- Require `project_id` for Project-scoped `/api/v1/config/mcp` calls before resolving any path, and resolve MCP configuration through directory-descriptor traversal that rejects symlinks in intermediate directories and the final file. Writes use `O_NOFOLLOW` and private file modes.
- Require authenticated account ownership for daemon registration and Agent routing. `global` daemon visibility no longer grants cross-account execution; ownerless historical daemons remain preserved and ineligible for ordinary accounts. The embedded host shell is restricted to an administrator's Agent and, when the daemon has a verified owner, to that same administrator account. This intentionally breaks implicit multi-account daemon sharing.
- Require an automatic Orchestrator Agent and its Task Project to share the same owner account. `global` Agent visibility continues to support discovery and TaskRole membership without granting use of another account's Agent daemon; the check runs at Execution admission and again in the transactional Provider Start claim. Cross-account Agent execution grants are not implemented.

#### Documentation

- Removed the retired Main Agent, Project Agent, and Project OS skills from active
  Codex discovery. Their history remains in Git.
- Classified `docs/spec/` as historical planning evidence, repaired its index,
  and marked retired or never-shipped proposals. Added a migration ledger index
  and historical banners so authoring-time status text is not read as current
  behavior.
- Documented the container identity, root-owned volume migration, loopback
  default, and public-exposure requirements in `docs/deployment.md`.
- Rewrote the product entry points and current architecture, REST/MCP/SSE, CLI,
  execution-log, contributor, agent-guidance, and release documentation to
  describe the post-PR13 implementation. The Getting Started guide now builds
  this repository and explicitly creates a WorkUnit before an Execution. It
  also documents the observed ambiguous WorkUnit-create error and warns callers
  to inspect existing WorkUnits before retrying.
- Marked ForgeAILab package/release references as upstream-owned. Updated the
  installer and Cargo repository metadata to point to AlRos14/forge; source
  builds remain the supported installation path until this fork publishes a
  verified release. No product rename was selected or applied.

#### Fixed

- Formal review Executions (`formal_review` capability) may bind to the Task
  integration workspace to review the exact integrated result before merge;
  other Executions remain barred from it on WorkUnit Tasks (V170).

- Merge-readiness currentness checks use the exact producer Execution's frozen
  `formal_review` capability for ReviewReports from custom TaskRoles, matching
  Gate evaluation and formal review admission.

- Backported the upstream SQLx SQLite dependency-range fix to 0.8.6 and updated
  the bundled SQLite binding to `libsqlite3-sys 0.39.1`, resolving
  `RUSTSEC-2026-0459`.
- Coordination materialization now revalidates the current authorization,
  revocation, team staleness, TaskLifecycle, dispatch pause/cancel, Project
  write authority, and expected team digest inside the same `BEGIN IMMEDIATE`
  transaction as the WorkUnit inserts. V160 marks the coordination authorization
  stale on every TaskRole, capability, or membership mutation, and Provider
  Start rechecks the exact coordination request, coordinator, revocation, and
  team state under its own write lock.
- A coordination wake and its `task_coordination_request` now commit in one
  transaction. Replay repairs a missing link from the durable event identity and
  the dispatcher fails closed instead of degrading a coordination turn to
  generic orchestration.
- Replaying a recorded intervention resumes its effect instead of returning a
  `recorded` row. Instruction messages use a deterministic intervention-derived
  ID, and all other effects keep their intervention-derived receipt, so a crash
  before or after the effect converges to one applied intervention. A cancel
  interrupted between the TaskLifecycle transition and its dispatch receipt
  skips the already-committed transition and records the pending receipt with
  the current versions instead of conflicting with the original receipt.
- Quality requests now have a durable consumer: delivery corrections follow the
  exact ReviewReport → rework receipt → next review chain, never another
  report's correction, and only exact rework corrections are linked. A
  correction is resolved only by an independent review `pass`, never by
  technical completion alone. Specialists receive linked WorkUnits; plan
  revisions open a coordination turn; resolution records exact evidence.
  Quality-linked WorkUnits complete technically after their Execution finishes
  without converting that completion into review approval. A reviewer Execution
  can open the same request through `create_quality_request_as`, and REST/MCP
  accept an optional `source_execution_id` that attributes a ReviewReport
  request to that exact Execution with `formal_review` authority.
- Coordination materialization creates a durable review line and a
  WorkUnit-scoped `review_approval` Gate for each formal review subject. A
  materialized WorkUnit that depends on the review consumes the Gate and line,
  so it cannot start before the latest review verdict passes. Consecutive
  reviews (implementation → review → implementation → review) materialize in a
  valid dependency order instead of being rejected as a cycle, and a child waits
  for its deferred parent before insert. Automatic technical completion is
  fenced by a current non-manual coordination authorization without revocation
  or team staleness and only covers plan deliveries, exact quality-request
  corrections, or completed automatic-rework intents; historical/manual Tasks
  are unchanged. The exact authorization version, mode, revocation, and team
  staleness are revalidated inside the same `BEGIN IMMEDIATE` transaction that
  completes the WorkUnit and freezes its result, so a winning revocation or
  mode change leaves zero automatic effect. Completion freezes the exact result
  and advances the review line when the WorkUnit is a review subject.
- Quality-request budget consumption and request insertion are one transaction;
  replays and concurrent consumers consume no extra round. Handoffs use a
  deterministic request-derived identity and are no longer the effect authority.
- Formal review routing resolves the exact TaskRole and its `formal_review`
  capability instead of the literal `reviewer` name. Custom roles listed in the
  envelope's `allowed_review_roles` work in the guided flow.
- The plan dependency validator accepts a valid diamond and redundant transitive
  edges while still rejecting a real cycle.
- Replaying a coordination turn with the same idempotency key now compares the
  received brief digest, so a new objective under an old key returns the typed
  conflict instead of silently returning the previous request.

- V157 advances a correction's review line from the exact reviewed result even
  when another reviewer has since reported on that same result. Existing
  reports and review-line revisions remain immutable.

- Daemon generation retirement lets the harness finish cancellation cleanup
  before joining its execution. A timed-out cleanup fails closed instead of
  reporting a retired generation while provider processes may still run.
- Combined dependency/review cycles return the typed cycle conflict when
  rejected by the database guard.

- Automatic rework intents now link to the exact manual receipt when a human
  completes the same ReviewReport first. A concurrent Task pause leaves the
  intent pending for resume, while cancellation records a distinct terminal
  outcome. Escape from a portalled Select closes the Select without closing its
  surrounding Dialog.
- Run OpenCode Project Copilot turns against a private OpenCode server with a
  preflight session, so the per-run agent and MCP catalog are loaded before the
  real turn. The policy is written as a real config file so MCP `{env:...}`
  authorization is resolved, and runtime environment merging accepts a
  normalized null `env`. Accept the MCP `_meta` request field on `tools/call`.
  V140 recreates the Copilot domain-event guard against the frozen resolved
  host, so unpinned Agents can complete management mutations. Failed turns now
  remain visible next to the composer alongside the sending, running, and
  terminal state.
- Serialize Project owner additions, removals, and role changes inside
  `BEGIN IMMEDIATE` transactions. Caller, target, last-owner, and canonical
  owner state are re-read after the writer lock, so concurrent owner removal
  cannot leave a Project without a valid owner.
- Make `Project.owner_id` and its exact role-`owner` membership one invariant.
  New Projects create both atomically; removing or demoting the canonical owner
  transfers canonical identity to another current owner or returns `409
  last_owner`. Project reads, writes, and administration now require the exact
  membership representation; `owner_id` no longer bypasses a missing row.
  V135 repairs historical representation without assigning owners to ownerless
  Projects, and first-user bootstrap no longer claims them.
- Admin account deletion now transfers canonical Project ownership to another
  current owner, or rejects with `last_project_owner`. Last-admin demotion and
  deletion checks run inside the write transaction.
- Restricted the inherited npm and Homebrew publication jobs to their upstream
  repository, so a tag in AlRos14/forge cannot publish to third-party registries.
- Set a fixed loopback port for Makefile development to match the Vite proxy,
  and made the container bind to its published port 8080.
- Updated the Docker build manifest list and Rust 1.89 base so the post-PR13
  workspace and stable file-lock APIs compile in the published image.

- Preserve a remote Execution as running when its daemon reports an uncertain
  Start outcome, so the provider request is not treated as a definitive
  rejection or replayed.

#### Breaking

- REST, MCP, daemon command WebSocket, and SSE clients can no longer authenticate with `?token=`. Use `Authorization: Bearer`; EventSource clients must request `POST /api/v1/events/ticket`. `forge-ctl mcp install` writes a Bearer header instead of a tokenized URL, and legacy tokenized MCP configurations must be reinstalled. Project/local installs now require an environment reference; `--token` is accepted only for `user` scope, and existing project/local configs with literal tokens must be reinstalled. JWT payloads no longer carry `is_admin`; authorization reads the current user row.
- `/api/v1/config/mcp` with `scope=project` now requires a non-empty `project_id`. The previous cwd fallback is removed; callers must name the Project explicitly.
- Claude Code MCP configurations previously written to `.claude/settings*.json` were not read by Claude Code for MCP. Reinstall `forge-ctl mcp install` so project/local/user entries land in `.mcp.json` and `~/.claude.json`; the old settings files are left untouched.
- The container process runs as `forge` UID/GID `10001`, and Compose publishes to `127.0.0.1` by default. Root-owned existing `/data` volumes require the documented one-time migration or a manual ownership fix.
- Removing or demoting the canonical Project owner without another current owner returns `409 last_owner`. A canonical owner without its required membership fails closed until V135 or an explicit repair restores it.
- `db::PendingProviderStartFailure::Resolved` and
  `db::RunningExecutionFailure::Failed` now hold `Box<Execution>` to reduce
  the size of these public enums. Consumers matching these variants must
  dereference the execution value.
- Follow-up Execution requests now require `idempotency_key`. Repeating the same key and request replays the exact admitted child; using that key for different request content conflicts. A new authorized follow-up supplies a new key.
- Task Execution start now requires an explicitly allocated WorkUnit and expected WorkUnit version. Task-level Agent/role selection and Task-level Start are retired; repository Executions use the exact WorkUnit Workspace.
- Human Review start now uses only the explicitly supplied Workspace ID; `workspace_id: null` starts a Workspace-free Review and does not infer the Task integration Workspace.
- Plan PR13 removes legacy persistence after exact-history cutovers. TaskLifecycle replaces Task status/configuration, TaskRole/RoleMembership replaces singleton assignment, WorkUnit identity replaces Task-scoped workspace recovery and reset, and the old workflow, transition-log, task-move, Review, V081 Task Plan, and active native AgentSession runtime stores are retired. Exact historical rows and V099 migration provenance remain in dedicated history tables; ProjectRelease GET reads use self-contained snapshots.
- Non-repository Agent WorkUnits now execute in a stable isolated context without a Workspace or WorkspaceLease. They require an online embedded execution host and a supported local CLI adapter; unsupported remote host/provider combinations are rejected before a Running Execution is admitted. Orchestrator provider Start also revalidates its exact Wake attempt, membership, TaskRole policy, and Wake lease transactionally.
- MCP now returns a structured `execution_start_uncertain` error for a provider Start that may have taken effect, so callers can avoid an unsafe automatic retry.
- The obsolete Project OS API type graph is removed. The public historical ProjectRelease snapshot types remain, with no Charter, baseline, milestone, readiness, document, or decision runtime DTOs.

- Plan PR12 aligns public REST, MCP, `forge-ctl`, web, generated TypeScript, and
  SSE contracts with Architecture V2. Removed retired Main/Project Agent,
  Product Genesis, Agent Chat, Attention, Charter/baseline, milestone/readiness,
  workflow, legacy review, and native runtime endpoints and commands. Task
  responses and list filters now use TaskLifecycle and exact lifecycle
  versions; formal Review is an exact reviewer `review` Execution with its
  frozen subject and ReviewReport. MCP exposes target lifecycle, Gate, role,
  review, validation/evidence, and generic collaboration operations. Public
  SSE now uses an explicit typed projection over durable DomainEvents plus a
  small allowlist of safe runtime hints. Immutable Project Release snapshots
  remain read-only history. Issue integrations now use the accurate public
  `credential_env_var` name for the environment-variable key, return no
  credential value, and accept an exact `default_implementer` ActorRef that
  creates a TaskRole membership for imported issues; legacy state/singular-
  assignee configuration is rejected.
  Agent roster and availability responses rename `active_task_count` to
  `active_execution_count`, which counts only running Executions attributed to
  the exact Agent Actor, not active Tasks or RoleMemberships.
  Ordinary Task creation no longer applies `ProjectSettings.default_role_assignments`
  from historical Project rows. V130 preserves the exact old setting in
  migration history and removes it from active Project settings. Legacy
  state-driven lifecycle hook scripts and their EventBus emitter no longer run
  or block new Executions; generic durable Project hooks remain supported.
  REST and MCP Project lists now filter before pagination, and Project reads,
  mutations, and derived MCP resources enforce the authenticated user's
  Project authority. Reads retain owner/member/viewer visibility and public
  ownerless visibility; ordinary writes require owner/admin/member, while
  Project administration and sensitive configuration require owner/admin.
  MCP-created Projects record that Human as owner;
  Project-scoped MCP calls cannot cross into a different Project. MCP Agent
  registration binds the Agent to its caller, daemon pinning requires an admin,
  and non-admin Agent output omits daemon IDs and redacts sensitive config.
  REST repository/integration paths resolve their Project before access, Task
  and Execution paths resolve through the authorized Project, and notification
  reads/mutations plus Project-scoped MCP configuration use the same
  visible-Project set. Authenticated SSE
  streams now filter Project/Task events by caller visibility; operational
  status hints are admin-only. Historical Release snapshot reads share the
  Project visibility rule, including existing public ownerless Projects.
  Public visibility never grants write authority. Task creation and reparenting
  reject missing, cross-Project, self, cyclic, or unsupported nested parents
  before writing. Project deletion snapshots its exact authorized recipients
  before teardown and emits per-user invalidation hints without exposing
  membership data.
  Task parent links require the same exact Project and Repo; soft deletion is
  rejected while live subtasks remain, and delete/create/reparent serialize at
  the hierarchy boundary. Repo deletion is atomic when protected TaskLifecycle
  cascades reject it, preserving the primary-Repo selection and Task links.
  REST and MCP Agent rosters filter private Agents before pagination and page
  metadata; provider runtime projections also filter private Agents and Daemons
  before returning items or counts.
  Operator health now reports blocked state from TaskLifecycle, retry pressure
  from exact immutable retry receipts, and HarnessSession only from an
  Execution's explicit reference; it no longer projects transition-log retry
  counts, legacy task state, or `agent_session_id`.
  Removed the unused `public_search` server configuration and its environment
  variables with the retired chat tool; a saved top-level `public_search`
  setting is rejected during config loading.
  General naming and branding remain PR14.

- Plan PR11 retires Main Agent, Project Agent, Agent Chat cognition, Product
  Genesis, bespoke Agent actions/commitments/inbox/questions, semantic Agent
  memory writes, Attention dispatch, and Project OS authority. V118 preserves
  their historical rows, drops the V071 user/Project chat bootstrap triggers,
  records migration dispositions, and prevents new legacy writes or turn-job
  claims. Project Agent bindings no longer authorize Task membership or
  WorkspaceLease; only globally visible or Project-owner/member-owned Agents
  retain their existing TaskRole memberships. Ineligible memberships end with
  history preserved and no replacement Actor. New Task execution uses
  TaskRole/RoleMembership, Execution, Gate, and WorkspaceLease authority.
  Legacy REST writes return HTTP 410 `operation_retired`; retired MCP mutation
  tools return `operation_retired`. Safe historical reads remain until PR12,
  and this branch implements their assigned physical cleanup in PR13. The
  retired Task governance request field
  returns HTTP 410; normal Project and Task creation no longer requires Charter
  or baseline setup.

- Production CLI HarnessAdapter execution that uses the shared process-group
  boundary fails closed before spawning on non-Unix hosts, for both local and
  remote execution paths. Unix executions use an execution-owned process group
  and successful retirement verifies that the group is gone. This applies to
  CLI harness execution using this boundary, not every Forge execution path.

- Plan PR10 removes the Forge-owned Agent Host and keeps Main/Project Agent
  Chat messages, turn jobs, binding/profile provenance, and history durable.
  Current production HarnessAdapters cannot prove a no-filesystem boundary,
  so Agent Chat model invocation and native typed Forge operations fail closed
  until PR11 retires or migrates those verticals. Task Executions now keep the
  daemon selected at admission for Start, Resume, Cancel, and recovery; a
  missing frozen host fails closed rather than routing through a changed
  Agent binding. Execution credentials remain snapshot-bound, local-only for
  secret injection, and fail closed for remote credential-backed Start. The
  daemon CLI now stops reporting if its command stream exits or fails and waits
  for generation retirement on shutdown.

- Task progress is now owned by the aggregate `task_lifecycle` record. Legacy
  `task.status` is a one-way compatibility projection; old workflow states,
  gates, hooks, and reviewer verdicts cannot advance lifecycle. Existing rows
  migrate conservatively, with ambiguous review/custom states recorded as
  blocked migration audit entries. Gate results are immutable evaluations over
  exact policy revisions and inputs. Callers that used Task status transitions
  to run workflow hooks must use lifecycle-owned operations or wait for the
  PR12 public-surface migration. Manual workflow advancement and legacy
  review/hook recovery actions return `409`; `remaining_retries` is retained as
  an empty response projection until PR12 replaces that public field. The
  `reset_retry_window` member is removed from `RecoveryAction`; older request
  payloads fail decoding, and reopening exhaustion now requires an exact
  same-Task Proposal and approved Decision.

- Review decisions now come from an exact `role=reviewer`, `purpose=review`
  Execution and its immutable `review_report` Artifact. Task-level approve and
  reject review endpoints return `409`; callers start or select a Human Review
  Execution and submit the report to that exact Execution. `GET /tasks/{id}/reviews`
  and `GET /reviews/{id}` are projections of reviewer Executions, not legacy
  Review rows. Workspace-bound reports carry an immutable exact
  Workspace/base/head/snapshot subject. Current Human reviewer authority comes
  from active RoleMembership when its TaskRole exists; the legacy singleton is
  used only without that replacement authority. Deterministic checks are
  separate ValidationRuns with exact Evidence and no Actor. The Task
  `review_passed_at` response remains nullable for compatibility and is no
  longer a decision source.

- WorkUnit provenance now encodes Actor identity as a typed `ActorRef` and
  validates that the referenced Actor exists. V091 Actor provenance that cannot
  be resolved unambiguously remains visible as response-only `legacy_actor`
  data; new requests cannot create that legacy form.
- Exclusive operations on the Task integration workspace now use a durable
  per-Task claim. Other server processes receive a conflict while integration,
  final merge, publication, or another exclusive integration-workspace
  operation is active.
- A `merge_readiness` Gate may require only passing ValidationRuns and
  approving Decisions. Reviewer TaskRole snapshots are invalidated by role or
  membership changes. Gate creation commits its first policy atomically, and
  merge admission rechecks the exact current evaluation and source while
  holding the cross-process Task integration lock.

- Terminal daemon routing now requires a live WorkspaceLease and its exact
  Execution. Without one, a user-started terminal runs in the guarded local
  workspace; legacy workflow state and singular assignment no longer select a
  remote Agent daemon.

- An exhausted exact-failure retry budget now fences transitions back to
  `ready` or `active`, including board and recovery paths. A failed merge can
  re-enter rework only from the Blocked state caused by that exact merge
  operation. Automatic execution retry attempts now come from durable exact
  failure receipts instead of the legacy Task metadata counter.

- New Execution snapshots no longer write harness-native resume flags such as
  `resume_thread_id` or `resume_session_id` into config. Continuity is expressed
  by the existing `harness_session_id` relation and a runtime-only generic
  Start/Resume invocation. The HarnessSession relation remains the durable
  continuity authority; typed `harness_capabilities` records support evidence.
- Agent Resume now requires an explicit reusable `Execution.harness_session_id`
  relation. Historical `execution.agent_session_id` values remain readable as
  projections but cannot authorize Resume or be materialized into a new
  HarnessSession; re-execution starts a fresh adapter session. Forge-owned
  native/embedded Agent execution is retired. Historical native profiles and
  session rows remain readable, but starting them fails closed and never
  switches to another Agent, HarnessAdapter, account, or credential.
- Credential-backed Task Executions now resolve only the `credential_ref` in
  their immutable Execution snapshot. Local dispatch injects that exact
  credential into the in-memory harness invocation; remote daemon dispatch
  fails before Start until the daemon protocol can prove the same credential
  identity. Agent Chat pins its durable job profile and fails before launch
  unless its HarnessAdapter proves a `deny` / `no-filesystem` posture. Current
  CLI adapters do not expose that posture, so those Agent Chat jobs fail
  closed rather than receiving read-only filesystem access.
- Remote execution dispatch now requires a daemon that advertises the generic
  HarnessInvocation protocol. Older daemons are rejected before Start or Resume
  dispatch because they cannot guarantee fresh-start and exact-resume semantics.
  PR3 daemons also reject old-server execution payloads without the required
  generic `invocation`, so rolling upgrades require both sides to use PR3.
  Protocol negotiation and Start dispatch are pinned to one daemon connection
  generation; reconnect replacement during negotiation fails closed.
- Ordered fallback candidates must preserve the Agent's harness and
  identity-bearing native account. Generic command override channels
  (`env`, `base_command_override`, and `additional_params`) must also remain
  structurally identical because adapters may use them to select an account or
  native context. Cross-harness, account, or opaque command changes now fail
  before dispatch; select or reassign a separate Agent for that failover.
- Execution responses now expose additive `actor_ref`, `purpose`, and
  `harness_session_id` fields. New Executions persist a real Human or Agent
  principal and an explicit purpose; legacy `agent_id` and `agent_session_id`
  remain compatibility projections during the migration.
- Session follow-up and recovery now require an explicit reusable
  HarnessSession for new rows. Role/latest-execution inference is no longer a
  session authority; existing embedded `agent_session` runtime surfaces remain
  separate until their named migration.
- REST and MCP Task responses suppress stale `ResumeSession` recovery hints
  when the shared Execution/session authority cannot confirm reusable
  continuity; stored annotations remain unchanged.
- Task responses now include the additive `task_roles` multi-actor
  participation projection, and new `/task-roles` REST routes expose
  TaskRole/membership writes with optimistic concurrency. The legacy singular
  assignment fields remain compatibility-only during the additive migration.
- Execution log storage is now lossless across rotated gzip segments; clients
  must read the logical sequence through the execution-log API rather than
  assuming `logs_path` is one complete file.
- Account usage provenance distinguishes native Codex events from Cursor
  polling. Host-local quota identity includes the daemon/host that owns the
  credentials, while an explicit credential reference is required to prove
  cross-host sharing; wrapper paths are not account identity.
- `GET /api/v1/agents/{id}/usage` now returns nullable `account_key` and a
  `daemon_id` provenance field. Unpinned remote Agents resolve the newest
  execution-linked observation instead of using a synthetic shared account
  pool. The response also reports `manual_refresh_supported`; the current
  Agent runtime model reports it as false and the compatibility refresh endpoint
  returns `409 usage_refresh_unsupported` instead of probing an unrelated server
  account or silently returning an old snapshot.

- Task types now describe purpose and capability: `implementation`, `planning`,
  `discovery`, `review`, and `validation`. Hierarchy is represented only by
  `parent_task_id`; existing `task` and `sub_task` rows migrate to
  `implementation`, and `planning_task` migrates to `planning`.
- Reviewer agents must end with the server-owned `FORGE_RESULT` JSON contract.
  Legacy review verdict markers are no longer accepted.
- Planning now uses ordinary `purpose=plan` Executions and immutable generic
  Plan Artifacts. REST/MCP no longer write `Task.plan`, the plan endpoint is a
  read-only Artifact history projection (`artifacts`, replacing plan
  revisions/current checkpoint fields). Task/Execution response plan fields
  now expose Artifact projection where applicable; checklist progress is not
  attached to Execution summaries. The planner-specific approval, checklist
  gate, `Retry Planning` exception, and `FORGE_RESULT plan_ready` protocol are
  removed. Persisted workflow definitions ignore the retired checklist hook
  when resolved. Existing V081 rows remain as history; V098 migrates only rows
  with verifiable Execution/Actor provenance.
- Answering a historical V082 TaskDecisionRequest no longer resumes the
  planner. New Actor questions belong to generic collaboration Handoffs.
- Caller-supplied collaboration references are scoped to their owning Task
  before foreign semantic content, state, or corruption is loaded. Missing and
  cross-Task references are indistinguishable within each reference contract:
  resource references generally resolve as not found, while membership or
  derived-identity claims may use their uniform authorization or contract
  error. Same-Task stale lifecycle state and structural corruption continue to
  fail closed.

- Launching a task no longer offers a "Save changes to agent" checkbox on
  the launch dialog's model/reasoning/policy overrides. Those overrides
  remain execution-scoped (they only affect the run being launched); the
  side effect that silently PATCHed the agent's persistent defaults from the
  Task Detail launch flow is gone. Persistent model changes now live
  entirely in Agent Settings (`/agents`) — `ChangeModelDialog` also gained a
  real "Update model" path for CLI-harness agents there (previously they had
  no way to change their model at all from `/agents`; only the removed
  launch-dialog checkbox could touch it).

#### Fixed

- A successful repository Execution whose Harness omits `after_sha` now records
  the exact clean Workspace HEAD. If the Workspace remains dirty, Forge marks
  the Execution failed rather than allowing a WorkUnit to complete without an
  integrable result.
- Agent WorkUnit Execution admission now records an undispatched provider Start
  in the same transaction as the Execution, lease, and start event. The existing
  dispatcher resumes that exact Execution after an Agent is unpaused; a durable
  attempt receipt prevents duplicate provider effects across concurrent ticks,
  graceful shutdown, restart, and uncertain responses. Startup CrashRecovery and
  the heartbeat monitor preserve an admitted Start until its provider attempt is
  claimed. Daemon reports, disconnect recovery, and timeouts now distinguish a
  pending Start from an attempted external effect. Lost WorkspaceLease authority
  terminalizes only an Execution whose pending receipt is still unclaimed, while
  explicit Task cancellation still resolves pending work locally. V134 replaces
  the generic WorkUnit admission trigger error with stable cause-specific
  markers, so capacity is no longer reported for RoleMembership, WorkUnit,
  Workspace, dependency, or running-child denials.

- `DELETE /repos/{id}` now checks for associated Tasks inside its write
  transaction and returns `409 repo_in_use` while preserving the Repo,
  primary-Repo selection, and Tasks. Task-free Repo deletion still returns
  `204` and clears the primary-Repo selection atomically.

- WorkUnit integration failures and final TaskMerge failures now consume
  separate retry budgets. PullRequest publication first records the exact
  durable TaskMerge admission, PublishPr child, and provider intent in one
  transaction, then leaves lifecycle in `merging` while the provider owns an
  open PR. Exact Merged/Closed results finish that same admission; publication
  failure results are operation-scoped and replay-safe. A provider `Merged`
  result whose observed head differs from the admitted SHA remains recorded as
  `Merged` with a separate `head_mismatch` integrity classification; it blocks
  the Task without consuming automatic retry budget. Terminal legacy PR rows
  without an admission are archived before a new modern projection is created;
  active or unrecognized legacy rows remain fail-closed and cannot acquire
  retrospective authority. Retry-exhaustion replay rechecks the current blocked
  lifecycle and Task version, so a Task edit between authorization and effect
  does not strand the durable override. Generic operation APIs cannot create
  or finish remote TaskMerge rows, and stale-process cleanup skips a running
  PublishPr child while its remote TaskMerge is active. Exhaustion remains
  immutable and can be superseded only by an exact same-Task Human Decision
  that opens a scoped retry epoch. The unused
  `TaskService::unblock_task()` primitive was removed because it changed
  legacy blocked metadata without changing TaskLifecycle;
  clearing such metadata no longer publishes `task.unblocked` while the
  lifecycle remains blocked.

#### Added

- Plan PR4 adds generic, Task-scoped Artifact, Message, Handoff, Proposal, and
  multi-decider Decision records, with additive V090 persistence, atomic durable
  domain events, authorized `/api/v1` endpoints, and guarded Project teardown.
  Legacy vertical data remains authoritative until its named migration; no
  implicit dual-write or projection is introduced.
- External CLI integrations now run through one `HarnessAdapter` registry with
  explicit native/emulated/unsupported/unknown support per capability. Executor
  discovery includes additive `harness_capabilities`; winner capabilities are
  preserved in Execution and HarnessSession snapshots. No schema migration was
  needed.
- Generic Plan Artifacts survive Workspace cleanup and expose full Markdown,
  immutable Artifact identity, producer Execution/Actor, and digest through
  `GET /api/v1/tasks/{id}/plan`. Review evidence names exact Plan Artifact
  identities where available.
- Agent account-usage snapshots are available at
  `GET /api/v1/agents/{id}/usage`; Cursor refresh uses its interactive `/usage`
  command through a bounded PTY without starting a model turn, while Codex
  captures `account/rateLimits/updated` events.
- Independent reviews now use a fresh read-only session, immutable diff/plan/CI
  evidence, structured findings, and `pass`, `fail`, or `needs_human` verdicts.

- A downstream relationship record documents the operational fork, its
  intentional divergences, and how useful upstream changes remain integrated.
- Codex and Cursor execution options now discover their selectable models from
  their CLI harness (`codex debug models` and `cursor-agent --list-models`).
  Both retain bounded built-in fallbacks, preserve custom model ids, and only
  show reasoning controls that the selected harness explicitly supports.
- New endpoint `GET /api/v1/providers/{id}/usage` reports a provider entry's
  account usage (e.g. ChatGPT's 5h/weekly rate-limit windows) so the UI can
  show it on provider entries. Only ChatGPT-OAuth (Codex backend) entries are
  probeable today, via the Codex CLI's `GET /wham/usage` endpoint; every other
  entry — and any probe failure — reports `source: "unknown"` with a redacted
  `detail` message and no windows. Usage is never fabricated as 0%.
- Main Agent Chat turns outside an active Product Genesis session now carry a
  server-owned baseline operating skill (`forge.main.baseline/v1`). Previously
  a plain Main Agent chat could reach the model with no system prompt at all,
  so the agent had no idea it was running inside Forge. The baseline states the
  agent's identity, scope, and boundaries, includes the bounded portfolio
  projection, and is recorded in the turn's context manifest.

#### Changed

- Cursor's periodic `/usage` poll no longer runs inside an active Execution.
  Its PTY child can leave the wrapper's process group, so Forge cannot prove
  that it retired with the Execution. New Cursor Executions report no
  `account_usage` unless they produce a current observation; an older account
  snapshot is never attached as if it were current. Cursor execution routing
  now checks the configured executable without running `cursor-agent status`.
- Run observability no longer treats missing USD cost as `$0.00`. Subscription
  Codex and Cursor runs show account quota instead, and Turns counts harness
  protocol turns rather than `assistant` log rows in the loaded tail.
- Agent Settings now uses adapter discovery consistently when creating or
  editing CLI-harness agents. The same model picker is used in both flows;
  reasoning and execution-policy controls appear independently only when the
  harness advertises them, and policy choices are limited to the adapter's
  supported values. Agent metadata such as name and description can now be
  edited alongside harness defaults, and the roster detail no longer hides an
  execution policy merely because reasoning effort is configured.
- Redesigned the `/agents` page. The Agents tab is now a Runtimes-style
  master/detail: a searchable/filterable roster on the left, one agent's
  model, profiles, and bound scopes on the right — the inline session list
  and capability strips are gone (profiles are the unit of continuity users
  act on; session internals stay reachable from the chat context inspector).
  Changing a model is now one `ChangeModelDialog` flow (pick an
  already-published profile, or publish a new model on a provider entry) that
  replaces the old two-step "publish profile" + "select profile" dance, and
  can update a Main/Project Agent binding to the result in the same submit.
  The Bindings tab now always lists every project's Agent binding — including
  "Not configured" ones — instead of only rendering a Project Agent section
  when the page was opened with `?project=`; that param now just
  scrolls/highlights the matching project's card. Provider entries on the
  Providers tab show their usage window(s) from the new usage endpoint. The
  dead legacy `web/src/pages/agents/` UI (unreferenced since the federated
  agents rewrite) is deleted.
- Task Overview renders the full canonical Markdown plan immediately. Checklist
  projections remain operational signals on execution surfaces and workflow
  gates, not a second plan authority in the overview.

#### Fixed

- Large Cursor control prompts no longer pass through OS process arguments or
  the tracked worktree. Small prompts retain direct transport; large prompts
  use private randomized runtime files exposed through Cursor `--add-dir`,
  with Unix 0700/0600 permissions, RAII cleanup, and bounded stale cleanup.
- Daemon Codex rate-limit events and daemon-side Cursor quota polls now use the
  same execution-scoped usage persistence path as local execution. Observations
  retain execution, source, account, and host/daemon provenance.
- Workspace lease renewal no longer rejects a running execution solely because
  an unrelated Task description/metadata revision changed; authority-changing
  assignment (with explicit role-assignment precedence), repository,
  capability, lifecycle, and revocation checks remain enforced.
- Rotated execution-log segments retain one sequence across restart and
  relocation; incomplete compression files cannot hide readable history, and
  log tails are capped at 1,000 entries.

- Planner reruns now receive the latest canonical plan, rejected-plan feedback,
  and Task comments. Non-review `max_rejections` now permits that many revision
  runs instead of blocking the final permitted run, and an exceeded budget is
  checked before role dispatch, preventing a blocked Task mutation from
  invalidating a newly issued WorkspaceLease and creating a phantom failed run.
  Reset Retry Window on a planning gate now re-enters planning so the planner
  actually starts again; a failed planner run offers Retry Planning.
- Task detail and plan-artifact reads now enforce Project membership, returning
  the same `404` to authenticated non-members as an unknown Task.
- Plan capture rejects symbolic links and non-regular files, and Unix opens use
  `O_NOFOLLOW` so a final-component symlink swap cannot escape the Task artifact
  directory.
- Task intent-action POSTs now accept omitted, empty, whitespace-only, or JSON
  `null` bodies even when a client advertises `Content-Type: application/json`;
  the web client no longer emits that content type when it sends no body.
- A native Agent Chat session no longer wedges permanently after a failed
  turn ("Conflict: cannot accept a new turn over a non-terminal checkpoint").
  The embedded runtime synchronized its lossless context memory (LCM) before
  checking whether the turn completed, so a mid-stream provider failure
  immortalized disowned history in the immutable LCM store; every later turn
  then hit "LCM immutable sequence has a gap" during finalization and the
  checkpoint could never reach terminal. The runtime (bumped to agent-runtime
  `b3f966b`) now skips LCM sync on non-completed turns and self-heals an
  already-diverged timeline by truncating the orphaned provisional tail;
  migration `V079` narrows the LCM entry delete guard so that truncation is
  possible while entries covered by summary nodes stay immutable. Existing
  wedged chats recover automatically on their next turn.
- A spent provider usage window (e.g. ChatGPT's `usage_limit_reached` 429) is
  no longer retried until the turn deadline and reported as the misleading
  "turn limit reached". The transport maps it to a non-retryable
  limit-exhausted error with the reset horizon, and Agent Chat turn jobs
  record the structured error code `usage_limit`.
- Agents built on a ChatGPT OAuth login (the Codex backend) now work. Native
  turns send the backend's required request headers (`chatgpt-account-id`,
  `OpenAI-Beta: responses=experimental`, `originator`), and the native
  transport now surfaces non-2xx provider responses as typed errors — a 401
  triggers the provider's credential-refresh path instead of being parsed as
  an empty event stream.
- OAuth-backed OpenAI agents are no longer permanently reported as degraded.
  The connection health probe (`GET /models`) has no such route on the
  ChatGPT Codex backend; any authenticated non-401/403 answer from that
  backend now counts as a healthy credential.
- Failed native Agent Chat turns now record the underlying runtime error
  (e.g. "turn limit reached", an auth rejection) in the turn job and the
  server log instead of the opaque "native Agent Chat turn failed".
- Browser OAuth login no longer fails with `redirect_origin is not a
  configured trusted origin` when the UI is served by Forge itself. The
  trusted-origin list now includes the server's own serving origin (both
  `localhost` and `127.0.0.1` spellings for a loopback bind, and the
  `public_base_url` origin when configured) in addition to the configured
  CORS origins.
- After a device-code (or browser) OAuth login succeeds, the Providers tab now
  refreshes immediately. Previously the new provider entry was stored
  server-side but the UI kept showing "No providers connected" until a full
  page reload, which made the login look like it had failed.

## [0.8.0] - 2026-08-15

### Breaking

- Agent navigation is consolidated around one canonical `/agents` settings
  surface. `/agents/federated`, the legacy `/agents/new` and per-agent UI
  routes, and the Project-local `project-agent` settings tab are removed
  without aliases. Main Chat now sits directly below the Project switcher, and
  each Project's former Chat entry is now an Agent Workspace with a scoped
  Project-record editing rail.
- `PATCH /api/v1/projects/{id}` now requires the current Project `version` and
  increments it on success; stale edits return HTTP 409. This prevents the
  Project Agent Workspace and Project Settings from silently overwriting each
  other.
- Credential handle responses now include `credential_method` and `version`,
  and disconnect requires that version and returns a redacted provider
  revocation outcome. Migration V078 classifies every existing protected
  credential as `api_key` while adding encrypted renewable OAuth bundles and
  finite provider authorization operations.
- Provider entries are now separate from agents. The single-shot
  `POST /api/v1/embedded-agents/connect` contract (credential + model + agent
  in one call) is removed. Connecting stores a provider entry only:
  `POST /api/v1/providers` for API keys, or a provider authorization operation
  for OAuth (its response no longer contains `profile_id`, and
  `StartProviderAuthorizationRequest` loses its identity/model fields). Agents
  are created afterwards referencing the entry: `POST /api/v1/embedded-agents`
  (`credential_id` + `model`) for the direct runtime, or `POST /api/v1/agents`
  with the new optional `credential_id` for a CLI harness with dispatch-time
  key injection. `GET /api/v1/agent-providers` moved to
  `GET /api/v1/providers/catalog` and each credential method now declares a
  `runtimes` compatibility matrix; `GET/DELETE /api/v1/credentials*` moved to
  `GET/PATCH/DELETE /api/v1/providers*` with usage data and dependent-agent
  reporting. `forge-ctl embedded connect` became `forge-ctl embedded create`
  (`--credential-id`), and `forge-ctl embedded credential` became
  `forge-ctl embedded provider` with `add`/`rename` support. The web Agent
  Settings surface is reorganized into `Providers` and `Agents` tabs with a
  three-step agent-creation wizard.

### Added

- `forge-ctl embedded provider login` signs in to a provider with OAuth from the
  machine the browser runs on. It binds the provider's localhost callback
  locally and relays only the authorization code to Forge, so browser login
  works against a remote server; the PKCE verifier and the tokens never leave
  the server. `--method device` prints a code instead.

### Fixed

- Browser OAuth used the requesting web origin as the OAuth `redirect_uri`,
  which OpenAI's Codex client never accepts — it whitelists only
  `http://localhost:1455/auth/callback` (or `:1457`). Forge now issues that
  loopback callback and, when the browser is on the server's machine, binds the
  port itself for the length of the ceremony. `StartProviderAuthorizationRequest`
  gained `loopback_owner` (`server`/`client`, default `server`) and
  `loopback_port` so a client that already owns the socket can say so. Browser
  login from a non-loopback origin is now rejected up front with guidance
  instead of failing at the provider. Gemini keeps its operator-registered
  Forge callback route.
- Device-code logins (OpenAI, xAI) no longer require the caller's origin to be
  in `server.cors_origins`. They never redirect a browser, so the trusted-origin
  check applied only to browser OAuth; previously any origin outside
  `cors_origins` failed with `redirect_origin is not a configured trusted
  origin`.
- The ChatGPT authorization URL now sends `id_token_add_organizations=true` and
  `originator`, and no longer sends Google's `access_type`/`prompt` parameters.

- Server-owned provider capability discovery and guided authorization through
  `GET /api/v1/agent-providers` and short-lived
  `/api/v1/provider-authorizations` operations. Forge supports stable API keys,
  experimental ChatGPT browser/device login, experimental xAI device login,
  and configured Google OAuth for the documented Gemini API without importing
  provider CLI credential caches.
- Native OpenAI Responses, xAI Responses, and Gemini Interactions adapters now
  acquire renewable credentials through Agent Runtime's host-injected lease
  contract. Refresh is single-flight, encrypted token rotation is atomic, and
  Main/Project Agent sessions remain deny-all for filesystem access.
- `POST /api/v1/providers/{id}/test` runs a live connection test against a
  provider entry's API (one minimal authenticated request; refresh-aware for
  OAuth bundles) and returns `status`, `latency_ms`, a redacted `message`, and
  `checked_at`. Secrets and provider response bodies are never echoed.
- Adding a provider is now a four-step wizard (choose provider → choose
  authentication method → connect → verify). The verify step auto-runs the
  connection test, and every provider entry card gained a `Test connection`
  action.

### Changed

- Agent Settings is now three tabs: `Providers`, `Agents` (roster only), and
  `Bindings` (Main Agent binding, optional Project Agent binding, and the
  chat-scope list). Project deep links (`?project=`) open the Bindings tab and
  `?tab=` deep-links any tab. When the server is unreachable, each tab shows a
  single retryable error panel instead of one per section.

## [0.7.4] - 2026-08-14

### Breaking

- Coordination mutation and typed execution envelopes now reject unknown JSON
  fields instead of silently discarding them; callers must use the exact closed
  request shape.
- Product Genesis Project creation now requires an explicit user approval
  receipt bound to the exact Charter revision, canonical content/render
  digests, selected Project Agent revisions, and idempotency key. The typed
  `CreateProjectFromCharterApproval` operation consumes that single-use receipt
  atomically with Project/binding/Chat/Charter/handoff creation; a ready Genesis
  brief or the removed `product_genesis_session_id` field cannot bypass it.
  Existing Projects adopt through an explicit `legacy_unverified` Charter
  approval, and no `handoff_pending` state or compatibility alias is provided.
- Release-pinned evidence now has explicit shared-media retention semantics.
  Task media IDs, URLs, storage keys, metadata, and file bytes remain in place
  without moving or duplicating bytes or claiming an on-disk layout break.
  Deleting a Task removes its Task attachment/URL under existing policy, while
  a successful user-approved `Mxxx-rN` release pins the same asset through an
  authorized Project evidence URL. Evidence attachment availability is
  `available`/`quarantined`/`redacted`/`purged`; removing an attachment marks it
  purged, while ordinary garbage collection preserves assets referenced by
  active attachments or immutable release pins. V076 and the internal
  shared-media repository persist audited redaction/purge tombstones and the
  `evidence_unavailable` release overlay without rewriting an immutable release
  manifest. Project owners/admins may now use the explicit, audited
  `POST /api/v1/projects/{id}/media/{asset_id}/redact` or
  `POST /api/v1/projects/{id}/media/{asset_id}/purge` mutation with the current
  asset version, idempotency key, authorization action, and bounded reason;
  redaction blocks serving through the Project media URL and marks pinned
  release evidence unavailable, while the legacy Task media URL keeps its
  existing behavior while its Task attachment remains active. Purge also
  removes bytes, so neither former URL serves them; neither disposition rewrites
  the release manifest.
- Agents are stable account-owned identities with immutable, selectable
  profiles. The legacy profile-shaped Agent representation and
  `/api/v1/projects/{id}/agent-links` surface are removed. The approved
  replacement has one active Main Agent binding per account and exactly one
  active Project Agent binding per operational Project; Task Worker/reviewer
  assignments remain separate and cannot satisfy a chat binding.
- The general-purpose collaboration surface is replaced by one global Main
  Agent Chat and one Project Agent Chat per Project. Participant lists,
  addressing, responder policies, bounded rounds, arbitrary threads, and the
  corresponding REST/MCP/CLI/types/event surfaces are removed without aliases.
  The intended REST resources are `/api/v1/account/main-agent`,
  `/api/v1/projects/{id}/project-agent`, `/api/v1/agent-chats`, and
  `/api/v1/projects/{id}/agent-handoffs`.
- New migrations begin at V071; V059–V070 are never edited. The forward-only
  migration preserves legacy conversation/collaboration message IDs, ordering,
  ordinary bodies, provenance, runtime metadata, sessions, LCM/memory links,
  protected-content audit links, Task history, and turn-job state. Ambiguous
  binding inference becomes explicit `agent_setup_required`; a primary Worker
  is never promoted, and expired leases become finite retry/terminal states.
  V075 quarantines the retired Room/membership tables under `legacy_*`, remaps
  Room-scoped memory to Agent Chat scope, and rejects new Room authority rows.
  The Charter, Project artifact, milestone, release, and shared-media metadata
  for this change are in the forward-only `V076` migration; V001–V075 remain
  immutable and existing media bytes stay in place.
- Forge now builds its embedded host against Agent Runtime revision
  `a7075b1d2dd1cee05db63bc480ff46b0f97ec239` and requires Rust 1.86 or newer for
  that integration.

### Added

- Configurable, least-privilege `forge_public_web_search` support for Main and
  Project Agent Chat. The tool is omitted when unconfigured, performs only
  bounded unauthenticated HTTPS requests with redirect/proxy/DNS-private-host
  protections, labels result text as untrusted, and never materializes or
  persists search output as a user decision.
- Direct embedded-agent creation and protected provider connection in Forge,
  including immutable native profile revisions, safe health/capability output,
  explicit Main Agent Chat/Project Agent Chat/Task sessions, rotation
  continuity, and deny-all filesystem access outside admitted Task
  Worker/reviewer sessions.
- Approved Main/Project Agent Chat replacement contract with immutable
  messages, finite visible turn states, explicit provenance-linked handoffs,
  bounded retry/lease recovery, and atomic Project-Agent binding/setup
  behavior; implementation lands with the V071+ migration.
- Forge-owned Agent Runtime hosting with per-identity/per-scope Lossless Context
  Memory timelines, SQLite LCM persistence, protected checkpoints and
  credentials, context manifests, and authorized provenance inspection.
- Scoped semantic-memory ACLs and publication/supersession provenance,
  persistent inbox items and evidence-backed commitments, typed action policy
  envelopes, a durable domain-event ledger, Attention projections, and bounded
  Mission Control/Agent-detail read APIs and web views.
- REST, MCP, and `forge-ctl` operations for embedded connections, Main/Project
  Agent bindings and chats, handoffs, sessions, commitments, context, and
  Mission Control (the replacement surfaces land with the V071+ migration).

### Changed

- Context-manifest source projections now report whether pointer-backed Project
  references are stale and, when present, the current canonical revision. This
  is a read-time overlay; immutable manifest selection decisions and
  fingerprints are unchanged.

- Agent Chat and Task outcomes commit to the durable event ledger; the
  in-process event bus is a delivery and cache-invalidation projection, not
  wake-up authority.
- Existing CLI Task executors remain available, including Smith. Forge does not
  add a Smith-native embedded backend or depend on the sibling TUI; the direct
  backend composes Agent Runtime in the Forge-owned `forge-agent-host` crate.

### Fixed

- Successful Agent Chat retries now clear stale retry diagnostics, and typed
  Project Agent Task proposals inherit the Project's default review policy when
  they do not supply a per-Task override.
- Repository-capable claims reject Main and Project Agent identities before
  creating a worktree or branch, recover a Task branch left by an interrupted
  pre-worktree attempt, and reject a second running repository execution or
  follow-up before mutating Task state.
- HTTP request tracing records only the request path, preventing access tokens
  and other sensitive query parameters from being written to server logs.
- Smith-backed Agent Chat bounds admitted assistant output to 500 characters
  before chat-history, semantic-memory, and FTS persistence, preventing a
  verbose turn from amplifying every later CLI prompt.
- CLI-backed Agent Chat turns now pass the executor/config snapshot required by
  the shared adapter, Product Genesis closes when the handoff cites the Main
  Agent's response, and typed Task proposals reject unknown task types before
  persistence instead of surfacing a SQLite constraint failure.
- Running repository executions renew their scheduler-owned WorkspaceLease
  while the exact execution and authority bindings remain valid. Charter-backed
  Task creation derives omitted governance instead of failing mainstream
  clients, and the pre-baseline discovery/planning read-only lane now passes
  transactional execution admission.
- Charter-backed Projects can be deleted through a guarded transactional
  teardown without weakening immutable-row protections. Milestone projections
  accept typed check/evidence blockers, Project Agent definitions use canonical
  `Mxxx` keys, primary-pointer validation applies only to active milestones,
  and Project Agent readiness now computes a snapshot rather than emitting an
  unconsumed request.
- Nested artifact fields named `scope` no longer masquerade as authority
  overrides, while root authority fields remain denied. Approval and manual
  check idempotency keys are scoped to their operation, Project/account, and
  authenticated principal, with access checks before replay lookup.
- Approved Documents and canonical context-manifest pointers now project fresh
  state correctly. Closed Task proposal payloads are validated before action
  admission, and malformed payloads cannot become approved-but-unexecutable
  ledger entries.
- Shared-media cleanup isolates per-row/per-phase failures and checkpoints
  reconciled purges, so one poisoned asset cannot halt garbage collection or
  permanently pin the sweep to its first page.

## [0.7.3] - 2026-08-09

### Fixed

- Reviewer and auditor executions now restore the task worktree to its exact pre-review commit and remove untracked review artifacts on both embedded and remote runtimes, preventing accidental reviewer edits or auto-commits from entering the task diff.

## [0.7.2] - 2026-08-09

### Fixed

- Claude Code auditor verdicts are now read from Claude's nested assistant-message and successful-result log formats, preventing valid reviews from failing with `verdict marker missing`.

## [0.7.1] - 2026-08-09

### Fixed

- `forge-ctl login` now hides interactively entered passwords, restores terminal settings after success, failure, cancellation, or EOF, and directs non-interactive callers to `--password-stdin` instead of consuming piped input implicitly.

## [0.7.0] - 2026-08-08

### Breaking

- Saving a workflow (workflow template save or project workflow update) now requires an explicit `canonical_phase` on every state; definitions without phases are rejected with a field-level error naming the offending state. Existing stored workflows continue to load and run unchanged — only re-saves must add phases.

### Added

- `CanonicalPhase` (`backlog`/`ready`/`working`/`review`/`done`) as the product-wide grouping language: optional `canonical_phase` on workflow states with ordered fallback derivation for legacy definitions, an additive `canonical_phase` field on task responses (derived at read time, never persisted), and a `canonical_phase` filter on project task lists that composes with existing filters (`phase=done` includes cancelled tasks).
- `autonomous_v1` builtin workflow preset: one `worker` role owns plan → implement → self-test; no planning gate; Forge-run `ci_steps` validation gates review and a failure automatically resumes the same worker thread; review requires human approval with no auto-dispatched reviewer; merge states stay within the Review phase; worktrees are cleaned up on done/cancelled.
- Intent-oriented task action endpoints: `POST /api/v1/tasks/{id}/{start|pause|resume|submit|request-changes|approve|cancel}` resolve the project workflow to the correct transition without clients hardcoding state names; unavailable actions return a structured 409 with `available_actions` and `reason`. The raw `/transition` endpoint is unchanged.
- Typed transition actor (`Actor`: User/Agent/System) replaces string-prefix actor checks throughout the engine, services, API, and MCP server. Audit log strings are format-compatible.
- Product terminology adapter in the web UI: user-facing copy now says Run (execution), Runtime (daemon), and Phase; routes and API names unchanged.
- Legacy workflow/DB compatibility fixtures with schema-parity regression tests, seeding future migration tests.
- Smith agents forward `reasoning_effort` to the CLI as `--effort`. `SmithConfig` gains an `effort` field, populated from the agent record like `model` already is; when the agent sets no `reasoning_effort`, no flag is emitted and behavior is unchanged. Requires a Smith build that accepts `--effort` — older Smith releases select effort only through a named profile or `SMITH_REASONING_EFFORT`.

### Changed

- Attribution fixes from the typed-actor refactor: human review approvals/rejections and MCP-initiated transitions are no longer audit-logged as `system`; claim hooks attribute the actual assignee. `AgentOnly` workflow hooks now match all system components, so the dependency gate applies to dispatcher-initiated launches. Human review rejections now record `rejection: true` and count toward the review retry budget. Display values: `system:daemon` → `system:executor` (execution `stopped_by`), `system` → `system:workflow` (recovery `blocked_by`).
- The task list `status` filter accepts custom-workflow state names instead of only built-in statuses.

## [0.6.1] - 2026-08-08

### Changed

- Smith execution options are now discovered from the user's `~/.smith/config.toml` — configured models, main-enabled profiles with their provider/model pairings, and provider names — instead of a hardcoded model list. Hosts without a Smith config discover empty lists.
- Bumped managed CLI pins: `@anthropic-ai/claude-code` 2.1.220 → 2.1.226, `@openai/codex` 0.146.0 → 0.147.0. `@musistudio/claude-code-router` stays on 2.0.0: v3 replaced the `ccr code <args>` pass-through with profile-based invocation and needs its own adapter rework.

## [0.6.0] - 2026-08-07

### Added

- First-class support for `Smith` (`smith`) CLI agent executor across `executors`, `cli-adapters`, embedded daemons, MCP tool descriptors, database migrations, and the web UI.
- Executor fallback chains: an agent's `config_json` may declare ordered `fallbacks: [{executor_type, config}]` candidates (e.g. multiple Smith provider profiles, or a cross-CLI fallback). Both the embedded path and remote daemons dispatch through a `FallbackExecutor` that advances only on structured availability failures (quota exhaustion, missing CLI, failed auth), keeps in-memory per-account cooldowns, aggregates token usage across attempted candidates, and logs every hop to the execution's JSONL log. The Smith and Claude Code adapters classify quota/auth signatures from structured stream signals only.
- New `FailureKind::ExecutorUnavailable`: when every candidate is unavailable, the task defers dispatch to the structured retry time **without consuming the execution retry budget** (transient), or blocks for manual reconfiguration (permanent). The generated `FailureKind` TypeScript union gains `'executor_unavailable'`.
- Daemon protocol: `ExecutionTerminalNotification` gains optional `failure_class`, `retry_at`, `resolved_candidate`, and `route_attempts` fields (additive — older daemons degrade to generic executor-failed handling).
- Session resume is now candidate-identity-aware: follow-ups promote the parent execution's winning candidate when it is still routed, and a candidate switch (including a different Smith profile on the same executor) starts a fresh session instead of replaying another account's session id. Smith executions now inject `resume_session_id` on follow-up like Claude Code/Cursor.

### Fixed

- Cancelling a shell execution now always SIGKILLs the whole process group after the grace period. Previously, if the direct child died to SIGTERM while a TERM-ignoring descendant survived, the escalation was skipped and the execution stalled until the descendant exited on its own (deterministic on Linux).
- Playwright smoke tests in CI use the container's bundled Chromium instead of requiring a Google Chrome install; local runs still use the `chrome` channel.

## [0.5.0] - 2026-08-03

### Breaking

- Replaced `PUT /api/v1/tasks/{id}/position` and its `PositionRequest`/`PositionResponse` types with the atomic, versioned `POST /api/v1/tasks/{id}/move` command. Project task-list pages now include `board_revision`; board clients must submit both that revision and the moved task's version.
- Board status moves now publish the canonical `task.moved` SSE event instead of a `task.status_changed` event for the direct move. The payload includes operation identity, old/new status and position, resulting task and board versions, and requested neighbors.

### Added

- Persisted project board revisions and idempotent move-operation records, with transactional neighbor validation, position renormalization, actionable concurrency conflicts, and replay of completed operation IDs.

### Changed

- The production web client now lazy-loads route screens and editor-backed dialogs, and the server Brotli/gzip compresses eligible responses while retaining immutable cache headers for hashed assets.
- Updated the Forge-managed Codex CLI to 0.146.0 and Claude Code CLI to 2.1.220. Adapter discovery now advertises the current GPT-5.6 and Claude 5 model families plus model-specific reasoning choices, including Codex `max`/`ultra` and Claude Code `xhigh`/`max`/`ultracode`; Gemini discovery now includes its stable model aliases and current Gemini 3.x catalog, and the web selectors filter effort choices for the selected model.

## [0.4.0] - 2026-07-03

### Changed

- Task interruption kinds are now a closed, typed vocabulary (`FailureKind`): `Task.blocked.kind`, `Task.failed.kind`, the blocking annotation `type`, and the `task.blocked`/`task.failed` event payloads carry an enum value instead of a free string. Wire values are unchanged for all known kinds; the generated TypeScript types narrow from `string` to the union. Classification of recovery actions now depends only on the structured kind — rewording a reason/message no longer changes which actions are offered.
- Migration `V056__normalize_failure_kinds` renames legacy aliases in existing rows (`retry_budget_exhausted` → `retry_exhausted`, `crash` → `executor_failed`, `hook_failed` → `before_work_hook_failed`) and adds a structured kind to rows that were previously classified only by their reason phrasing. Unmappable kinds are preserved and render as info-only interruptions with no recovery actions.
- The web client no longer infers gate rejection semantics from workflow state names (`*_failed` suffixes). Reject buttons appear only when the workflow declares a `reject`/`fail` trigger edge or `gate_config.reject_target`; workflows relying on naming conventions must declare the edge.

### Added

- Notifications for hard task failures (`task.failed`) and for crash-recovery or agent-timeout states that need manual intervention (`task.recovery_required`). Graceful-shutdown recoveries auto-resume at startup and are not notified; user-initiated recovery actions are not echoed back as notifications.
- Failed lifecycle-hook details (command, exit code, stderr/stdout tails) now surface in the `workflow_exception.failing_step` summary, so the recovery panel shows them wherever it renders.

### Changed

- The task board modal now renders the same actionable recovery panel as the full task page, driven by `workflow_exception`. Failed tasks were previously a dead end in the modal (message with no actions); they now offer Restart Task / Cancel Task. `TaskBlockingBanner` is reduced to an informational fallback for interruption states without recovery actions.
- Failure severity colors are no longer inverted in the task UI: hard failures render red, recoverable blocked states amber.

### Fixed

- A hard-failed task with a leftover blocking annotation no longer offers retry/resume actions that the server rejects with 400: `failed_json` now supersedes the annotation in the derived `workflow_exception` (offering only Restart/Cancel), and `fail_task` clears the stale annotation at write time.
- The recovery panel no longer shows two "Cancel Task" buttons when the backend action list also contains `cancel_task`.

## [0.3.0] - 2026-07-02

### Added

- `DaemonReportRequest.active_execution_ids` — optional list of execution ids the reporting daemon is currently running. When present, the server reconciles stale server-side running executions owned by that daemon. Long-running daemon processes (`forge-daemon`, `forge-ctl daemon start`/`link`) claim their active set from startup onward; finished ids linger in reports for 120s so in-flight completions are never reconciled away.
- New execution stop reason `daemon_disconnected` and SSE event `execution.daemon_disconnected`, emitted when the server interrupts an execution whose remote daemon went away (120s disconnect grace via the heartbeat monitor, or immediately when a restarted daemon reports without the execution).

### Fixed

- Executions on a dead or disconnected remote daemon are now failed promptly with `stop_reason = daemon_disconnected` instead of waiting for the 300s activity stall timeout and being mislabeled `execution_stalled`. Failed executions follow the normal retry budget before blocking the task.
- The shell executor now honors `command`, `args`, and `env` from the agent config snapshot (previously silently ignored; empty configs keep the `sh -c <description>` default). Cancelling an execution whose process already finished is a no-op instead of an error.
- The heartbeat monitor no longer routes stall-cancellation of remote-daemon executions through the embedded executor.

## [0.2.0] - 2026-07-01

### Breaking

- Removed REST endpoints that had no consumers (web, CLI, or MCP): the legacy non-state-scoped gate decisions `POST /api/v1/tasks/{id}/gates/approve` and `/gates/reject` (use the state-scoped `/gates/{state_name}/approve|reject`), `GET /api/v1/tasks/{id}/conflicts`, `POST /api/v1/tasks/{id}/conflicts/abort`, `POST /api/v1/tasks/{id}/rebase`, `GET /api/v1/runtimes` and `/runtimes/{id}`, and the bare `GET /api/v1/workspaces/{id}` (`/workspaces/{id}/diff` remains).
- Removed the `override` field from `TransitionTaskRequest`; it was never read — user routing auto-escalation applies unconditionally, so observed behavior is unchanged.
- `forge-cli`'s build script now skips the frontend build only when `FORGE_SKIP_WEB_BUILD` is `1`/`true`/`yes` (previously any value, including `0`, skipped it).

### Added

- The JWT signing secret is now configurable via `server.jwt_secret` in the config file or `FORGE_JWT_SECRET`; when unset, Forge generates a random 32-byte secret on first start and persists it to `<data_dir>/jwt_secret.bin` (mode `0600`). Bcrypt cost is configurable via `server.bcrypt_cost` / `FORGE_BCRYPT_COST` (default 12).

### Changed

- User-initiated task transitions on subtasks now resolve against the project workflow, fixing rejections such as `state 'review' is not defined in workflow` when dragging a subtask to a state the board offered. Users may route a task to any defined workflow state, overriding missing-edge and system-only routing restrictions; content guards still apply. Override transitions are audited as `triggered_by = "user:override:<source>"`.

### Fixed

- Updated the Rust lockfile to pull patched `quinn-proto` and `anyhow` releases so `cargo audit` passes for the 0.2.0 release.

- User moves no longer fail with `state '<name>' is not defined in workflow` from downstream layers: the workflow is resolved once per transition and threaded through hooks and cascades; all undefined-state errors now enumerate the defined states. Any user move that changes state cancels in-flight executions, and parking a task to backlog keeps its agent assignment without relaunching.

- The false "Recovered after server restart" banner: crash recovery now annotates only tasks whose running execution it actually cancelled, skips user-assigned tasks, and clears stale recovery banners automatically at startup.

- Production servers previously signed session JWTs with a hardcoded development secret at bcrypt cost 4; they now use the configured or per-install generated secret at cost 12.

- Fixed memory search pagination so cursors follow the result ordering, escaped punctuated memory search input before passing it to SQLite FTS, and made review/execution/conversation memory indexing idempotent by source reference.

## [0.1.11] - 2026-06-08

### Added

- Memory layer: a new append-only `memory_item` store (FTS5-indexed) that automatically captures execution summaries, reviews, task comments, failure/hook-error transitions, and conversation messages as searchable, project-scoped, attributed memories.
- New REST endpoint: GET /api/v1/projects/{id}/memory/search — project-scoped layered memory search with pagination
- New REST endpoint: GET /api/v1/memory/{id} — memory item retrieval by id
- New MCP tool: forge_memory_search — project-scoped memory search with injection-guard wrapper
- New MCP tool: forge_memory_get — memory item retrieval by id
- New REST endpoint: POST /api/v1/memory/backfill (admin) — backfill memory index from existing data
- New CLI command: forge-ctl memory backfill
- Effective prompt preview: GET /api/v1/tasks/{id}/prompt-preview (read-only, no dispatch), MCP tool forge_preview_prompt, and CLI forge-ctl task prompt-preview

### Changed

- Prompt contracts v2: all default prompt builders updated with managed-execution contract, explicit role boundaries, structured handoffs (coder family), and structured reviewer findings. Builder ids bumped: coder_implementation_v1→v2, coder_review_fix_v1→v2, coder_merge_fix_v1→v2, reviewer_default_v1→v2, planner_default_v1→v2, generic_default_v1→v2.

### Fixed

- Task comments created through the REST API were not indexed into the memory layer because the handler bypassed the indexing service path; user comments now route through `TaskService::add_user_comment` and are indexed.
- Codex executor model list now advertises currently supported models (gpt-5.5, gpt-5.4, gpt-5.4-mini, gpt-5.3-codex-spark); removed stale entries (gpt-5.3-codex, gpt-5.2-codex, gpt-5.1-codex-max, gpt-5.4-fast) that the current Codex CLI rejects.

## [0.1.10] - 2026-06-06

### Fixed

- Daemon command-stream disconnects now mark the daemon offline immediately, server startup clears stale external daemon online state, and command-stream heartbeats refresh last-seen state while the daemon remains connected.
- Task and workspace diff endpoints now compare against the workspace branch's merge base instead of the moving default branch, so unrelated default-branch changes do not appear in task diffs.

## [0.1.9] - 2026-06-03

### Fixed

- Daemon link/start/report now create the configured workspace root before reporting it, so Add Local Repository can browse the launch directory instead of failing on `path=.` when the directory is missing.

## [0.1.8] - 2026-06-03

### Fixed

- Fixed existing databases that already recorded migration version 53 before the Cursor executor migration so daemon reports can create `cursor` agents.

## [0.1.7] - 2026-06-03

### Added

- Added `forge-ctl daemon start` to restart a previously linked daemon from saved credentials without repeating initial registration.

## [0.1.6] - 2026-06-02

### Fixed

- User-managed task and subtask status moves are no longer blocked by dependency or root-managed subtask guards; AI dispatch and execution launch still enforce dependency gates before starting work.
- Board status transitions now retry genuine task version conflicts once and show the real API error for other HTTP 409 responses.
- MCP initialize responses now report the crate package version instead of a hard-coded server version.

## [0.1.5] - 2026-05-30

### Added

- Added a first-class Cursor executor backed by `cursor-agent` headless stream JSON mode, including daemon detection, agent registration, web UI configuration, session resume, and execution log normalization.

### Changed

- Updated the Forge-managed Codex, Claude Code, and Claude Code Router package pins to their current npm `latest` versions.

### Fixed

- Linked `forge-ctl daemon link` sessions now keep the daemon command stream open so filesystem browsing and remote agent dispatch work from server-managed local daemons.
- Daemon reports with a full authenticated CLI set no longer fail while checking existing daemon-scoped agents.
- Remote daemon `execution.start` failures now fail and block the execution for recovery instead of leaving it stuck in `running`.
- `forge-ctl` now defaults to the stored login server before falling back to the last local server state.
- Project list responses from older servers without `project_hooks` fields deserialize correctly.
- Repo-less tasks no longer auto-dispatch agent work, and stopped executions now surface in workflow health.

## [0.1.4] - 2026-05-21

### Added

- Added the project-wide hook engine with committed task-event evaluation, all-work-completed trigger support, hook actions for dispatching agents, creating tasks, comments, and notifications, plus hook-run history access.
- Added project hook persistence and observability foundations: `project_hooks_json`, `task.is_automation`, `project_work_epoch`, the `project_hook_run` table, `project_hook.run_changed` events, and `ProjectHookRule`/trigger/action/run response API types.
- Added `project_hooks` to project API responses and `PATCH /api/v1/projects/{id}` so project-wide hook rules can be validated and persisted.
- Task terminal sessions (disabled by default; enable via `terminal.enabled`), including `POST/GET /api/v1/tasks/{id}/terminals`, `GET /api/v1/tasks/{id}/terminals/availability`, `GET /api/v1/terminals/{id}`, `POST /api/v1/terminals/{id}/attach-token`, `POST /api/v1/terminals/{id}/resize`, `POST /api/v1/terminals/{id}/terminate`, `GET /api/v1/terminals/{id}/ws`, and the `task.terminal.session_changed` SSE event.

### Fixed

- Terminal resize/start now rejects row or column counts below 2 with `invalid_input`, drops reconnect scrollback after all clients detach, validates terminal session limit config on load, and serializes web reattach attempts.
- Refreshed the Rust dependency lockfile and compatibility fixes so `cargo audit` and Rust CI pass on the current stable toolchain.

### Breaking

- Task media now requires access to the owning project, restricts media deletion to project owners/admins, and rejects SVG uploads instead of serving them as inline media.

## [0.1.3] - 2026-05-16

### Added

- Linux release artifacts now include musl builds for Alpine and other musl-based environments.

## [0.1.2] - 2026-05-16

### Changed

- npm bootstrapper no longer opens a browser by default; pass `--open` to opt in.
- Forge persists the selected local server port so `forge-ctl` can discover the server without a manual `--server` URL.

## [0.1.1] - 2026-05-16

### Added

- `forge-ctl login`, `logout`, and `whoami` commands for API-token based CLI auth.
- MCP install flows can create/login with API tokens before writing client config.
- npm bootstrapper package so users can start Forge with `npx @forgeailab/forge`.

## [0.1.0] - 2026-05-15

### Added

- Initial public beta of the local-first Forge workflow engine.
- Rust server, REST API, MCP endpoint, `forge` server binary, `forge-ctl` client binary, and web UI.
- Task lifecycle, isolated workspaces, agent registration, execution logs, review flow, and merge flow.
- CI coverage for Rust workspace tests, web unit tests, cargo audit, and a Playwright app-shell smoke test.
- Release archives for Linux and macOS containing `forge`, `forge-ctl`, and built web UI assets.
- GitHub release checksum generation through `SHA256SUMS`.
- Docker image publishing to GitHub Container Registry with provenance and SBOM metadata.
- Public repository metadata for generated release notes, code ownership, dependency updates, CodeQL, and OpenSSF Scorecard.
- Runtime support for installed web UI assets through `FORGE_WEB_DIST_DIR` and the standard `share/forge/web/dist` location.
