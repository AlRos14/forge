# FirePOS onboarding friction

Recorded on 2026-12-02 during the first official FirePOS setup on Forge 0.9.3.
Status: the objective-only and repository-selection requirements remain open.
Commit-range review activation has been implemented and verified locally;
GitHub CI and release publication remain outstanding.

## Start from an objective

The Human should be able to create a Task with an objective such as
“Implementación de FP-003”. The coordinator should resolve the packet from
Project context, inherit the team's delivery methodology, inspect dependencies,
and prepare executable work. The Human should not need to reproduce the
agentic-engineering instructions, review policy, or technical coordination
settings in every Task. Missing or ambiguous packet context must be reported
explicitly rather than guessed.

Acceptance: given a Project with a saved team, accessible packet source, and
delivery policy, creating this Task leads to an inspectable coordinator plan.
The UI clearly distinguishes preparation from authorized execution. Requests
for Human decisions identify the actual missing context or authority boundary.

## Coordinator selects repositories

The current creation flow asks the Human to select repositories. The user
requests that the coordinator discover and propose the necessary repositories
from the Project and packet, including their primary, affected, and context
roles. Manual selection may remain an optional override, not a prerequisite.

Acceptance: the initial plan explains repository selection and writable scope,
without requiring a manual repository list first. Discovery uses only authorized
Project context. Scope grants follow the Project's explicit policy, with any
required Human approval attached to the concrete plan. Selection itself never
grants write authority or bypasses WorkUnit allocation and workspace leases.

The shipped 0.9.3 contract supports coordinator-proposed repository sets but
keeps the initial primary repository fixed through Task.repo_id. Supporting
coordinator selection of that initial primary requires an explicit design and
implementation change; hiding the selector alone does not address this issue.

## Commit-range review activation

Implemented on 2026-12-03: new repository Tasks derive and pin a standard
commit-range review policy when no explicit Project policy exists. The fallback
uses current saved reviewer roles without mutating Project policy or rewriting
existing Tasks. Missing reviewer configuration is reported before coordination
starts. The coordinator is instructed to add checkpoints for critical packet
work. FP-003 has an explicit Task-local R2 policy for its corrected proposal.

Focused DB, coordination, REST and Gate checks cover this change. A separate
free-text coordination-context parsing defect found while regenerating the
proposal is also fixed. Independent baseline and delta code review were
performed through real OpenCode/DeepSeek sessions.

## Remaining validation

This does not implement automatic initial repository selection or prove delivery
of the real FirePOS packet. Project-methodology inheritance and packet discovery
still need their own acceptance. CI, release publication and actual FP-003
implementation acceptance are not claimed here.
