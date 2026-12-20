import { describe, expect, it } from 'vitest'
import type { HumanDecisionResponse } from '@/types/generated'
import {
  groupHumanDecisionRequests,
  humanDecisionSummary,
  previousReviewAnswers,
} from './human-decision-summary'
const report = '0115fa3e-c75f-4a75-8afe-5eb75594530d'
const findings = [
  '40aa10f4-5be3-8619-bd45-ecaaf965e543',
  '98faa6e6-a067-80fa-a7d5-15398ce7be77',
  'cb64a84d-96a3-8371-8e85-10fb2454da0d',
]
function question(id: string): HumanDecisionResponse {
  return {
    id,
    task_id: 'task-1',
    source_kind: 'coordination_request',
    source_id: `request-${id}`,
    raised_by_execution_id: null,
    recommended_option_id: null,
    recommendation_rationale: null,
    answered_by_user_id: null,
    answered_option_id: null,
    answer_note: null,
    answered_at: null,
    resumes_request_id: null,
    resume_request_id: null,
    version: 1,
    created_at: '2026-12-10',
    updated_at: '2026-12-10',
    state: 'open',
    authorization_version: 4,
    max_authority_effect: 'scope',
    options: [],
    question: `Choose how to handle the Human-routed findings in ReviewReport ${report}: ${findings.join(' ')}`,
    evidence_links: [{ kind: 'review_report', id: report, digest: null }],
  }
}
describe('Human decision presentation', () => {
  it('counts three distinct findings carried by two requests and retains both bindings', () => {
    const items = [question('a'), question('b')]
    expect(humanDecisionSummary(items)).toEqual({
      requests: 2,
      findings: 3,
      otherQuestions: 0,
      actions: 3,
    })
    const grouped = groupHumanDecisionRequests(items)
    expect(grouped).toHaveLength(1)
    expect(grouped[0].map((item) => item.id)).toEqual(['a', 'b'])
    expect(items.every((item) => item.state === 'open')).toBe(true)
  })
  it('keeps different options, authority and unrelated questions separate', () => {
    const different = { ...question('b'), authorization_version: 5 }
    const generic = { ...question('c'), question: 'Other question' }
    expect(groupHumanDecisionRequests([question('a'), different, generic])).toHaveLength(3)
    expect(humanDecisionSummary([question('a'), generic]).actions).toBe(4)
    expect(humanDecisionSummary([{ ...question('a'), state: 'superseded' }]).actions).toBe(0)
  })
  it('keeps distinct recommendations, capture scopes and partial lists separate', () => {
    const partial = {
      ...question('a'),
      question: question('a').question + '; 2 more are included in the linked report.',
    }
    const items = [
      question('one'),
      partial,
      { ...partial, id: 'b' },
      { ...question('c'), capture_finding_id: findings[0] },
      { ...question('d'), recommended_option_id: 'go' },
    ]
    expect(groupHumanDecisionRequests(items)).toHaveLength(items.length)
  })

  it('limits previous answers to the same task and complete finding set before this request', () => {
    const past: HumanDecisionResponse = {
      ...question('a'),
      state: 'answered',
      answered_at: '2026-12-09',
      answered_option_id: 'hold',
      options: [
        { id: 'hold', label: 'Wait', description: '', consequence: '', authority_effect: 'scope' },
      ],
    }
    const current = question('b')
    const previous = previousReviewAnswers([
      past,
      { ...past, id: 'later', answered_at: '2026-12-12' },
    ])
    expect(previous(current)).toEqual({
      answer: 'Wait',
      authorizationChanged: false,
      reportChanged: false,
    })
    expect(previous({ ...current, authorization_version: 5 })?.authorizationChanged).toBe(true)
    const otherReport = {
      ...current,
      question: current.question.replace(report, findings[1]),
      evidence_links: [{ kind: 'review_report', id: findings[1], digest: null }],
    }
    expect(previous(otherReport)?.reportChanged).toBe(true)
    expect(groupHumanDecisionRequests([current, otherReport])).toHaveLength(2)
    expect(previous({ ...current, development_capture_scope: 'dev' })).toBeNull()
    expect(previous({ ...current, task_id: 'other' })).toBeNull()
    expect(previous({ ...current, question: current.question.replace(findings[0], '') })).toBeNull()
    expect(previous({ ...current, question: current.question + '; 3 more' })).toBeNull()
    expect(previous({ ...current, capture_finding_id: findings[0] })).toBeNull()
    expect(previousReviewAnswers([{ ...past, state: 'cancelled' }])(current)).toBeNull()
    expect(
      previousReviewAnswers([{ ...past, development_capture_scope: 'dev' }])(current),
    ).toBeNull()
  })
})
