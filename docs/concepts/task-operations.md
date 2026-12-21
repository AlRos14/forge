# Operating Tasks from the UI

Project Settings → Team & workflow contains the team template, review policy
and autonomy defaults for future Tasks. New Projects start with 256 coordinator
turns, 64 correction/recheck rounds, 64 quality requests and 16 quality requests
per chain. Defaults are versioned, bounded to 1–1000 and changed only by a
current Project owner/admin. Changing a default never changes an existing
Task's authorized limits or consumption. Task creation shows inherited limits;
the actual values are copied transactionally when the Task is created.

Task Overview shows the four consumed budgets independently, with 80% and 95%
notices and direct extensions of up to 64 turns or 16 correction rounds. Each
extension records a Human reason, expected version and idempotent receipt.
Changing a limit preserves consumed work and does not approve findings, widen
repository scope or authorize external effects. Coordination turns count
coordinator work; correction rounds and quality routing are separate budgets.

## A saved coordinator decision blocked by correction budget

A completed range ReviewFindings Execution may have a valid schema-3 decision
whose effects failed because correction/recheck rounds were exhausted. The
Overview recovery panel reads the exact saved output. First authorize enough
correction rounds, then **Apply saved coordinator decision**. This explicit
Human operation records the old failure and exact output digest in an immutable
receipt, resumes the same versioned request's effect application and calls the
normal source-bound range triage writer. It creates no provider Start or new
Execution and refunds no turn. A changed report, Task version, authorization,
team, coordinator or exhausted limit rejects the operation. Paused/terminal
Tasks remain subject to normal application guards. Project batch requests use
their separate authority and are excluded from this operation.

The known historical `coordination.plan_invalid` message for exhausted range
rounds is eligible only with its exact recorded text and completed output.
New failures carry `coordination.rework_budget_exhausted`. Other invalid plans
are not budget failures. If application is interrupted, the same retry intent
can resume; the normal transactional writer prevents duplicate effects. A
subsequent failure is retained, and requires inspection before another explicit
recovery. This transition is distinct from V192's fresh provider schema repair.

## Human questions and incomplete work

Overview counts distinct finding IDs separately from the durable requests that
contain them. Requests for the same findings/options/authorization are grouped
for reading, with every source-specific card and answer control retained.
Grouping grants no authority and answers nothing. The existing V196 reconciler
supersedes only unanswered questions proven equivalent to a currently
applicable replacement under the exact immutable bindings. Different reports
or stale source authority may therefore leave distinct durable requests.

A launch blocker links directly to the affected WorkUnit's setup. Assign only
an active member of its exact TaskRole, inspect dependencies, then prepare its
workspace using the normal domain operations. An empty repository selection
means all writable Task repositories; it does not mean repository-free work.
Repository scope is frozen at creation. For an incorrect unstarted scope, the
UI can prepare a replacement draft. Cancel the original, select explicit
repositories and create the replacement with WorkUnit provenance. No Actor is
silently inferred. Manual WorkUnits retain explicit completion/integration;
this operation does not manufacture plan/rework automation authority.

Selecting an Execution for integration has no side effect. Review the selected
completed result and press **Integrate selected result** separately.

## Evidence and reviews

Project Settings → Repositories and Task Results and evidence expose the
Project file catalogue, authenticated download and explicit upload. Downloads
verify the stored SHA-256. No access token appears in a file URL.

Task Results and evidence also contains Human-authored review context. Add
named text, choose the Task repository or all repositories, and optionally
select a Project media source. Text files can be imported in the browser. ZIPs
remain downloadable source material: the Human selects relevant excerpts;
Forge does not claim to verify an extraction or make a ZIP's content available
to the reviewer merely because it exists in the catalogue.

Saving appends an immutable revision of up to 16 entries / 64 KiB with source
media checksums and a content digest. References must belong to this Task and
Project and be available at save time. These Human excerpts are durable Task
data in their own right; a later media disposition does not retract a saved
excerpt. Do not copy secrets into review context. Updates affect future range
reviewers only. The transaction that freezes a range pins its exact context
revision; the provider prompt consumes that pin, not current mutable context.
No context is retrofitted onto an existing reviewer. The text is labelled as
untrusted supporting evidence, not a ReviewReport, validation or approval. A
fresh independent report is still required to resolve P0/P1 findings.

Task Review exposes the versioned policy editor and the exact blocked
checkpoint retry. Project policies affect future Tasks; Task policy changes do
not rewrite previous reports. Current formal-review roles are selected by
capability. Revision conflicts require reloading current policy.

## External actions and exhausted retries

PR actions name the repository and expose the exact pinned comment or local
commit diff, expected remote head, subject head and preview digest. Approval
requires loading and acknowledging a matching action-version preview. Unknown,
stale or unavailable previews do not enable approval; rejection remains
available. Push preview is local and read-only; the existing executor still
rechecks admission, policy, Gate, remote head and fast-forward constraints.
The inline diff is bounded to 1 MiB. Forge does not merge remotely.

