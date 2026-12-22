# Review and validation

## When other work already fixed a queued correction

During authorised automatic execution, Forge checks the exact findings of
a queued repository correction before starting another agent. Each needs a
recorded `fixed` resolution from independent review at the current integrated
commit or a verified ancestor. A report requesting further changes can resolve
older findings while opening new ones. A waiver, missing proof or partial
resolution cannot retire a grouped correction.

Only untouched, automatically assigned work with no Execution qualifies.
Human decisions, edited instructions, active work and pinned consumers retain
their existing scope. Forge can remove an ordering edge from the same
automatically generated batch once the earlier prerequisites have landed.
Other dependencies keep their normal completion and integration requirements.

History records a skipped correction as cancelled. The original reports,
work IDs, dispatch history and consumed budgets remain available. No agent
turn, synthetic result, successful integration or approval is created.

## Corrections and missing prerequisites

Before assigning work, the coordinator checks if a complete implementation
inside the approved scope could satisfy the finding. A local defect gets a
bounded repair and verification criterion. Missing external proof waits for
evidence. An unresolved specification waits for design, with an authorized
replan where appropriate. Ask the owner only for an actual decision. Keep
optional improvements in the backlog. A correction grants no external access.

A wait records an observable resume condition. Other findings in the same
report can still produce corrections. The wait costs no rework round and
does not satisfy a checkpoint. Preserve a matching Human hold ahead of
automation. On a subsequent independent review the original finding can be
resolved against fresh proof. If still open, its prerequisite is retained
under the same authorization, policy and pinned review context. Changing
those inputs requires reassessment and never implies acceptance.

The team owns evidence collection. With automatic review and current
prepare-and-execute authority, Forge groups missing proof into one independent
search of existing recordings on the integrated revision. The reviewer
reports sources checked, provenance and gaps. The coordinator receives the
same pinned input, can assign a bounded implementation change under the
approved design and can request a specific missing permission. Each search
uses a review checkpoint. An unchanged wait cannot trigger repeated searches.
The owner can optionally attach material at any time.

In the Task overview, go to **What the review needs**. For the affected
repository, select **Provide input**, **Add evidence (optional)** or
**View saved input and review options** as applicable. Review the condition for each finding and enter the
approved design and its reference or the relevant evidence excerpt. A file
identifies the source. Its contents are not automatically extracted.

Use **Save without starting review** to work in stages. When ready, select
**Save and request review** or **Request review of saved input** to request
one independent review for the repository. This can revisit an already
covered head with
new applicable input. A failed request leaves saved input available for
retry. Waits remain visible until the review and subsequent triage update
them. Human decision requests and existing decisions to keep findings open
remain separate. Providing input grants no deployment or provider access.

A comparable prior report may guide attention to the delta and all affected
invariants, including unchanged paths. The current report remains responsible
for the exact frozen range. A missing or divergent ancestor, different
workspace, repository set, policy or review context, an explicit request
or a recheck requires a full inspection. A previous report is never a pass
for another head.

This page describes the current separation between formal review, deterministic validation, and Gate evaluation. The [task operating model](task-operating-model.md) and [delivery fluency](delivery-fluency.md) pages summarize how these records fit into Task delivery.


Validation and review are separate kinds of work and separate sources of
truth.

PR8 makes reviewer Executions and ReviewReport Artifacts authoritative for new
review results, and ValidationRuns/Evidence authoritative for deterministic
checks. V131 archives exact legacy Review and `review_evidence_bundle` rows in
`pr13_legacy_record_history` and drops their runtime tables. V099 provenance
ledgers remain detached migration history; none of these legacy rows satisfy a
PR9 Gate.

## Validation

Deterministic validation is represented by a core-controlled `ValidationRun`,
not by an Actor Execution. A ValidationRun does not require a Human, Agent,
HarnessSession, or fake System Actor. It records:

* the command or check identity;
* bounded environment and configuration summary;
* exact Workspace repository, workspace and commit identity;
* start and finish times;
* status and exit code;
* a log or output reference.

The PR8 run produces Evidence and may produce a generic validation-report
Artifact through a dedicated ValidationRun producer relation.
Typical checks include
tests, typecheck, lint, build, security scanners, and required repository
commands. It is never attributed to a fake Actor or to an Actor Execution.

An Actor may perform validation-related cognitive work through ordinary
WorkUnit work: for example, reproducing a failure, investigating its cause, or
interpreting scanner output. That is distinct from the deterministic
ValidationRun and may itself produce an Artifact or Evidence.

