# WorkUnits

> Diseño objetivo aprobado, todavía pendiente de implementación:
> [modelo operativo de tareas y UX](task-operating-model.md). Define la
> separación Copilot/Orquestador, preparación desde objetivo y rutas de calidad.
> El resto de este documento describe el contrato actual salvo indicación expresa.


A WorkUnit is a concrete, executable scope inside a Task. It is not a plan,
requirements language, or second cognitive authority. Its `role` names the
TaskRole used for eligibility; formal review behavior comes from that role's
`formal_review` capability, never the string itself.

~~~text
WorkUnit
  id
  task_id
  parent_id?
  title
  scope
  role
  assigned_actor?
  execution_instructions?
  status
  dependencies
  requires_integration
  provenance
  created_by
  version
~~~

WorkUnits can be created manually, by an orchestrator, from a plan Artifact,
from an issue, or from another WorkUnit. The source is provenance only; the
WorkUnit remains independently durable.

Actor provenance records a typed `ActorRef` and must resolve to an existing
Human or Agent. WorkUnit and Artifact provenance must belong to the same Task.
Optional `execution_instructions` are the exact harness instructions used
instead of the generic Task/WorkUnit prompt when the dispatcher admits an
Agent Execution. They are prepared scope, not a second Task or Execution form.
External provenance remains an opaque reference. Old V091 Actor references
that cannot be resolved unambiguously remain readable as `legacy_actor` and
cannot be written by new requests.

## Repository scope

The Task **Work** tab browses existing WorkUnits before offering creation or
team configuration. Search filters by title, ID, role and Actor; completed and
cancelled work is available through the history switch. The dependency graph
draws only declared `depends_on_work_unit_id` edges, from prerequisite to
dependent, and includes completed prerequisites of visible work. Parent/child
grouping is not an executable dependency. Graph positions are display geometry,
never a scheduling or readiness authority. Failed dependency reads keep the
graph unavailable with an explicit retry.

Selecting a list entry or graph node opens that exact WorkUnit. A launch-blocker
link opens the same detail, including its current Actor and repository names.
Allocation and workspace preparation are separate operations: saving an Actor
does not prepare a repository workspace. The explicit preparation button uses
the existing WorkUnit workspace endpoint and normal server authority checks.
Empty repository selection is shown as all Task writable repositories. The UI
does not infer a narrower scope from the title, parent or prose instructions.
Team changes require coordination reauthorization before its automatic
preparation/integration continues; they do not silently reassign existing work.

A range reviewer shows its frozen repository/base/head and checkpoint rather
than a result-review subject. An explicit Actor allocation reuses that range
and its input findings; normal membership, independence and current-version
checks remain on the server. Completed or running work offers no allocation
save action.

Team, creation, allocation and detail editors remain available through
disclosures. Creating or editing work remains an explicit Human action.

A Task may associate repositories as `primary`, `affected`, or `context`. The
primary repository is mirrored by `Task.repo_id`; primary and affected
repositories are writable, while context repositories are read-only. A
WorkUnit may select a subset of the Task's writable repository IDs. An omitted
or empty WorkUnit selection means all writable Task repositories. A repository
outside the Task scope or with the context role cannot be selected for writes.
An explicit WorkUnit selection remains writable for the life of that scope. A
Task scope update cannot remove one of its selected repositories or change it
to context. After an Execution exists, Task scope changes require an authorized
replan. An empty selection continues to mean all writable repositories in the
current Task scope until its first Execution.

WorkUnit integration runs in `primary` then `affected.position` order. Each
repository records its own source and target Workspaces, commits, and outcome
under the existing idempotent parent integration. The scalar parent keeps the
historical Execution source when one exists; when a completed Execution has no
scalar Workspace/SHA (for example, a WorkUnit that selected only non-primary
repositories), admission binds the parent to the first selected repository's
exact persisted result instead. A conflict or uncertain result does not undo
successful repository rows. The WorkUnit response keeps all child results
visible, and retrying the same Execution resumes only pending repositories with
the same idempotency key. A deterministic automatic continuation can start the
same operation only for the exact current plan/quality/rework/range-correction source; its
receipt and parent row commit together, and a terminal conflict or failure
remains under that same key.

## Allocation

