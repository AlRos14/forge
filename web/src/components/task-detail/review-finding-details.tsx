import { Badge } from '@/components/ui/badge'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'
import type {
  ReviewFindingLocationResponse,
  ReviewFindingResponse,
  TaskReviewTriageResponse,
} from '@/types/generated'

import { prerequisiteLabel } from './task-review-triage'
import { useOperabilityText } from '@/lib/operability-copy'

function lineLabel(location: ReviewFindingLocationResponse): string {
  if (location.line_start === null && location.line_end === null) return 'line not recorded'
  if (
    location.line_start !== null &&
    location.line_end !== null &&
    location.line_start !== location.line_end
  ) {
    return `lines ${String(location.line_start)}-${String(location.line_end)}`
  }
  return `line ${String(location.line_start ?? location.line_end)}`
}

function ReferenceRow({
  label,
  value,
  copyLabel = label,
}: {
  label: string
  value: string
  copyLabel?: string
}) {
  return (
    <div className="grid min-w-0 gap-0.5 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)]">
      <dt className="font-medium">{label}</dt>
      <dd className="flex min-w-0 items-start gap-1">
        <code className="min-w-0 break-all">{value}</code>
        <CopyReferenceButton value={value} label={copyLabel} />
      </dd>
    </div>
  )
}

function FindingLocation({ location }: { location: ReviewFindingLocationResponse }) {
  const references: Array<[string, string]> = []
  if (location.work_unit_id) references.push(['WorkUnit', location.work_unit_id])
  if (location.execution_id) references.push(['Execution', location.execution_id])
  if (location.actor) {
    references.push(['Actor', `${location.actor.kind} ${location.actor.id}`])
  }

  return (
    <li className="min-w-0 rounded-md border border-border-subtle bg-background/50 p-2">
      <p className="min-w-0 break-all">
        <code className="text-xs">{location.path}</code>{' '}
        <span className="text-xs text-muted-foreground">· {lineLabel(location)}</span>
      </p>
      {references.length || location.attribution_kind !== 'unattributed' ? (
        <details className="mt-1 text-xs text-muted-foreground">
          <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            Location references
          </summary>
          <dl className="mt-1 space-y-1">
            <div>
              <dt className="font-medium">Attribution</dt>
              <dd>{location.attribution_kind.replaceAll('_', ' ')}</dd>
            </div>
            {references.map(([label, value]) => (
              <ReferenceRow
                key={`${label}:${value}`}
                label={label}
                value={value}
                copyLabel={`${label} reference`}
              />
            ))}
          </dl>
        </details>
      ) : null}
    </li>
  )
}

export function exactReviewTriage(
  triages: TaskReviewTriageResponse[] | undefined,
  reportId: string | null | undefined,
  executionId: string | null | undefined,
): TaskReviewTriageResponse | null {
  if (!reportId || !executionId) return null
  return (
    triages?.find(
      (triage) =>
        triage.review_report_artifact_id === reportId && triage.execution_id === executionId,
    ) ?? null
  )
}

