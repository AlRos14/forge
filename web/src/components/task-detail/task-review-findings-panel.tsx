import { isReviewWait } from './review-prerequisites'
import { useOperabilityText } from '@/lib/operability-copy'
import { useEffect } from 'react'
import { openTaskControl } from './saved-triage-recovery-panel'
import { useTaskCoordinationQuery, useTaskReviewFindingsQuery } from '@/api/hooks'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'
import type { ReviewFindingResponse, TaskReviewTriageResponse } from '@/types/generated'
import {
  exactReviewTriage,
  ReviewFindingDetails,
  ReviewTriageDetails,
} from './review-finding-details'

type ReviewFindingReportGroup = {
  reportId: string
  findings: ReviewFindingResponse[]
}

function groupFindingsByReport(findings: ReviewFindingResponse[]): ReviewFindingReportGroup[] {
  const groups = new Map<string, ReviewFindingResponse[]>()
  for (const finding of findings) {
    const existing = groups.get(finding.report_artifact_id)
    if (existing) {
      existing.push(finding)
    } else {
      groups.set(finding.report_artifact_id, [finding])
    }
  }
  return [...groups.entries()].map(([reportId, groupedFindings]) => ({
    reportId,
    findings: groupedFindings,
  }))
}

function FindingReportGroup({
  group,
  triage,
}: {
  group: ReviewFindingReportGroup
  triage: TaskReviewTriageResponse | null
}) {
  return (
    <section
      className="min-w-0 space-y-2"
      aria-label={`Findings from ReviewReport ${group.reportId}`}
    >
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <h4 className="text-sm font-semibold">
          {group.findings.some((finding) => finding.open) ? 'Open findings' : 'Findings'}
        </h4>
        <details className="text-xs text-muted-foreground">
          <summary className="flex w-fit cursor-pointer flex-wrap items-center gap-1 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            Source ReviewReport <code className="break-all">{group.reportId.slice(0, 8)}…</code>
          </summary>
          <div className="mt-1 flex min-w-0 items-center gap-1">
            <code className="break-all">{group.reportId}</code>
            <CopyReferenceButton value={group.reportId} label="source ReviewReport ID" />
          </div>
        </details>
      </div>
      {triage?.review_report_artifact_id === group.reportId ? (
        <ReviewTriageDetails triage={triage} />
      ) : null}
      <ul className="space-y-2">
        {group.findings.map((finding) => (
          <li
            id={`review-finding-${finding.id}`}
            key={finding.id}
            tabIndex={-1}
            className="min-w-0 scroll-mt-20 rounded focus:ring-2 focus:ring-ring"
          >
            <ReviewFindingDetails finding={finding} />
          </li>
        ))}
      </ul>
    </section>
  )
}

export function TaskReviewFindingsPanel({
  taskId,
  focusedFindingId,
  onOpenInputs,
}: {
  onOpenInputs?: () => void
  taskId: string
  focusedFindingId?: string | null
}) {
  const text = useOperabilityText()
  const findingsQuery = useTaskReviewFindingsQuery(taskId)
  const coordinationQuery = useTaskCoordinationQuery(taskId)
  const request = coordinationQuery.data?.latest_request ?? null
  const triage =
    request?.kind === 'review_findings'
      ? exactReviewTriage(
          coordinationQuery.data?.review_triage,
          request.review_report_artifact_id,
          request.execution_id,
        )
      : null
  const findings = findingsQuery.data?.items ?? []
  const openFindings = findings.filter((finding) => finding.open)
  const earlierFindings = findings.filter((finding) => !finding.open)
  const urgent = openFindings.filter(
    (item) => isReviewWait(item) || ['p0', 'p1'].includes(item.severity.toLowerCase()),
  )
  const remaining = openFindings.filter((item) => !urgent.includes(item))
  const openGroups = groupFindingsByReport(urgent.length ? urgent : openFindings)
  const earlierGroups = groupFindingsByReport(earlierFindings)
  const loaded = !findingsQuery.isLoading && !findingsQuery.isError
  const hasMore = Boolean(findingsQuery.data?.next_cursor)
  const targetReady = focusedFindingId && findings.some((item) => item.id === focusedFindingId)
  useEffect(() => {
    if (targetReady) openTaskControl(`review-finding-${focusedFindingId}`)
  }, [focusedFindingId, targetReady])

  return (
    <section className="space-y-3 rounded-lg border p-4" aria-labelledby="review-findings-title">
      <div>
        <h3 id="review-findings-title" className="font-semibold">
          Review findings
        </h3>
        <p className="mt-1 text-xs text-muted-foreground">
          Read the evidence, requirements and affected files for each finding. Answer pending
          decisions in Overview.
        </p>
        {loaded ? (
          <div className="mt-1 flex flex-wrap items-center gap-1 text-xs text-muted-foreground">
            <Badge variant="outline">{openFindings.length} open</Badge>
            <Badge variant="outline">{earlierFindings.length} no longer open</Badge>
            {onOpenInputs && openFindings.some(isReviewWait) ? (
              <button
                type="button"
                className="ml-1 font-medium text-foreground underline underline-offset-4"
                onClick={onOpenInputs}
              >
                {text('waitReviewInput')}
              </button>
            ) : null}
          </div>
        ) : null}
      </div>

      {findingsQuery.isLoading ? (
        <p role="status" className="text-sm text-muted-foreground">
          Loading review findings…
        </p>
      ) : null}
      {findingsQuery.isError ? (
        <div
          role="alert"
          className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-destructive/40 p-3 text-sm text-destructive"
        >
          <p className="min-w-0 break-words">
            Review findings could not be loaded. Do not assume that no finding exists.
          </p>
          <Button size="sm" variant="outline" onClick={() => void findingsQuery.refetch()}>
            Retry findings
          </Button>
        </div>
      ) : null}
      {loaded && hasMore ? (
        <p role="status" className="text-sm text-muted-foreground">
          More review findings remain on the server. Forge does not claim this page is the complete
          ledger.
        </p>
      ) : null}
      {loaded && !hasMore && findings.length === 0 ? (
        <p className="text-sm text-muted-foreground">
          No structured review finding is recorded for this Task.
        </p>
      ) : null}

      {openGroups.length ? (
        <div className="space-y-3">
          {openGroups.map((group) => (
            <FindingReportGroup key={group.reportId} group={group} triage={triage} />
          ))}
        </div>
      ) : null}

      {urgent.length && remaining.length ? (
        <details className="min-w-0">
          <summary className="cursor-pointer text-sm font-medium">
            Other open findings ({remaining.length})
          </summary>
          <div className="mt-2 space-y-3">
            {groupFindingsByReport(remaining).map((group) => (
              <FindingReportGroup key={group.reportId} group={group} triage={triage} />
            ))}
          </div>
        </details>
      ) : null}
      {earlierGroups.length ? (
        <details className="min-w-0">
          <summary className="cursor-pointer text-sm font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            Earlier findings no longer open ({earlierFindings.length})
          </summary>
          <div className="mt-2 space-y-3">
            {earlierGroups.map((group) => (
              <FindingReportGroup key={group.reportId} group={group} triage={triage} />
            ))}
          </div>
        </details>
      ) : null}
    </section>
  )
}