For a multi-repository Task, review and validation continue to name the exact
repository Workspace and commit. Only changed writable repositories become
subjects of merge-readiness checks; each result stays bound to its `repo_id`
instead of satisfying a check for another repository. A single-repository
Task retains its existing scalar candidate and Gate behavior.

### Catalog checks

A Project owner or admin may publish versioned **catalog checks**
(`validation_check_definition`): a slug `check_key`, a bounded shell command,
a timeout up to one hour and the `captured_default` environment policy. A
definition is immutable; publishing again creates the next version, retires the
previous active one and changes the `definition_digest`. Agents and the
coordinator never write the catalog.

A Task can use a catalog check only when its coordination envelope (schema
version 2) pins the exact `check_key` and `definition_digest` with a trigger:
`on_request` (the coordinator may ask for it) or `after_integration` (Forge runs
it after a successful WorkUnit integration). A later version never changes what
an existing pin authorizes: the pin turns stale (`validation.check_stale_pin`)
and must be re-authorized. A check without a pin is rejected with
`validation.check_not_authorized`.

Requests are durable `validation_check_request` rows consumed by the
`ValidationCheckRunner` inside the Forge process, not in a coordinator turn or
an Agent daemon. Each request names a `repo_id` and resolves that repository's
exact subject (an accepted WorkUnit result or the Task integration Workspace),
defers while a worker lease is active, takes the Workspace execution lock, and
runs the pinned command through the same core as legacy checks. The resulting
`ValidationRun` records its `repo_id` from the exact Workspace, along with
`run_origin`, `catalog_check_id`, `definition_digest` and the request, with
identity `catalog:{check_key}@{definition_digest[0..16]}`. If the Workspace
changes after the request was queued, the request fails with
`validation.subject_changed` instead of validating a different subject. A
restart recovers requests left `running`.

A coordinator may request only a check key and definition digest pinned by the current Task authorization; it cannot supply a command, path, or timeout. Failed, error, or stale runs, and regression or inconclusive baseline comparisons, can create a source-bound validation_findings request. The coordinator can request a correction, recheck the same pinned subject, or raise a Human decision. These paths use the same durable budget and replay rules as other coordination requests. Structured Human decisions bind the exact source and evidence, require the expected version to answer, and resume only the matching authorized request. After **Keep them open**, the continuation applies already-correct findings while keeping Human-routed findings unresolved; open P0/P1 findings still block coverage. The saved decision requires no new plan or approval. A queued continuation is distinct from a running coordinator Execution. Overview keeps the current decision and continuation ahead of plan history, while exceptional setup and intervention controls remain in the advanced path.

With `baseline=true` the runner also runs the same command in a runner-owned,
disposable, detached git worktree at the exact base commit (no Workspace row,
removed afterwards) and stores an immutable `validation_comparison`. Rust, not
the model, classifies it: `regression`, `pre_existing_failure`, `fixed`,
`both_pass` or `inconclusive`. A `pre_existing_failure` does not satisfy a PASS
requirement.

Gate policy schema version 2 adds `required_checks`
(`{check_key, definition_digest, required_outcome: passed}`) for
merge-readiness Gates. Each is resolved by the exact merge candidate (the
integration Workspace commit and snapshot) and the pinned catalog identity, never
by "latest"; no matching run is missing evidence and more than one matching run
is an ambiguity. A `pre_existing_failure` is dispensed only by an exact approved
Decision whose `policy_ref` is `validation_waiver:{check_key}@{digest[0..16]}`.
Version 1 policies are unchanged and cannot carry `required_checks`; an unknown
schema fails closed.

Passing validation does not imply review passed. Validation may run without a
review and review may be required even when no validation command exists.

### Executable acceptance criteria

Open **Task → Overview → Acceptance checks**. **Project catalog** links
to the project's validation settings. **Choose checks** opens the Task
authorization editor when the owner or admin can edit that authorization.
Select up to eight checks, read the command and repository, and describe
what needs to be true. Save the authorization, or prepare the first plan
with these settings. Forge preserves other envelope fields. An active
batch retains its own authorization.

An unselected check does not run. Each selected entry shows the trigger
and available evidence. A completed request can contain a failed run.
After integration the overview matches the repository commit, definition,
authorization version and run provenance in the most recent 100 requests.
Missing evidence stays pending. The scheduler uses durable records without
the UI page limit. On-demand results identify the actual commit checked.

