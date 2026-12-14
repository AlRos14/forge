import type { HumanDecisionResponse } from '@/types/generated'

const reviewFindingQuestionPrefix =
  /^Choose how to handle the Human-routed findings in ReviewReport ([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}):/i

export type ReviewFindingQuestion = {
  reportId: string
  findingIds: string[]
}

/**
 * Recognizes the exact review-finding request shape. Every other question keeps
 * its original wording.
 */
export function parseReviewFindingQuestion(
  decision: Pick<HumanDecisionResponse, 'question' | 'evidence_links'>,
): ReviewFindingQuestion | null {
  const match = decision.question.match(reviewFindingQuestionPrefix)
  if (!match) return null
  const reportId = match[1]
  if (
    !decision.evidence_links.some((link) => link.kind === 'review_report' && link.id === reportId)
  ) {
    return null
  }
  const findingIds = Array.from(
    decision.question
      .slice(match[0].length)
      .matchAll(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi),
    (finding) => finding[0],
  )
  return findingIds.length ? { reportId, findingIds: [...new Set(findingIds)] } : null
}

/** Counts requested findings separately from the durable requests containing them. */
export function humanDecisionSummary(items: HumanDecisionResponse[]) {
  const open = items.filter((item) => item.state === 'open')
  const findings = new Set<string>()
  let otherQuestions = 0
  for (const decision of open) {
    const parsed = parseReviewFindingQuestion(decision)
    if (parsed) parsed.findingIds.forEach((id) => findings.add(id))
    else otherQuestions += 1
  }
  return {
    requests: open.length,
    findings: findings.size,
    otherQuestions,
    actions: findings.size + otherQuestions,
  }
}

/** Presentation grouping only: source-specific answers and bindings remain separate. */
export function groupHumanDecisionRequests(items: HumanDecisionResponse[]) {
  const groups = new Map<string, HumanDecisionResponse[]>()
  for (const decision of items) {
    const parsed = parseReviewFindingQuestion(decision)
    const key = parsed
      ? JSON.stringify([
          parsed.findingIds.toSorted(),
          decision.authorization_version,
          decision.max_authority_effect,
          decision.options,
        ])
      : decision.id
    groups.set(key, [...(groups.get(key) ?? []), decision])
  }
  return [...groups.values()]
}

export function pendingRangeAuthorization(
  decision: HumanDecisionResponse,
  version: number | undefined,
) {
  return (
    version == null &&
    decision.state === 'open' &&
    decision.source_kind === 'coordination_request' &&
    decision.authorization_version != null &&
    (decision.range_question ?? parseReviewFindingQuestion(decision) !== null)
  )
}

/** Older range questions remain in history. A new team authorization cannot
 * apply a previous scope decision, even if its finding is still open. */
export function isPriorRangeQuestion(
  decision: HumanDecisionResponse,
  authorizationVersion: number | undefined,
) {
  return (
    decision.state === 'open' &&
    decision.source_kind === 'coordination_request' &&
    authorizationVersion !== undefined &&
    decision.authorization_version != null &&
    decision.authorization_version !== authorizationVersion &&
    (decision.range_question ?? parseReviewFindingQuestion(decision) !== null)
  )
}