A Task blocked by retry exhaustion exposes each exact pending exhaustion
receipt. Prepare its Proposal, approve the exact policy-bound Decision, then
apply that Decision. The REST operation requires the current Project
owner/admin to be a Human author of that Decision under the same write lock.
The existing scoped retry epoch and TaskLifecycle transition perform recovery;
there is no reset-all operation or deletion of previous failure evidence.

Agent catalogue loading is distinct from provider availability. A missing
catalogue row is unknown, and an Agent without a pinned daemon selects its host
at admission. Full catalogue pagination, server Task search, valid
Task/Execution links and loading/error/retry states support recovery without
copying UUIDs into commands.


### Team activity and current review questions

Work shows an activity panel with each running WorkUnit's assigned Actor and
scope title. The dependency graph uses the same server readiness: green is
running, blue is ready for admission checks, amber is waiting or needs attention,
and grey is closed work. Expand the graph for a larger view, focus active work,
or fit the graph; selecting a node opens its existing WorkUnit details. Declared
prerequisites remain visible, including completed prerequisites. Coordinator
turns remain in Overview and are not represented as worker WorkUnits.

A stale team authorization warning opens the coordinator authorization controls
in Overview. Review the current coordinator and team, then save authorization.
The successful response replaces the cached authorization before refresh.

V204 excludes range reports for historical integration heads, repository sets
and review policies from fresh triage after reauthorization. An unanswered
question created from an older head can be superseded only when every exact
finding is independently resolved by the newer applicable review or retained in
an exact current Human question. This proof is checked in the same transaction
as the state change and event. Answered questions remain immutable; no answer,
external authorization, review verdict or budget is copied or granted. Missing
resolution evidence, changed fingerprints or stale current authority retain the
question for inspection. Later unreviewed integration cannot revive an obsolete
question: retirement retains the independent review evidence and the exact
current question, while correction admission still requires the current HEAD. INV-016, INV-018, INV-030 and INV-038 remain enforced.


### Current blockers and recorded continuations

Current situation gives current recovery blockers priority over a completed
Human-decision, validation or external-feedback continuation. Recording a
continuation is a history fact; it does not show that an Agent is working or
that the Task can advance. The banner marks the Task blocked when those
continuations have unresolved reviewer configuration or integration failures,
while still showing any other running work.

Reviewer configuration, checkpoint-budget and integration recovery actions
appear directly below Current situation. They open the exact Task role's
member controls, review policy or existing WorkUnit. Prerequisite review waits
are shown separately as dependent work. The evidence disclosure counts both
individual records and grouped reasons. These UI actions navigate to current
controls; they do not assign a reviewer, resolve a conflict or launch work.


### Session expiry and history reads

Concurrent browser requests share token refresh. A late 401 from an older token
reuses the refreshed credential once; rejection of a fresh token ends the session
and closes its SSE/query activity. Responses and refresh results from a previous
login cannot replace the current login or populate its query cache. Explicit
Authorization headers remain independent of browser credential refresh. HTTP
401/403 query failures are terminal rather than automatically retried.

V205 indexes Task Execution history by Task, creation time and ID. History
pagination retains its existing order and scope while loading only the selected
page instead of sorting every frozen prompt/configuration payload.


Review coverage publishes a wakeup only for a newly committed coverage event.
Periodic reconciliation of the same revision preserves its durable event without
re-announcing it. Browser streams ignore repeated immutable event IDs with a
bounded per-session cache; runtime hints remain live. A successful SSE
connection refreshes active snapshots to recover changes missed across reconnects.

Terminal coordinator recovery begins with the indexed live wake set (V206), then
resolves only its exact current attempt, Task, Execution status and immutable
terminal event. Historical events do not need to be traversed during idle polls;
durable recovery and original-event replay retain their existing authority.
Task execution statistics project only their required fields, avoiding copies
of frozen prompts and configuration while retaining the same counts and usage.

### Interrupted workers and outstanding reviews

A confirmed OpenCode socket reset can resume automatically on the same native
session after 30 seconds per consumed failure attempt, up to five minutes.
This requires a running authorized team and a rework receipt with budget left.
A pending retry is separate from active work. An uncertain provider start,
changed assignment or session, or revoked authorization prevents this recovery.

Forge keeps cancelled review reservations in history. A superseded automatic
plan review with a cancelled reviewer and no request, Execution or report
releases its reservation. An actual attempt still counts. New automatic plan
reviews cover the latest integrated revision. The independent reviewer still
has to resolve findings before the relevant dependent work can start.

Overview separates actionable requests from team recovery. A running WorkUnit
links to its work and shows the model from the matching active Execution when
available. Plan totals live under progress details. Open P0/P1 findings link
to evidence, with prior correction approval, integration and review closure
shown separately. Questions from a previous coordination authorization remain
available under decision history without an answer button. A scope decision
on corrections does not authorize an external operation.

When the complete set of review findings matches an earlier answer on the
same Task, the panel shows that answer and flags changes to the report or team
authorization. It never selects or submits a prior answer. Partial lists and
development capture requests stay separate. A multi-entry history shows the
question, choice when available, state and date. Expand one entry to inspect
its evidence and continuation. Recovery of a failed continuation remains
visible even with history closed.