export function ReviewTriageDetails({
  triage,
  decisionReportId = null,
}: {
  triage: TaskReviewTriageResponse
  decisionReportId?: string | null
}) {
  const reportMismatch = Boolean(
    decisionReportId && decisionReportId !== triage.review_report_artifact_id,
  )

  return (
    <div
      className="min-w-0 space-y-2 rounded-md border border-border-subtle bg-muted/20 p-3 text-sm"
      data-testid="review-triage-details"
    >
      <div className="flex flex-wrap items-center gap-2">
        <p className="font-medium">Coordinator assessment</p>
        <Badge variant="outline">{triage.disposition.replaceAll('_', ' ')}</Badge>
        {decisionReportId ? (
          <span className="text-xs text-muted-foreground">for the decision ReviewReport</span>
        ) : null}
      </div>
      <p className="break-words">
        <span className="font-medium">Rationale:</span>{' '}
        <span className="whitespace-pre-wrap">
          {triage.rationale.trim() || 'No rationale is recorded.'}
        </span>
      </p>
      {triage.instructions.trim() ? (
        <div className="space-y-1">
          <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
            Instructions
          </p>
          <p className="whitespace-pre-wrap break-words">{triage.instructions}</p>
        </div>
      ) : null}
      {reportMismatch ? (
        <p className="text-xs text-muted-foreground">
          This triage is recorded for ReviewReport{' '}
          <code className="break-all">{triage.review_report_artifact_id}</code>, not the decision
          ReviewReport <code className="break-all">{decisionReportId}</code>.
        </p>
      ) : null}
      <details className="text-xs text-muted-foreground">
        <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          Exact triage provenance
        </summary>
        <dl className="mt-1 space-y-1">
          <ReferenceRow
            label="ReviewReport"
            value={triage.review_report_artifact_id}
            copyLabel="triage ReviewReport ID"
          />
          <ReferenceRow
            label="Coordinator Execution"
            value={triage.execution_id}
            copyLabel="coordinator Execution ID"
          />
          {triage.reviewed_repo_id ? (
            <ReferenceRow
              label="Reviewed repository"
              value={triage.reviewed_repo_id}
              copyLabel="reviewed repository ID"
            />
          ) : null}
          {triage.review_work_unit_id ? (
            <ReferenceRow
              label="Review WorkUnit"
              value={triage.review_work_unit_id}
              copyLabel="review WorkUnit ID"
            />
          ) : null}
          {triage.retained_hold_finding_ids.length ? (
            <div className="grid min-w-0 gap-0.5 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)]">
              <dt className="font-medium">Retained holds</dt>
              <dd className="break-all">{triage.retained_hold_finding_ids.join(', ')}</dd>
            </div>
          ) : null}
          {triage.created_at ? (
            <div className="grid min-w-0 gap-0.5 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)]">
              <dt className="font-medium">Recorded</dt>
              <dd className="break-all">{triage.created_at}</dd>
            </div>
          ) : null}
        </dl>
      </details>
    </div>
  )
}