`RoleMembership` says which Actors may participate in a TaskRole. WorkUnit
allocation names the Role required for the scope and may name one eligible
Actor. Allocation never rewrites membership, and changing allocation does not
rewrite historical Executions.

## Lifecycle

The persisted lifecycle is `open`, `completed`, or `cancelled`. A failed
Execution remains an attempt on an open WorkUnit, so a retry creates a new
Execution without destroying the scope. Runnable, blocked, running, and
awaiting-integration are derived from the WorkUnit, dependencies, Executions,
Workspaces, and integration outcomes.

TaskLifecycle is aggregate Task progress. An Execution admission normally
resolves an Execution-owned block only when the current lifecycle reference,
blocking annotation (when present), and exact parent Execution identify the
same open WorkUnit. A sibling cannot clear a block owned by another WorkUnit.
If crash recovery or timeout reconciliation had to stop multiple Executions
and the aggregate block has no single owner, an authorized Human may select
one exact cancelled Manual Execution with its WorkUnit and current versions.
The selection
atomically resolves the ambiguous Task block and admits that exact child;
remaining WorkUnits retain their own pending Execution history and can be
selected while the Task is Active. An Auto crash or graceful-shutdown candidate
continues only by resuming its same active, explicitly linked HarnessSession;
if that session is not reusable, automatic dispatch waits for an exact Human
selection. The Human may explicitly authorize a fresh child for a cancelled
Auto candidate. `error_annotation` and `blocked_json` carry
different details; each present field must independently identify its owner
before admission may clear it. Lifecycle activation, metadata cleanup, the
child Execution, and its idempotency receipt commit together. A manual
lifecycle transition cannot bypass pending blocking metadata.

An assigned WorkUnit is runnable only while its Actor still has active
membership in the WorkUnit's TaskRole. If membership is suspended or ended,
readiness asks for reallocation; it does not change the historical assignment
or rewrite RoleMembership. The current repository mutation policy admits
Agents only; an active Human assignment to a repository-mutating WorkUnit
remains recorded but is not runnable through this lease path.

A WorkUnit cannot complete while a prerequisite is unsatisfied. A repository
WorkUnit also needs a completed Execution result SHA admitted for its current
WorkUnit version; the completion transition freezes that result for explicit
integration.

A Gate requirement can pin the WorkUnit ID and version, dependency snapshot,
Execution result, and exact WorkUnitIntegration. Completion alone does not
satisfy an integration requirement. Gate evaluation does not alter WorkUnit
completion or integration state.

Automatic integration recovery takes the same local and cross-process Task
locks as integration. It rechecks the immutable receipt and current authority
under those locks before admitting a resumed Git effect. As with other running
work, a later pause does not undo an operation already admitted at that point.
Terminal receipts and parents are replayed as facts, without another merge.
If interrupted Git state is already materialized or cannot be classified safely
when authority becomes stale, recovery preserves the target and records an
explicit conflict requiring reconciliation; it never resets unrelated history
or claims a successful review.

## Dependencies

Dependencies form a same-Task directed acyclic graph. Self-edges, duplicate
edges, cross-Task edges, and indirect cycles are rejected. For a WorkUnit with
`requires_integration`, completion alone does not satisfy a dependency: an
explicit successful integration of its exact Execution result is required.
For a non-repository WorkUnit, completion satisfies the dependency. Readiness
is computed by the core. The TaskDispatcher acts on ready WorkUnits only while
the Task dispatch intent is `running`; pause prevents new admissions and
provider starts.

For repository WorkUnits, declare dependencies before preparing the WorkUnit
Workspace. Once that Workspace exists, its base commit is pinned, so dependency
edges cannot be added or removed; SQLite and the service both enforce this
boundary. The `requires_integration` mode is fixed after a WorkUnit Workspace
or Execution exists, so an established repository scope cannot become an
untracked non-repository attempt.

## Assignment

An Execution may target a WorkUnit and records the exact WorkUnit ID and
admitted version. A WorkUnit can have retries or historical attempts, but
every attempt is a separate Execution with immutable Actor, Role, WorkUnit,
Workspace, and session references.

