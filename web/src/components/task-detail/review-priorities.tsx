import { useProgressText } from '@/components/work-progress'
import { useOperabilityText } from '@/lib/operability-copy'
import { Badge } from '@/components/ui/badge'
import type {
  HumanDecisionResponse,
  ReviewFindingResponse,
  WorkUnitResponse,
} from '@/types/generated'
import { prerequisiteLabel, type ReviewFindingsDataState } from './task-review-triage'
import { parseReviewFindingQuestion } from './human-decision-summary'

/** One finding can appear in several reports, answers and corrections. Only
 * the server's current ledger decides whether it remains open. */
export function ReviewPriorities({
  findings,
  decisions,
  heldIds = [],
  units,
  unitsState,
  onOpenFinding,
}: {
  findings: ReviewFindingResponse[]
  decisions: HumanDecisionResponse[]
  heldIds?: string[]
  units: WorkUnitResponse[]
  unitsState: ReviewFindingsDataState
  onOpenFinding?: (id: string) => void
}) {
  const text = useOperabilityText()
  const progress = useProgressText()
  const byId = new Map(units.map((unit) => [unit.id, unit]))
  const pending = new Map<string, string>()
  const lastAnswer = new Map<string, HumanDecisionResponse>()
  for (const decision of decisions) {
    if (decision.state !== 'answered' && decision.state !== 'open') continue
    for (const id of parseReviewFindingQuestion(decision)?.findingIds ?? []) {
      if (decision.state === 'open') pending.set(id, decision.id)
      else {
        // The latest recorded answer is context. Only an exact, current hold
        // from the server determines whether the finding is still on hold.
        const prior = lastAnswer.get(id)
        if (
          !prior ||
          Date.parse(decision.answered_at ?? decision.created_at) >
            Date.parse(prior.answered_at ?? prior.created_at)
        )
          lastAnswer.set(id, decision)
      }
    }
  }
  const risks = [
    ...new Map(
      findings
        .filter((finding) => finding.open && ['P0', 'P1'].includes(finding.severity))
        .map((finding) => [finding.id, finding]),
    ).values(),
  ].sort(
    (a, b) =>
      a.severity.localeCompare(b.severity) || Number(pending.has(b.id)) - Number(pending.has(a.id)),
  )
  if (!risks.length) return null
  return (
    <section aria-labelledby="review-priorities-title" className="min-w-0 rounded-lg border">
      <h3 id="review-priorities-title" className="px-3 py-2 text-sm font-semibold">
        {text('openRisks')} · {risks.length}
      </h3>
      <ul className="divide-y border-t">
        {risks.map((finding) => {
          const corrections = (finding.correction_work_unit_ids ?? []).flatMap((id) => {
            const unit = byId.get(id)
            return unit && unit.status !== 'cancelled' ? [unit] : []
          })
          const active = corrections.some((unit) => unit.readiness?.active_execution_ids.length)
          const integrated = corrections.some((unit) =>
            unit.integrations?.some(
              (integration) =>
                integration.repo_id === finding.repo_id &&
                ['success', 'unchanged'].includes(integration.outcome),
            ),
          )
          const state =
            unitsState === 'loading'
              ? text('workLoading')
              : unitsState === 'error'
                ? text('workUnavailable')
                : active
                  ? text('correctionRunning')
                  : corrections.some((unit) => unit.status === 'open')
                    ? text('correctionWaiting')
                    : corrections.some((unit) => unit.readiness?.awaiting_integration)
                      ? text('integrationWaiting')
                      : integrated
                        ? text('verificationOutstanding')
                        : text('resolutionOutstanding')
          const decision = pending.get(finding.id)
          const held = !decision && heldIds.includes(finding.id)
          const waiting = !decision && !held ? prerequisiteLabel(finding.disposition) : null
          const choice = lastAnswer.get(finding.id)?.answered_option_id
          const history =
            choice === 'correct'
              ? text('priorCorrection')
              : choice === 'keep_open'
                ? progress('priorKeep')
                : null
          return (
            <li key={finding.id} className="flex flex-wrap items-start gap-2 p-3 text-sm">
              <Badge variant="outline">{finding.severity}</Badge>
              <div className="min-w-0 flex-1 basis-52">
                <p className="break-words font-medium">{finding.title}</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  {!held && !waiting && history ? (
                    <span className="font-medium text-foreground">{history} · </span>
                  ) : null}
                  {held ? progress('held') : (waiting ?? state)}
                </p>
                {waiting ? (
                  <div className="mt-1 break-words text-xs [overflow-wrap:anywhere]">
                    {finding.resume_when && <p>{finding.resume_when}</p>}
                    <p className="text-muted-foreground">{text('waitExplanation')}</p>
                  </div>
                ) : null}
              </div>
              {decision ? (
                <a
                  className="text-sm font-medium underline underline-offset-4"
                  href={`#human-decision-${decision}`}
                >
                  {text('decide')}
                </a>
              ) : onOpenFinding ? (
                <button
                  type="button"
                  className="text-xs underline underline-offset-4"
                  id={`open-finding-${finding.id}`}
                  onClick={() => onOpenFinding(finding.id)}
                >
                  {text('seeEvidence')}
                </button>
              ) : null}
            </li>
          )
        })}
      </ul>
    </section>
  )
}