A Project owner or admin publishes a trusted check in Project settings and
chooses an exact version in Task authorization. Define the expected behaviour,
a negative case, the verifier and any separate operational proof. Commands
execute on the Forge host under its account. The catalog forwards only PATH,
LANG, LC_ALL and TZ. This is not a sandbox. Use isolated environments for
untrusted repositories. Keep credentials, deployment and provisioning out of
checks. Pin distinct keys when selecting checks for different repositories.
An affected repository can have its own check. Context repositories cannot.

With the optional before-review setting, the scheduler waits for a successful
catalog run on the exact integrated commit and workspace before spending an
automatic review checkpoint. This includes the current candidate if a review
is due when the authorization is saved. Missing notifications can be recovered
from the same subject. A failed check follows the validation findings route.
Retirement, unavailable tools and stale permissions need a corrected check
or authorization. On-request checks and manual reviews remain separate.
This scheduling rule grants no merge authority, cannot establish provider
evidence and does not replace independent review or required Gate checks.
Changing a definition creates a new version that needs explicit selection.

Before-review pins may list existing prerequisites. Use at most eight unique
tool names (64 bytes each) and eight unique fixture paths (240 bytes each).
Each slash-separated component starts with an ASCII letter or digit and
contains only those characters or `._+-`. A tool is one component.
Forge checks the server validation PATH and regular files under the integration
workspace. Symlinks and hidden paths are excluded. List inputs that must
exist before work starts. Leave out files the work itself must produce.

A missing prerequisite delays otherwise ready integration writers on that
repository and automatic review. Other repositories remain eligible.
The dispatcher and scheduler retry automatically. An active execution keeps
its allocation. Before command start the runner checks again under the
workspace lock. Restoring a missing input needs no new authorization.
A retired pin or lost authorization requires owner or administrator action.
These probes establish local availability only. They never execute tools,
read file contents or check external credentials.

### Recurrent review findings

Inspect variants of the same defect together. A reviewer can group affected
locations with the same demonstrated cause, severity and remedy while keeping
each existing finding ID and its own resolution. A correction should exercise
the affected variants together, within its assigned scope.

An automatic plan boundary review can cover two adjacent corrections in one
range. Only the first successful automatic correction directly after the
covered frontier can wait, and only for an already assigned correction in the
same Task and repository with an overlapping finding path. The dispatcher has
20 seconds to start the next worker. An active worker can extend the wait to
20 minutes from integration, including up to 20 seconds for its result to land.
The next integration ends the wait. The scheduler checks again on ordinary
events and recovery scans. Explicit requests, rechecks and existing checkpoint
reservations retain their exact subjects. An overlap is a scheduling hint
only. Each required checkpoint still needs independent review of its exact
range before any dependent work is released.

The coordinator sees evidence from up to 2,048 recent history rows within
the same Task, repository, authorization and checkpoint policy. A previously
integrated correction for the exact finding or two related integrations on
the same path with overlapping invariant text prompt a common-cause check,
a regression and a positive control within the existing correction scope.
Similarity alone cannot close a finding, grant authority or stop work.

For an exact finding on the same base, head and pinned review context,
another recheck after one recheck, or another correction after two
integrations that changed nothing, becomes a team evidence wait. A changed
range or new review context allows fresh triage. Existing Human holds and
explicit prerequisites keep priority. Independent review remains required.

## Mixed findings and retained Human decisions

A schema 3 coordinator can leave an unchanged evidence or design wait out
of its reply. Forge restores the mandatory P0/P1 row from the latest
applicable route and retains its exact resume condition before computing
the triage digest. A newer action supersedes an older wait even if that
older context matches again. The normal report, authority and coverage
checks still apply. New findings, Human holds and evidence searches keep
their existing decision paths. An omitted new P0/P1 fails validation.
A carried wait cannot close a finding or authorize work.

A commit-range triage applies each finding's disposition independently. Findings
marked `correct` can create their exact scoped correction WorkUnits under the
current Task authorization while other findings await Human input. A
Human-routed finding never authorizes a correction, external action or broader
repository access by itself. Existing dependencies and review barriers still
apply to the correction's execution and integration.

`keep_open` retains an unresolved finding. It is not a waiver, a passing review,
an evidence substitute or an external-action grant. Forge can retain an exact
applicable prior answer for unchanged findings in later reports, recording
provenance to the original Human decision instead of fabricating another Human
answer. Current scope and authority must still match. Changed findings or
inapplicable authority require a new decision; unrelated authorized corrections
can continue meanwhile. Required P0/P1 resolution and Gate checks remain intact.