An open WorkUnit with a completed Execution result is `awaiting_acceptance`.
The dispatcher does not create another automatic attempt while that result is
pending. A completed Execution alone does not complete the WorkUnit. A running
Task dispatch may locally integrate one exact completed result when the current
`prepare_and_execute` authorization proves an exact plan materialization,
quality-request correction, or automatic-rework correction. This continuation
is deterministic and receipt-bound, revalidates the current team, envelope,
caller, pause, normal `backlog`/`ready`/`active` lifecycle state, and one exact
completed WorkUnit version inside the integration admission transaction, and
does not approve review, merge a Task, publish, or assign an Actor. Blocked,
ready-to-merge, merging, done, and cancelled Tasks are not auto-integrated. All
other repository integration remains an explicit operation.

The Execution admission transaction also records that an Agent provider Start
is pending. The existing dispatcher may retry only until it atomically records
the one provider-start attempt. A pause before that claim leaves the committed
Execution pending for a later tick; an uncertain provider response cannot
authorize another external Start. Admission receipts and the WorkspaceLease
remain attached to the same Execution throughout recovery.

Heartbeat expiry, daemon reports, and restart recovery treat a pending receipt
as queued work rather than an external provider effect. If a required Workspace
or lease authority has expired, recovery terminalizes the still-pending
Execution and blocks the Task without reviving the lease. This write is
conditional on the absence of the provider-attempt receipt, so a concurrent
Start attempt keeps its existing uncertain or accepted recovery behavior.
Explicit Task cancellation still cancels pending work locally and cleans up
Running Executions even if recovery had already transitioned the Task lifecycle.

## Launch, pause, and cancellation

Task launch is a durable dispatch intent under TaskLifecycle authority. The
Human requests a Task launch with expected Task and TaskLifecycle versions and
an idempotency key; the response distinguishes intent admission, admitted
Executions, and accepted provider starts. Pause prevents new admissions and
provider starts but does not claim to stop work already started. Resume
re-dispatch currently ready WorkUnits; cancellation records the request and
observes exact Execution outcomes separately.

The dispatcher resolves readiness from current records, admits only exact
assigned Agent WorkUnits, and respects Agent capacity and the bounded per-Task
concurrency ceiling. The current ceiling is four concurrent Executions per
Task, enforced inside Execution admission as well as by the dispatcher tick. A
Human-assigned WorkUnit remains pending human work and creates no fake
Execution. A missing or paused Agent leaves an explicit blocker; the dispatcher
never selects another account or Actor. Pause is rechecked at both automatic
admission and Provider Start claim, so a successful pause response prevents
later automatic starts.

## Result subjects and rework

An initial reviewer WorkUnit is prepared with `review_subject` naming the exact
same-Task WorkUnit it will review. The target may still be unassigned or running.
Preparation versions do not identify its result: Forge freezes the admitted
result version and attempt when the target produces its accepted delivery.
Allocation and instruction edits before dispatch must not strand the review on
an earlier preparation version. Until a concrete result is available, the
review is waiting; absence of a frozen result is never permission to run.

An assigned Human submits a report through the reviewer WorkUnit's
`review-report` operation. Forge creates the provenance attempt internally,
stores the report, and completes the review WorkUnit. Retries reuse the exact
attempt/report, including recovery after a report was persisted before WorkUnit
completion. For repository subjects, submission freezes the pending per-repo
result rows and prepares the exact read-only WorkspaceGroup before admission;
the Human attempt itself remains workspace-free. The Human does not select an
Execution or a HarnessSession.

A review WorkUnit may record `work_unit_review_subject`: the exact reviewed
WorkUnit version and, for each writable repo in its result, the result
Execution, commit, Workspace, and snapshot digest. The scalar subject fields
remain the primary-repository projection when that repo is selected. A
correction WorkUnit may record `work_unit_result_requirement`: the exact source
result it consumes. These are minimal relations, not a workflow DSL. Cognitive
harnesses receive the exact pinned input context at launch. Shell launches
validate the same inputs but preserve literal execution instructions, without
appending that context as executable code.

For multiple deliverables, prepare one package WorkUnit that consumes the exact
source Artifacts and records an immutable manifest for its package result. A
formal review then names that package WorkUnit as its one exact subject. The
manifest records each source Artifact ID and digest, the producing Execution,
and the delivery Artifact. The PO delivery WorkUnit follows the review line and
cannot run until the latest package result has a favorable report.

