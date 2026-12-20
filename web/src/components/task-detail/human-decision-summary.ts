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

// The server may shorten long questions. Never infer the complete set from
// a shared prefix, or carry an earlier answer into the new request.
function findingSetKey(decision: HumanDecisionResponse) {
  if (decision.capture_finding_id || decision.development_capture_scope) return null
  const parsed = parseReviewFindingQuestion(decision)
  if (!parsed) return null
  const listed = decision.question.replace(reviewFindingQuestionPrefix, '').trim().split(/\s+/)
  if (
    listed.length !== parsed.findingIds.length ||
    listed.some((id, i) => id !== parsed.findingIds[i])
  )
    return null
  return JSON.stringify([decision.task_id, parsed.findingIds.toSorted()])
}

export function previousReviewAnswers(items: HumanDecisionResponse[]) {
  const history = new Map<string, HumanDecisionResponse[]>()
  for (const decision of items) {
    if (decision.state !== 'answered' || !decision.answered_at || !decision.answered_option_id)
      continue
    const key = findingSetKey(decision)
    const time = Date.parse(decision.answered_at)
    if (!key || !Number.isFinite(time)) continue
    const entries = history.get(key) ?? []
    entries.push(decision)
    history.set(key, entries)
  }
  for (const entries of history.values()) {
    entries.sort((a, b) => Date.parse(b.answered_at ?? '') - Date.parse(a.answered_at ?? ''))
  }
  return (decision: HumanDecisionResponse) => {
    const key = findingSetKey(decision)
    if (!key) return null
    const created = Date.parse(decision.created_at)
    const previous = history.get(key)?.find((item) => Date.parse(item.answered_at ?? '') <= created)
    if (!previous) return null
    const answer = previous.options.find(
      (option) => option.id === previous.answered_option_id,
    )?.label
    if (!answer) return null
    return {
      answer,
      authorizationChanged:
        previous.authorization_version != null &&
        decision.authorization_version != null &&
        previous.authorization_version !== decision.authorization_version,
      reportChanged:
        parseReviewFindingQuestion(previous)?.reportId !==
        parseReviewFindingQuestion(decision)?.reportId,
    }
  }
}

/** Presentation grouping only: source-specific answers and bindings remain separate. */
export function groupHumanDecisionRequests(items: HumanDecisionResponse[]) {
  const groups = new Map<string, HumanDecisionResponse[]>()
  for (const decision of items) {
    const set = findingSetKey(decision)
    const key = set
      ? JSON.stringify([
          set,
          parseReviewFindingQuestion(decision)?.reportId,
          decision.capture_instructions,
          decision.recommended_option_id,
          decision.recommendation_rationale,
          decision.authorization_version,
          decision.max_authority_effect,
          decision.options,
        ])
      : decision.id
    const group = groups.get(key)
    if (group) group.push(decision)
    else groups.set(key, [decision])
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