When a new report contains a retained hold and a new Human question, the
summary uses a rationale from the findings still awaiting a decision.
Individual dispositions and saved holds remain intact. The UI uses the
exact report and coordinator Execution to display the assessment. If the
decision lacks the Execution, the matching source request can supply it.

The decision panel shows an earlier answer as context only when a complete
set of finding IDs matches within the Task and the answer predates the new
request. Truncated lists and capture decisions are excluded from this
comparison. No selection is inherited. Different capture instructions,
recommendations or authority remain separate. The task-wide answer count
includes distinct answered requests only. Cancelled, superseded and old
unanswered requests remain in history.

The panel estimates the signed-in user's active time in this tab from
successive interactions at most 30 seconds apart on the same answerable
card. Page visibility changes and window blur break the interval. Only
aggregate milliseconds are saved in session storage per user and Task.
Storage failure leaves an in-memory estimate. No events or answers are
sent for this measurement. An absent estimate means unknown. Time spent
elsewhere, including reviewing a PR, needs separate accounting.

V214 allows an earlier positive Task version in the frozen decision context.
Blocking, recovering or updating a Task can advance its version without changing
the finding. Forge checks the finding ID and digest, repository-set revision,
authorization, team, envelope, review policy and answering owner's or admin's
current membership. A resolution or a later correction decision prevents reuse.
An existing unanswered question can be superseded when all of its bound findings
have matching current hold receipts. This applies even when the report has no
local corrections or its HEAD has advanced. The correction writer still requires
its own exact source. No turn, round or new Human answer is needed for retirement.

Recovery of already-triaged mixed reports uses the original exact report,
coordinator disposition and current authorization. It creates only missing
corrections with an idempotent receipt. Human answers received after local
corrections have started reuse existing work and cannot duplicate it or bypass
normal rework limits. An explicit later Human `correct` answer takes precedence
over a prior hold for its exact bound findings. Historical scope is read from
the original frozen source or resume brief; missing proof is never filled from
current settings. Hold reuse, appended correction batches and closure of a
redundant question revalidate their exact authority inside the write
transaction. A redundant open question may be explicitly closed with
retained decision provenance; neither its history nor the original answer is
deleted or rewritten.

An explicit Human `correct` answer may append corrections for its exact unresolved
findings after another correction advances the integrated HEAD. The original
report and decision stay immutable; V195 checks current authority, frozen scope,
repository-set and policy pins, the answering Human, finding identity, absence of
a newer answer, and the round budget in the same write transaction. Each new
correction link must start at the current integrated HEAD. Automatic recovery of
persisted coordinator triage still requires its original report HEAD to be current;
it cannot borrow the more permissive Human source check.

V197 preserves every existing range rework round, correction batch, dependent
foreign key, trigger, view and index while widening only their persisted round
storage to the same 1..1000 range as `task_autonomy_limits`. It does not raise,
reset or refund a budget; the current per-Task `max_rework_rounds` still
authorizes each correction, and replay never consumes another round.

A transactional correction-batch guard rejection is recorded as
`review.correction_batch_rejected`. This terminal failure fails the request and
wake before acknowledging the completion event, so unrelated completed work can
continue. Locking, I/O and unknown database errors remain retryable; pause remains
a deferral. No failure creates correction evidence or refunds a preparation turn.

Overview presents the actual local work and any current Human question as
separate facts. A historical aggregate `human` disposition alone does not mean
that a person has another unanswered question, or that no correction exists.

This continuation preserves INV-016 (WorkUnit scope), INV-018 (independent
Review), INV-029 (durable review feedback), INV-030 (core-enforced authority)
and INV-038 (visibility grants no mutation authority). It does not advance
TaskLifecycle or release a review barrier through a retained Human answer.

## Reading findings and answering a Human question

ReviewReport Artifacts and the immutable finding ledger are the source of truth.
The Task's Review section presents finding severity, evidence, requirement and
file/line locations; a review-finding Human question presents the same detail
beside its choices. Carried-forward findings keep their original report and
finding identities even when a later report asks for a decision. A PR comment
or Task conversation can summarize and link to that evidence, but is not a
replacement for the exact report or a recorded Human answer.

Successive reports may retain the same unresolved Human findings. When a newer
applicable question replaces an equivalent unanswered question, Forge records
explicit supersession provenance and moves the earlier question to history.
Equivalence requires matching finding identities/digests, options and current
frozen authority/scope; titles or creation times alone are not proof. Existing
corrections for technical findings remain linked and intact. Different or only
partially overlapping questions remain distinct. New range questions pin the
Human finding digests in their internal resume binding; historical questions
without those optional pins still use their immutable finding ledger evidence.
Supersession never fabricates
an answer, resolves a finding, waives review, changes a budget or starts a model
turn; final checks and the state change happen atomically.