export function ReviewFindingDetails({
  finding,
  decisionReportId = null,
}: {
  finding: ReviewFindingResponse
  decisionReportId?: string | null
}) {
  const text = useOperabilityText()
  const wait = finding.open && prerequisiteLabel(finding.disposition)
  const visibleLocations = finding.locations.slice(0, 3)
  const additionalLocations = finding.locations.slice(3)
  const sourceReportDiffers = Boolean(
    decisionReportId && decisionReportId !== finding.report_artifact_id,
  )

  return (
    <article
      className="min-w-0 space-y-3 rounded-md border p-3"
      data-testid={`review-finding-${finding.id}`}
    >
      <div className="flex min-w-0 flex-wrap items-start gap-2">
        <Badge
          variant={
            finding.severity === 'P0' || finding.severity === 'P1' ? 'destructive' : 'outline'
          }
        >
          {finding.severity}
        </Badge>
        <div className="min-w-0 flex-1 space-y-1">
          <p className="break-words text-sm font-medium">{finding.title}</p>
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            <span>{finding.label}</span>
            <Badge variant="outline">
              {finding.open ? 'Open on current revision' : 'No longer open'}
            </Badge>
            {finding.disposition && !wait ? (
              <span>Recorded triage: {finding.disposition.replaceAll('_', ' ')}</span>
            ) : null}
          </div>
          {wait ? (
            <div className="break-words text-sm [overflow-wrap:anywhere]">
              <p className="font-medium">{wait}</p>
              <p>{finding.resume_when}</p>
              <p className="text-xs text-muted-foreground">{text('waitExplanation')}</p>
            </div>
          ) : null}
        </div>
      </div>

      <div className="space-y-1">
        <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          Evidence
        </p>
        <p className="whitespace-pre-wrap break-words text-sm">
          {finding.evidence.trim() || 'No evidence text is recorded.'}
        </p>
      </div>

      <div className="space-y-1">
        <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          Violated requirement
        </p>
        <p className="whitespace-pre-wrap break-words text-sm">
          {finding.invariant?.trim() || 'No explicit violated requirement is recorded.'}
        </p>
      </div>

      <div className="space-y-1">
        <p className="text-xs font-semibold uppercase tracking-wide text-muted-foreground">
          Locations ({String(finding.locations.length)})
        </p>
        {finding.locations.length ? (
          <>
            <ul className="space-y-1.5" aria-label={`Locations for ${finding.title}`}>
              {visibleLocations.map((location, index) => (
                <FindingLocation key={`${location.path}:${String(index)}`} location={location} />
              ))}
            </ul>
            {additionalLocations.length ? (
              <details className="text-xs text-muted-foreground">
                <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
                  Show {String(additionalLocations.length)} more location
                  {additionalLocations.length === 1 ? '' : 's'}
                </summary>
                <ul
                  className="mt-1.5 space-y-1.5"
                  aria-label={`Additional locations for ${finding.title}`}
                >
                  {additionalLocations.map((location, index) => (
                    <FindingLocation
                      key={`${location.path}:${String(index)}`}
                      location={location}
                    />
                  ))}
                </ul>
              </details>
            ) : null}
          </>
        ) : (
          <p className="text-sm text-muted-foreground">No file location is recorded.</p>
        )}
      </div>

      {sourceReportDiffers ? (
        <p className="rounded-md border border-border-subtle bg-muted/20 p-2 text-xs text-muted-foreground">
          Carried forward from an earlier review. Original evidence and source references are
          preserved below.
        </p>
      ) : null}

      <details className="min-w-0 text-xs text-muted-foreground">
        <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          Source report and provenance
        </summary>
        <dl className="mt-2 space-y-1">
          <ReferenceRow label="Finding" value={finding.id} copyLabel="finding ID" />
          <ReferenceRow
            label="Source ReviewReport"
            value={finding.report_artifact_id}
            copyLabel="source ReviewReport ID"
          />
          {decisionReportId ? (
            <ReferenceRow
              label="Decision ReviewReport"
              value={decisionReportId}
              copyLabel="decision ReviewReport ID"
            />
          ) : null}
          <ReferenceRow label="Repository" value={finding.repo_id} copyLabel="repository ID" />
          <ReferenceRow label="Range" value={finding.range_id} copyLabel="range ID" />
          <ReferenceRow
            label="Anchor commit"
            value={finding.anchor_commit}
            copyLabel="anchor commit"
          />
          {finding.created_at ? (
            <div className="grid min-w-0 gap-0.5 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)]">
              <dt className="font-medium">Recorded</dt>
              <dd className="break-all">{finding.created_at}</dd>
            </div>
          ) : null}
        </dl>
      </details>

      {finding.correction_work_unit_ids.length || finding.resolutions.length ? (
        <details className="min-w-0 text-xs text-muted-foreground">
          <summary className="w-fit cursor-pointer focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            Correction links and resolutions
          </summary>
          <div className="mt-2 space-y-2">
            {finding.correction_work_unit_ids.length ? (
              <div className="space-y-1">
                <p className="font-medium">Correction WorkUnits</p>
                <ul className="space-y-1">
                  {finding.correction_work_unit_ids.map((id) => (
                    <li key={id} className="flex min-w-0 items-center gap-1">
                      <code className="break-all">{id}</code>
                      <CopyReferenceButton value={id} label="correction WorkUnit ID" />
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
            {finding.resolutions.length ? (
              <div className="space-y-1">
                <p className="font-medium">Resolutions</p>
                <ul className="space-y-1">
                  {finding.resolutions.map((resolution) => (
                    <li key={resolution.id} className="min-w-0 rounded border p-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <Badge variant="outline">{resolution.outcome.replaceAll('_', ' ')}</Badge>
                        <span className="break-all">{resolution.created_at}</span>
                      </div>
                      <p className="mt-1 break-words">
                        Actor {resolution.actor.kind}:{resolution.actor.id}
                      </p>
                      {resolution.reference ? (
                        <p className="mt-1 break-words">Reference: {resolution.reference}</p>
                      ) : null}
                      {resolution.report_artifact_id ? (
                        <p className="mt-1 break-all">
                          Resolution ReviewReport {resolution.report_artifact_id}
                        </p>
                      ) : null}
                      {resolution.decision_id ? (
                        <p className="mt-1 break-all">
                          Resolution decision {resolution.decision_id}
                        </p>
                      ) : null}
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        </details>
      ) : null}
    </article>
  )
}
