import type {
  HumanDecisionResponse,
  ReviewContextResponse,
  ReviewFindingResponse,
} from '@/types/generated'
import { parseReviewFindingQuestion } from './human-decision-summary'

export function isReviewWait(finding: ReviewFindingResponse) {
  return (
    finding.open &&
    (finding.disposition === 'wait_for_design' || finding.disposition === 'wait_for_evidence')
  )
}

export function reviewPrerequisites(
  findings: ReviewFindingResponse[],
  decisions: HumanDecisionResponse[],
  heldIds: string[],
) {
  const excluded = new Set(heldIds)
  for (const decision of decisions) {
    if (decision.state !== 'open') continue
    for (const id of parseReviewFindingQuestion(decision)?.findingIds ?? []) excluded.add(id)
  }
  // Findings can be carried across reports. Only the current ledger and
  // server-confirmed holds control the list, never the latest request's repo.
  const current = new Map(findings.map((f) => [f.id, f]))
  return [...current.values()]
    .filter((f) => isReviewWait(f) && !excluded.has(f.id))
    .sort(
      (a, b) =>
        Number(b.disposition === 'wait_for_design') - Number(a.disposition === 'wait_for_design') ||
        a.severity.localeCompare(b.severity),
    )
}

// A marker is only a way to find editable inputs in the existing context.
// Findings, dispositions and closure always come from the server ledger.
export function inputTitle(f: ReviewFindingResponse) {
  let title = '[' + f.id + ']'
  const encoder = new TextEncoder()
  for (const char of ' ' + f.title) {
    if (encoder.encode(title + char).length > 200) break
    title += char
  }
  return title
}
export function priorEntry(context: ReviewContextResponse, f: ReviewFindingResponse) {
  return context.entries.find((e) => e.repo_id === f.repo_id && e.title === inputTitle(f))
}