A newer exact question may already be answered when reconciliation runs (V202).
Its bound continuation is checked without copying that answer to the older
question. An older Task version alone does not keep a stale question actionable;
the replacement must pin the current Task and all findings, options, repository,
policy, team, envelope and authorization checks still apply.

A range Human answer appends only corrections not already linked, pending under
another report, or resolved. Existing correction owners remain intact. The saved
Human note is included in new correction scope without expanding authorization.
An exact completed Human continuation that failed with
`review_correction_owner_active` can use saved-effect recovery (V203) from the
Task decision panel. Recovery is an explicit Human action, preserves the failed
output and answer, and does not start another model turn.

## Review

Review is an Execution admitted under a TaskRole with `formal_review`. Human and Agent reviewers use
the same domain record. The review Artifact records criteria, findings,
severity where useful, verdict, questions, references, the Evidence
considered, and the exact subject: Task, Workspace, base/head commit, snapshot
digest, and, when the review targets a WorkUnit result, the reviewed WorkUnit
version and result Execution/Artifact identity.

Prepare the initial reviewer WorkUnit with a `review_subject` naming the source
WorkUnit. While the source is open, its result version is unset. Accepting the
source freezes its admitted version, completed Execution, commit, Workspace,
and snapshot digest in the completion transaction. Later allocation or prompt
edits before acceptance therefore cannot leave the review bound to an obsolete
preparation version. A stale subject insertion racing completion is rejected.
The review becomes runnable only after the exact result is frozen.

Human reviewers submit through the reviewer WorkUnit's `review-report` route;
Forge creates the provenance attempt internally. Agent reviewers run through
ordinary WorkUnit dispatch. Both preserve contributor independence.

A review report that requests changes finishes its own review WorkUnit and is a
valid result, but it does not accept the reviewed implementation and does not
satisfy an approval Gate. A technical reviewer failure produces no valid
negative report.

## Commit-range review and coverage

New repository Tasks use commit-range review automatically. If the Project has
no configured review policy, Task creation derives a standard policy: R1,
automatic triggers, required coverage, one reviewer, and size thresholds of
800 changed lines or 25 files. The policy is pinned to the new Task without
changing Project configuration. An explicit Project policy takes precedence;
clearing it returns future repository Tasks to the standard fallback. Repo-less
Tasks do not derive a fallback, but still copy any explicit Project policy.
Existing Tasks are never retrofitted.

The `project_default` Task source denotes the effective Project default,
including the standard fallback. Fallback creation records a system domain
event with `policy_origin: forge_default`; it does not claim that a Human set
Project policy. Historical ownerless Projects retain their previous behavior:
automatic fallback requires a canonical owner and exact owner membership.

The Task policy is the authority for its coverage requirement, trigger mode,
reviewer role, quorum and checkpoint limit. Saved team defaults select a unique
formal reviewer role, preferring `reviewer` and otherwise the first canonical
formal-review role when several exist. This selection runs for each new Task
using the fallback; later team changes never rewrite existing Task policies.
Without a saved formal reviewer role, the required role is `reviewer`.
Coordination preflight reports a missing capability or unavailable/ambiguous
reviewer assignment before starting the coordinator. It does not manufacture
membership or drop required coverage. Checkpoint admission still revalidates
independence against the actual contributors.

R0 does not require coverage; R1 and R2 do. Risk controls review timing, not
whether repository changes are represented as commit ranges. Critical packet
work calls for intermediate checkpoints as well as final coverage. Historical
Tasks without a policy retain result review until an owner/admin explicitly
sets a Task policy.

The first successful Task integration pins the repository review base from its
`target_before_sha`. A checkpoint freezes a range from that base or the covered
frontier to an exact successful integration head. A caller may request a
checkpoint by repository and reason, but cannot choose either commit. Each
checkpoint creates reviewer WorkUnits with a single-repository read-only
range, its digest, and frozen input findings. A range reviewer Execution has no
scalar Workspace or base/head commit columns; the frozen range, checkout
digests, and report ledger are its exact subject. Result-review WorkUnits remain
available for non-repository deliverables; repository-backed range review does
not review a sequence of implementation WorkUnits one by one.

