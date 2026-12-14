import { useOperabilityText } from '@/lib/operability-copy'
import { Badge } from '@/components/ui/badge'
import type {
  HumanDecisionResponse,
  ReviewFindingResponse,
  WorkUnitResponse,
} from '@/types/generated'
import type { ReviewFindingsDataState } from './task-review-triage'
import { parseReviewFindingQuestion } from './human-decision-summary'

/** One finding can appear in several reports, answers and corrections. Only
 * the server's current ledger decides whether it remains open. */
export function ReviewPriorities({
  findings,
  decisions,
  units,
  unitsState,
  onOpenFinding,
}: {
  findings: ReviewFindingResponse[]
  decisions: HumanDecisionResponse[]
  units: WorkUnitResponse[]
  unitsState: ReviewFindingsDataState
  onOpenFinding?: (id: string) => void
}) {
  const text = useOperabilityText()
  const byId = new Map(units.map((unit) => [unit.id, unit]))
  const pending = new Map<string, string>()
  const approved = new Set<string>()
  for (const decision of decisions) {
    if (decision.state !== 'answered' && decision.state !== 'open') continue
    for (const id of parseReviewFindingQuestion(decision)?.findingIds ?? []) {
      if (decision.state === 'open') pending.set(id, decision.id)
      else if (decision.answered_option_id === 'correct') approved.add(id)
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
          return (
            <li key={finding.id} className="flex flex-wrap items-start gap-2 p-3 text-sm">
              <Badge variant="outline">{finding.severity}</Badge>
              <div className="min-w-0 flex-1 basis-52">
                <p className="break-words font-medium">{finding.title}</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  {approved.has(finding.id) ? (
                    <span className="font-medium text-foreground">
                      {text('priorCorrection')} ·{' '}
                    </span>
                  ) : null}
                  {state}
                </p>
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