Requesting changes and a new review is one idempotent operation. It requires a
ReviewReport whose exact subject names the reviewed WorkUnit and version; a
generic Task report cannot be applied to another delivery. The operation
validates the report and subject, creates a correction and a new reviewer
WorkUnit, records the correction result subject, and consumes one bounded
rework round atomically. New Tasks default to sixteen correction/reassessment rounds; historical
limits are preserved and Human extensions are versioned. Replaying the same key consumes no additional round.

A repository correction Workspace is prepared from the reviewed result commit,
not from the Task integration branch, so it can correct a result that has not
been integrated. The new reviewer WorkUnit waits for the exact completed
correction result through the result subject relation; it does not require the
correction to be integrated first. A Human contributor cannot independently
review that result. An Agent may reuse the same saved Actor/profile across
roles, but review requires a fresh native HarnessSession and isolated role
context, without reusing or forking the contributor conversation. V162 session
and current RoleMembership checks enforce that boundary on later allocation
and admission as well. Exhaustion or
an unavailable independent reviewer leaves an explicit human decision instead
of an automatic approval.

## Preauthorized fallback and micro-fix

A fallback changes only the Actor assignment for the same WorkUnit and TaskRole. It is available only from the Task's explicit coordination envelope after an eligible executor_unavailable route is exhausted and retry timing is absent or outside the configured wait bound. A future retry within the bound stays with the same Agent; an uncertain Provider Start is not a fallback trigger. The dispatcher rechecks membership, account ownership, role version, envelope, pause state, and ordinary Provider Start authority before admitting the replacement.

A micro-fix is an exact finding-bound correction WorkUnit. Its paths must come from the cited findings, and Forge measures the result diff against the reviewed commit. The current limits are three changed files, sixty changed lines, and at most three micro-fixes per Task. Dependency changes and protected control files are out of bounds. A bounds violation does not accept the result: it returns through ordinary correction/review triage. Every micro-fix requires an independent formal review and a fresh Gate evaluation.
## Isolation

The Task has an integration workspace. Each repository-mutating WorkUnit has
one persisted workspace group rooted outside its repository children. Every
selected writable repository gets an isolated branch/worktree and exact
short-lived WorkspaceLease; selected context repositories are exact pinned
read-only worktrees without leases. A group with exactly one repository starts
the harness in that repository worktree; otherwise the harness starts at the
group root. A `FORGE_WORKSPACE.md` at the group root describes each repository
ID and whether it is writable. Scope text helps coordination but is not a filesystem security
boundary. A Task integration branch is written only by a serialized integration
operation. Completing a WorkUnit does not by itself integrate its changes.
The one automatic case is the exact authorization- and receipt-bound plan,
quality, or rework continuation described above; it uses the same integration
admission and does not approve review, merge, or publish.

Execution results and review subjects bind each writable repository to its own
Workspace, before/after commit, and snapshot digest. The scalar Execution
workspace and commit fields represent the primary repository only when it is
selected; historical single-repository responses retain their scalar values.

Integration success, conflict, rejection, and failure are durable operational
outcomes. A WorkUnit being complete does not silently merge its changes or
make another WorkUnit's workspace writable. Existing Task-scoped workspace
and execution paths remain bounded legacy behavior where they do not select a
WorkUnit workspace by Task ID.

The integration workspace has one durable `task_integration_operation` claim
per Task, shared by WorkUnit integration, final Task merge, PR publication, and
other exclusive operations on that workspace. SQLite atomically admits the
claim before Git starts. A process-lifetime OS lock lets a later server reclaim
the row after a crashed process releases the lock; Git does not hold a database
transaction open. Active terminal sessions on that workspace use matching
SQLite guards. Recovery retries from the recorded target-before SHA, recognizes
an exact already-materialized result, and fails closed on an unrelated target
HEAD without resetting it.

Cleanup atomically claims a `Ready` WorkUnit workspace as `Cleaning` only when
it has no running Execution or active WorkspaceLease. WorkUnit Execution
admission requires that exact workspace to remain `Ready`, so SQLite decides
whether admission or cleanup wins across server processes. Cleanup also holds
the canonical Task operation file lock while it runs Git cleanup and reconciles
stale Task operations. The file lock serializes filesystem effects; it does not
grant cleanup authority.