Coverage is derived per writable repository from the exact base, candidate,
integrated range graph, acceptable report quorum and open findings. The API
reports reviewed ranges and reports, the covered frontier, unreviewed commit
count, P0–P3 counts, active checkpoint, status and snapshot digest. A changed
repository is covered when valid reviewed ranges connect its pinned base to its
current integrated candidate and no P0/P1 finding remains open. History
rewrites, unknown bases and unrecorded commits fail closed. ValidationRun
evidence stays separate and does not substitute for review coverage.

An active plan checkpoint is also a deterministic launch barrier for dependent
work. Once every WorkUnit named by the checkpoint that actually writes the
checkpoint repository is completed and integrated there, a WorkUnit that
transitively depends on any named boundary WorkUnit cannot be admitted until the
current review baseline reaches the repository's latest integrated head through
current pass ranges and the exact boundary head is inside that durable
integration path. The reviewed checkpoint must belong to the current Task review
policy revision and the reviewed range to the current repository-set revision.
The latest checkpoint attempt must be reviewed with a `pass`; a missing review, a
newer queued or active attempt, a `request_changes` report, a stale head, an
unreviewed later integration, an old-policy pass, or an open P0/P1 finding blocks
admission. A first request_changes review followed by a full corrected range pass
from the original baseline releases the barrier; a partial delta pass after an
unreviewed baseline does not. The barrier never applies to a WorkUnit that is
itself a member of that checkpoint, so multi-unit checkpoints such as a combined
secrets packet or final coverage can produce their own members. A checkpoint is
scoped to the repositories each named WorkUnit actually writes; it never invents
a write in another repository. Formal review WorkUnits are exempt so they can
create the pass that releases other work. Superseded checkpoints and incomplete
boundaries do not block anything, and independent WorkUnits remain runnable.
Explicit plan checkpoints are scheduled under the current policy for R1 as well
as R2; risk class controls review defaults, not whether an explicitly declared
critical boundary is honored. The same relation is enforced by database
admission and provider-start guards, not only by preflight or UI state. Preflight
reports `awaiting_review_checkpoint` with the exact plan key and repository. The
barrier does not create a review, change a verdict, merge, push, or waive a
finding.

When a policy revision invalidates a pass at the coverage frontier and an
open consumer still depends on it, the scheduler requests a new review from
the pinned base to the latest integrated head. It preserves the old verdict,
charges the ordinary repository budget and uses normal reviewer admission.
When an active coordinator turn prevents activation, the next reconciliation
reuses the exact queued reservation for that policy, reason and integrated head.
The overview distinguishes historical coverage from consumers waiting for
a current pass. Only live Executions count as running work.

A range triage input may occupy 256 KiB of the 512 KiB runtime context. Its
typed output remains limited to 64 KiB. An unstarted request stranded by the
former input limit can resume on the same wake only with an exact current
report, producer, authorization and running dispatch. A permanent context
failure ends the request. No finding or Human answer is changed by recovery.

Range reports use `structured_findings` and `resolutions`; both can be empty,
and the legacy string `findings` must be empty for this report kind. Finding
locations are checked against the frozen range. A finding remains open until a
valid later range resolves it or a Human waiver is recorded. Waiver requires an
active Human Task member or Project owner/admin, a rationale and a non-empty
reference. P0 is never waivable. Commit attribution and re-baselining are
owner/admin Human decisions with exact version or coverage-revision checks.
`evidence_considered` names only exact persisted Evidence or Artifact inputs
supplied to the review and is empty when none are supplied; diff/HEAD, path,
command, and `AGENTS.md`/`CLAUDE.md` observations belong in the summary,
criteria, or findings, while frozen input findings are tracked through
`resolutions`.

The Task review panel shows the policy and per-repository coverage summary.
SSE review events are invalidation hints; clients fetch the authoritative
policy, checkpoint, finding and coverage records over REST.

A typed approval requirement follows a durable review line from its source
result through exact correction and review rounds. It is satisfied only by a
favorable report over the latest result on that line. A pass over an earlier
result and a completion dependency do not approve a later correction.

A reviewer may inspect changes, ask a question, request validation, pass, or
request changes. It does not directly mutate implementation work through a
review verdict.

PR9 Gate policies pin an exact ReviewReport ID/digest, its producing reviewer
Execution, verdict, subject, and permitted actor set. A Gate may also pin an
exact ValidationRun and Evidence pair. Neither input substitutes for the
other, and no reviewer verdict directly advances Task lifecycle.

## Multiple reviewers

Reviewer TaskRoles may be independent, partitioned, or collaborative:

* independent reviewers deliberately do not contaminate one another;
* partitioned reviewers cover distinct scopes;
* collaborative reviewers discuss before a Gate resolves.

A Gate can require all or a configured subset. One pass never hides another
reviewer's failure.

## Rework

The flow keeps request-changes in the exact ReviewReport and evaluates its Gate
as unsatisfied. A TaskRole needs `request_rework` and an explicit route before
it can request a correction. Manual mode is the default; automatic processing
requires an owner/admin policy. One idempotent domain operation over that exact report creates a
correction WorkUnit and a new reviewer WorkUnit, records their dependency,
provenance, and result subject, and consumes one bounded per-Task rework round
atomically. Replaying the same idempotency key consumes nothing and returns the
same units. The dispatcher performs the external starts; the rework operation
does not.

Opening a correction advances the line by the exact reviewed result. Another
reviewer's later report over that same result does not prevent a valid
request-changes report from opening the round. The new pending result clears
the line's previous approval while preserving every historical revision.

The previous implementation and review units are not reopened or rewritten.
A later review sees the correction result, not the earlier version. An
independent Human reviewer cannot have contributed to the reviewed result. An
Agent may reuse the same saved profile with a fresh Task/role-isolated native
session; contributor session history and forks cannot cross into review. Exhaustion, missing
assignment, unresolved disagreement, or expanded scope produces an explicit
human decision instead of an automatic approval. Rework receipts do not release
blocks owned by unrelated causes. Historical reviewer and implementer
Executions remain unchanged.

Quality requests are durable routing records, not ReviewReports. A
`delivery_correction` request names an exact ReviewReport source and the
responsible implementation route; it does not fabricate a reviewer verdict or
a ValidationRun. Review independence remains enforced by the existing review
line, Human contributor checks, and Agent role-session isolation.


## Related delivery concepts

See the [coordinator orchestration contract](orchestration.md), [Gate policy](gates.md), and [PR feedback loop](pr-feedback-loop.md).

## Autonomous correction continuation

A commit-range ReviewFindings turn uses schema 3 with one disposition per
required finding. Prompt selection and completion resolve the same persisted
report subject; the runtime supplies its exact context under `review_findings`.
The accepted triage creates Artifact-bound corrections with exact finding links,
repository scope, and eligible contributor allocation. Generic coordinator
WorkUnit creation cannot substitute for that operation while triage is pending.

A running `prepare_and_execute` Task prepares those allocated corrections and
integrates their completed results through exact current-authority admission.
The integration receipt binds an immutable range-correction source. Replay
preserves the same result and operation. The scheduler reviews the corrected
integrated head from the required review baseline. A passing report must also
explicitly resolve earlier P0/P1 findings before checkpoint consumers run.

Corrections for one Task repository also share a durable ownership fence. While
an earlier correction is open, or completed without a terminal integration
receipt, later preparation, Execution admission, and provider Start are deferred
for that repository only; unrelated repositories and WorkUnits remain eligible.
A correction Workspace prepared before a later integration advances the head is
fenced as stale rather than rebased or destroyed. Successful or unchanged
integration releases ownership, so a genuinely newer failing review can request
the next correction; automatic triage from an older reviewed head does not
reapply stale work. Across reports, an overlapping correct finding is deferred
through its exact persisted triage row. That preserves the report, digest,
instructions, and finding binding without creating a duplicate correction,
spending another rework round, or starting another provider turn. The existing
explicit integration/recovery route remains available for a terminal conflict.

One narrowly bounded recovery applies to the historical schema-2 prompt supplied
for a schema-3 range turn. A new request retains the same current authorization,
report, digest, and reviewer producer; the failed request and its response remain
historical evidence. Its retry ledger allows one repair per source, uses the
normal turn budget, and excludes stale, paused, revoked, superseded, already
triaged, and Project batch sources. It never interprets the rejected aggregate
response as finding-level decisions.

Answered decisions are collapsed as history in Overview. Once their continuation
is recorded, current WorkUnit readiness supplies the active-work banner; a saved
answer alone never implies that an Agent has started.

## Coordinator quota recovery

A terminal coordinator Execution is reconciled from its exact durable terminal
event even after an interrupted event delivery. Typed provider unavailability
parks its own wake until the persisted deadline, then normal same-Agent admission
continues without resetting consumed turns or attempts. A repository's exhausted
review-checkpoint budget remains a visible Task blocker; it does not stop terminal
reconciliation, event processing, or recovery of other Tasks.

