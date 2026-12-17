# UI operability remediation

Baseline: `fe17a8abdb0845e164de66f8e1a5b7f0d84d9571`, PR 30.
Scope: the 2026-12-10 operability audit, A01–A17. Preserve Task authority,
installed data, immutable evidence and existing consumed budgets.

User instruction: no local Rust checks, builds, formatting or tests. Rust
validation runs in GitHub after implementation, commit and push. Frontend
checks may run locally. Install the GitHub-built result and restart the app;
the Human will unblock FP-003 from the UI. Do not answer its decisions,
increase its limits, assign its work or launch its Agents during this change.

## Implementation checklist

- [x] A01: typed correction-budget failure and exact Human effect retry using the saved coordinator output.
- [x] A02: 256/64 defaults, versioned Project defaults, consumed counters and direct budget controls.
- [x] A03: canonical equivalent review-question supersession and readable counts/history.
- [x] A04: bounded explicit setup/reconciliation for incomplete WorkUnits through current domain services.
- [x] A05: Project media and Task evidence input management; pinned reviewer context.
- [x] A06/A07: review policy editors and exact checkpoint retry.
- [x] A08: repository and immutable content preview before PR external approval.
- [x] A09: honest Actor loading/identity and complete lookup.
- [x] A10: loading/error/confirmed-empty states.
- [x] A11/A12: valid Operations links and complete Task search.
- [x] A13/A14: readable repository names and translated primary operation labels.
- [x] A15: explicit integration button after selecting an Execution.
- [x] A16: one actionable current step, direct controls and separated diagnostics.
- [x] A17: exact Human retry-exhaustion override through Proposal/Decision authority.
- [x] Required docs, migration and meaningful positive/negative regressions authored (Rust execution pending GitHub).
- [x] Frontend validation: GitHub Web PASS on 2af3623f (lint, typecheck, unit, build, browser smoke); Rust NOT RUN locally.
- [ ] Commit and push; exact-head GitHub validation/build; resolve failures.
- [ ] Backup, install and restart without unblocking FP-003; verify current state.

## Validation and handoff

Implementation is incomplete until the checklist and its recorded validation
are current. Component tests do not establish browser acceptance. A missing
browser must be reported without claiming a completed visual walkthrough.


Implementation choices:

- A03 reuses the existing V196 durable reconciler. UI grouping never asserts
  authority equivalence or propagates an answer between sources.
- A04 exposes allocation/setup and a bounded replacement draft for an unstarted
  incorrect scope. It retains the old identity as cancelled provenance and does
  not add a parallel automation grant for arbitrary historical WorkUnits.
- A05 uses a distinct Human context snapshot, not a fabricated Human Execution
  or formal Artifact producer. A trigger pins that revision in the range
  activation transaction. ZIP interpretation is explicitly manual.
- A14 localizes primary Task, autonomy and recovery controls through existing
  i18next resources. This is not a claim of complete product translation.

Validation so far: frontend TypeScript and ESLint PASS before the final test
fixture/catalogue changes; focused components 42/43 PASS (the remaining fixture
needed its new navigation provider). New regression tests cover distinct
finding counts and explicit version-bound saved-effect application. Full
component run is in progress. Rust is NOT RUN locally, including formatting.
Disposable installed-data-copy SQL checks: V199–V201 preserve all six Task
limits, consumption and authorization; foreign_key_check PASS. Exact saved
retry positive and wrong-cap/version/Human/output/authorization negatives PASS.
Evidence is under /tmp/forge-ui-remediation-20261210. These checks do not prove
Rust integration or browser acceptance. GitHub is still required.


GitHub preparation run 48545909500 completed successfully on
7524b67f12e8f11fe8c6d264ad00c5c36a7eb921. Its source SHA and patch checksum were
verified before applying the artifact. Rust formatting and TypeScript export
ran there, not locally. The lockfile now contains serde_json 1.0.157 (the prior
GitHub Security Audit identified advisories in 1.0.149). The format patch also
corrects a preexisting formatting failure in the executor adapter test.

The full local frontend suite produced 402/406 PASS. Its four failures were
fixtures expecting duplicated conditional budget controls, raw repository IDs,
or rendering the new query-owning create dialog without a QueryClient. Those
fixtures now reflect the intended behavior. The affected regression run is
47/47 PASS (regression-results-v3.json). Final exact-head GitHub Web and Rust
validation, build and installation are still pending.


Owner steering: deploy locally after frontend and known commit failures are
fixed and the GitHub bundle is available; do not wait for all CI to finish.
The owner will test while the remaining CI continues. No local Rust checks.

On beb20e4e, GitHub Web, Security Audit and Documentation Contract PASS; the
bundle build PASS. Rust found two unupdated private helper calls in tests,
preexisting Clippy expression style, three preservation tests unaware of V192's
intentional index replacement, and an API assertion expecting 15 remaining
rounds instead of the new default's 63. Those concrete failures are corrected;
Rust validation of the next commit remains pending GitHub. No failing runtime
bundle is installed, and no existing Task budget/decision has been changed.


GitHub Web and bundle build also PASS on 2af3623f. The next Clippy pass
identified two appended impl blocks after test modules and a preexisting
unhandled dispatcher Result in the quota test. Move the implementations before
tests and assert that Result; these corrections do not change runtime behavior.
Rebuild the resulting exact commit for the early local rollout. Full Rust CI
remains a separate pending validation and will not delay the owner's UI trial.
