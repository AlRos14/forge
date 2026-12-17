import { useEffect, useState, type ReactNode } from 'react'
import { RepositoryIdentity } from '@/components/repository-identity'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { useOperabilityText } from '@/lib/operability-copy'
import type {
  ReviewFindingResponse,
  RepoReviewCoverageResponse,
  ReviewCheckpointResponse,
  Task,
} from '@/types/generated'
import { prerequisiteLabel } from './task-review-triage'
import { ReviewInputEditor } from './review-input-editor'

type Props = {
  task: Task
  waits: ReviewFindingResponse[]
  renderCapture?: (findingId: string) => ReactNode
  coverage: RepoReviewCoverageResponse[]
  checkpoints: ReviewCheckpointResponse[]
  stale?: boolean
  checking?: boolean
  savedDesigns?: ReadonlySet<string>
  checkingDesign?: boolean
  canManage: boolean
  canRequest: boolean
  onOpenFinding?: (id: string) => void
  onOpenReview: (id: string) => void
  onOpenResults: () => void
}

export function ReviewPrerequisites(props: Props) {
  const text = useOperabilityText()
  useEffect(() => {
    if (window.location.hash === '#task-review-inputs') {
      document.getElementById('task-review-inputs')?.scrollIntoView?.({ block: 'start' })
    }
  }, [props.task.id])
  const repositories = new Map<string, ReviewFindingResponse[]>()
  for (const f of props.waits) {
    const group = repositories.get(f.repo_id)
    if (group) group.push(f)
    else repositories.set(f.repo_id, [f])
  }
  return (
    <section
      id="task-review-inputs"
      className="min-w-0 scroll-mt-20 space-y-3"
      aria-labelledby="review-inputs-heading"
    >
      <h3 id="review-inputs-heading" className="text-base font-semibold">
        {text('waitTitle')} · {props.waits.length}
      </h3>
      {[...repositories].map(([repoId, waits]) => (
        <RepositoryWaits key={props.task.id + repoId} {...props} repoId={repoId} waits={waits} />
      ))}
    </section>
  )
}

function RepositoryWaits({
  task,
  repoId,
  waits,
  renderCapture,
  canManage,
  savedDesigns,
  checkingDesign,
  stale,
  checking,
  canRequest,
  onOpenFinding,
  onOpenReview,
  onOpenResults,
  coverage,
  checkpoints,
}: Props & { repoId: string }) {
  const text = useOperabilityText()
  const [expanded, setExpanded] = useState(false)
  const [visited, setVisited] = useState(false)
  const repo = coverage.find((r) => r.repo_id === repoId)
  const activeId =
    repo?.active_checkpoint_id ??
    checkpoints.find(
      (c) =>
        c.repo_id === repoId &&
        (!repo?.candidate_commit || !c.head_commit || c.head_commit === repo.candidate_commit) &&
        ['queued', 'in_review', 'pending'].includes(c.state),
    )?.id
  const active = checkpoints.find((c) => c.id === activeId && c.repo_id === repoId)
  const search = active?.reasons?.includes('evidence_search')
  const hasDesign = waits.some(
    (w) => w.disposition === 'wait_for_design' && !savedDesigns?.has(w.id),
  )
  const recorded = waits.some((w) => savedDesigns?.has(w.id))
  const needsDesign = hasDesign && !checkingDesign
  const hasEvidence = waits.some((w) => w.disposition === 'wait_for_evidence')
  const editorId = 'review-inputs-' + repoId
  const open = expanded && canManage
  const openLabel =
    needsDesign && hasEvidence
      ? 'waitAction'
      : needsDesign
        ? 'waitActionDesign'
        : recorded || checkingDesign
          ? 'waitViewInputs'
          : 'waitActionEvidence'
  return (
    <div
      className={`min-w-0 rounded-lg border text-sm ${needsDesign && canManage ? 'border-amber-400/50' : 'border-border-subtle'}`}
    >
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-t-lg bg-muted/40 px-3 py-2">
        <strong className="min-w-0 [overflow-wrap:anywhere]">
          <RepositoryIdentity repoId={repoId} />
        </strong>
        {canManage ? (
          <Button
            type="button"
            size="sm"
            variant={open || !needsDesign ? 'outline' : 'default'}
            aria-expanded={open}
            aria-controls={editorId}
            onClick={() => {
              setVisited(true)
              setExpanded(!open)
            }}
          >
            {text(open ? 'waitHide' : openLabel)}
          </Button>
        ) : hasDesign ? (
          <span className="text-xs text-muted-foreground">{text('waitReadOnly')}</span>
        ) : null}
      </div>
      {hasEvidence ? (
        <p className="border-t bg-muted/20 px-3 py-2 text-sm">{text('waitTeamOwns')}</p>
      ) : null}
      {activeId ? (
        <p className="border-t p-3 text-xs">
          {search
            ? text(active?.state === 'in_review' ? 'waitSearchReview' : 'waitSearchQueued')
            : text('waitInReview')}{' '}
          <button type="button" className="underline" onClick={() => onOpenReview(activeId)}>
            {text('waitCheck')}
          </button>
        </p>
      ) : null}
      {!open ? (
        <ul className="divide-y border-t">
          {waits.map((f) => (
            <li key={f.id} className="min-w-0 space-y-1 px-3 py-2.5 [overflow-wrap:anywhere]">
              <div className="flex flex-wrap items-center gap-2 text-xs">
                <Badge variant="outline">{f.severity}</Badge>
                {f.disposition === 'wait_for_evidence' ? (
                  <>
                    <Badge variant="secondary">{text('waitTeam')}</Badge>
                    <span>{prerequisiteLabel(f.disposition)}</span>
                  </>
                ) : savedDesigns?.has(f.id) ? (
                  <span className="font-medium text-emerald-800 dark:text-emerald-300">
                    {text('waitSavedPending')}
                  </span>
                ) : (
                  <span className="font-medium text-amber-800 dark:text-amber-300">
                    {checkingDesign ? text('waitDesignTopic') : prerequisiteLabel(f.disposition)}
                  </span>
                )}
              </div>
              <p className="font-medium">{f.title}</p>
              {renderCapture?.(f.id)}
              {f.resume_when ? (
                savedDesigns?.has(f.id) || f.disposition === 'wait_for_evidence' ? (
                  <details className="text-sm text-muted-foreground">
                    <summary className="w-fit cursor-pointer">{text('waitCondition')}</summary>
                    <p className="mt-1 whitespace-pre-wrap">{f.resume_when}</p>
                  </details>
                ) : (
                  <p className="whitespace-pre-wrap text-sm text-muted-foreground">
                    {f.resume_when}
                  </p>
                )
              ) : null}
              {onOpenFinding ? (
                <button
                  type="button"
                  className="text-xs underline underline-offset-4"
                  id={'open-finding-' + f.id}
                  onClick={() => onOpenFinding(f.id)}
                >
                  {text('seeEvidence')}
                </button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      <fieldset className="min-w-0" id={editorId} hidden={!open} disabled={stale}>
        {visited && canManage ? (
          <ReviewInputEditor
            checking={checking}
            task={task}
            repoId={repoId}
            waits={waits}
            canRequest={canRequest && !activeId && Boolean(repo?.candidate_commit)}
            activeId={activeId}
            checkpoints={checkpoints}
            onOpenReview={onOpenReview}
            onOpenResults={onOpenResults}
          />
        ) : null}
      </fieldset>
    </div>
  )
}