The Task journey shows coordinator availability separately from worker retries.
An owner/admin who owns the Agent account may explicitly retry before a saved
wait expires. An immutable Human intent binds exactly one next wake attempt and
permits one cached-usage probe. Provider rejection restores waiting. Repeated
HTTP requests with the same key do not start extra work. A different profile,
revoked or paused authority, an active attempt, or an uncertain provider Start
cannot be overridden by this control. Existing work and review decisions remain
unchanged.

## Automatic reviewer preflight recovery

Automatic range scheduling recomputes reviewer eligibility and attribution for
the requested range. An old unavailable-reviewer preflight is not inherited as
current eligibility. In a running automatic Task with a fresh prepare-and-execute
authorization and a current eligible independent assignment, obsolete ancestor
preflights without a frozen range may be superseded transactionally when the new
checkpoint is queued. This exception does not retry cognitive reviews, change
membership, approve a verdict, erase consumed budget, or bypass Human retries
for other blocked review conditions. Overview shows persisted review blockers
ahead of team recovery and links directly to the checkpoint retry controls.


Increasing only the Task checkpoint allowance preserves an exact Human `correct`
answer for a historical reviewed range (V208). All other policy and authority
pins remain binding, and correction starts from the current integrated head.
If applying that saved answer previously failed on the policy revision, the
owner/admin can retry the saved effects without another model turn. The original
failure and consumed budgets remain recorded. Overview surfaces failed answer
continuations even alongside active work. A shared current checkpoint appears
once for its recovered results, with reviewer activity distinguished from a
queued checkpoint; Review links directly to the reviewer WorkUnit.


### Invalid report recovery

A rejected version-2 range report retains the original failed Execution and its
error. V209 records its exact reviewer WorkUnit version, checkpoint, range and
input-finding digest under the current coordination grant. A typed
`repair_review_report {source_execution_id}` coordinator action authorizes its
next normal independent reviewer attempt; Rust rechecks the current grant,
Actor, role, source wake and frozen subject. Ordinary launch cannot bypass that
receipt. The authorization and its exact typed coordinator action receipt commit
together; recovery can finish a receipt for an already durable authorization
without another model turn or retry grant. The same recovery applies inside a
Project batch under its live grant, including repairs queued before a restart or
pause. The reviewer receives the actual parser/validation failure plus the
full range contract, including the closed P0/P1/P2/P3 severity set. The reviewer
owns the new judgment and acceptance still requires its valid report and Gates.
The ordinary failure budget bounds these attempts. Exhaustion stops new work
and stays visible in Overview and the failure-retry budget panel. It does not
prevent an already-running admitted worker from capturing its exact result.

Failure policy v4 defaults per authorized series are 16 request-changes reviews,
12 failed validations, 32 Execution failures, 8 WorkUnit integration failures
and one Task merge failure. Existing receipts and overrides retain their original
policy/version and consumption. Changing defaults does not rewrite a historical
exhaustion; its exact owner/admin-approved retry override remains required.

The checkpoint policy accepts 1–128 reviews per repository, with a standard
default of 64. Its owner-controlled allowance remains separate from correction
rounds and failure retries; increasing it does not accept a report or reset
consumption.

### One-time development evidence

An evidence search over an unchanged head is not another review round. When an
independent report already inspected the same base, head, policy revision and
Human context, the reviewer reads only what the frozen inputs need. Missing
proof stays open under its original ID with the sources inspected, the absent
observation and the minimum permission required. New P0/P1 evidence is still
reported. Without that earlier report the reviewer receives the complete range
assignment.

After an independent evidence search, a Project owner or admin can **check
readiness** for a single eligible finding. This is a local check. The operator
prepares a development adapter with secure access and a synthetic fixture on
the server. See [adapter setup](../deployment.md#development-evidence-adapter).
If either prerequisite is missing, the UI shows what the team needs. The owner
can check again, provide existing sanitized material in Review inputs, request
only local changes or keep the finding open.

A successful check shows the exact scope. Explicit approval binds one
collection and its correction to the same decision. Forge checks again on
answer and provider Start. A changed or unavailable setup at Start permits
only local corrections and leaves the authorization unissued. A later worker
cannot inherit it. The adapter handles access. Workers receive only sanitized
observations and must never repeat collection.

The overview and decision history distinguish an unavailable prerequisite,
an uncertain attempt, reported observations and an independent resolution.
A missing receipt, including historical worker instructions from V218, leaves
collection unverified. No automatic replay is allowed. Existing holds, review
requirements, integration checks and merge authority remain in force.