`Cleaning` can be resumed after a crash. Recovery removes only the exact
WorkUnit worktree and leaves its branch in place. If the branch is missing or
the recorded branch/path no longer matches the WorkUnit identity, the workspace
stays unavailable and requires explicit recovery. A `Cleaned` workspace can be
rebuilt with the same Workspace identity from that exact branch. Neither path
recreates content from an older base SHA or changes sibling workspaces,
branches, or the Task integration workspace.

## Plan relationship

A plan Artifact may mention or motivate WorkUnits. Forge does not maintain a
mandatory bidirectional plan-to-WorkUnit synchronization. A changed plan does
not rewrite historical WorkUnits; a changed WorkUnit does not rewrite the
historical plan.

Coordination materialization creates WorkUnits only after an exact approved
`work_unit_plan`; the model never names WorkUnit IDs or grants executable scope.
A coordination turn itself is not a WorkUnit and has no WorkspaceLease. The
deterministic materialization receipt makes replay return the same WorkUnits.

### Exact range corrections

Range corrections are allocated WorkUnits linked to persisted review findings
and their report. Their exact repository scope starts at the current integrated
head. A running authorized Task prepares their workspaces, records technical
completion through the normal Execution path, and continues the completed result
into local integration. V191 records immutable report, triage, rework-round,
finding, author-attribution, repository, base, and result-version provenance.
The correction remains runnable while its failed checkpoint holds consumers.
The independent corrected-range review and explicit finding resolutions determine
when those consumers can proceed.

When the finding links cannot establish one exact author provenance, automatic
integration holds for explicit reconciliation. It never guesses an Actor from
the Task or latest Execution. The explicit local integration operation remains
available under its current authority and exact-result checks.

V198 adds a durable same-repository ownership fence. An earlier correction that
is open, or completed without a terminal integration receipt, defers a later
correction's workspace preparation, Execution admission, and provider Start for
that repository only. A Workspace prepared before a later integration advanced
HEAD is stale and is fenced rather than rebased. Successful/unchanged integration
releases the fence; conflict/failed/rejected stays explicit on its own record so
the authorized integration/recovery path can establish the next action without a
repository-wide permanent blockade. Across reports, a correct finding already
owned by a pending correction is deferred through its exact triage row, preserving
instructions and report provenance without a duplicate WorkUnit or rework round.

## Recovering an integration conflict

In an authorized running `prepare_and_execute` Task, Forge presents terminal
integration conflicts to the coordinator as exact bounded recovery plans. A new
isolated WorkUnit reconciles the recorded source commits with the current Task
branch, preserving the original commits in its ancestry and later Task changes.
The coordinator selects an eligible existing member; the Human does not repeat
the original finding decisions. The original result Actor remains a contributor
for reviewer independence when the recovered source enters the reviewed range.
The integrated recovery must receive independent
passing commit-range coverage before the original result receives a new successful
integration record. The original conflict remains historical evidence.

Recovery uses the existing coordinator budget and role/repository envelope. A
pause, revocation, stale team, changed target or missing review prevents automatic
settlement. Restart reuses durable requests and work; it neither duplicates a
recovery nor merges a terminal attempt again. Work shows recovery progress and
links to the new WorkUnit. A terminal conflict is not a successful or retryable
repository operation; pending rows and unchanged successes are displayed distinctly.

Saving a newer Human authorization supersedes the old recovery attempt without
rewriting its request, work or failed integration. A fresh bounded plan can use
the newly authorized team and envelope; stale requests cannot block that new
plan or acquire settlement authority. Each exact authorization spends at most
one recovery planning turn per source result.

Automatic range scheduling recomputes reviewer eligibility and attribution for
the requested range. An old unavailable-reviewer preflight is not inherited as
current eligibility. In a running automatic Task with a fresh prepare-and-execute
authorization and a current eligible independent assignment, obsolete ancestor
preflights without a frozen range may be superseded transactionally when the new
checkpoint is queued. This exception does not retry cognitive reviews, change
membership, approve a verdict, erase consumed budget, or bypass Human retries
for other blocked review conditions. Overview shows persisted review blockers
ahead of team recovery and links directly to the checkpoint retry controls.
