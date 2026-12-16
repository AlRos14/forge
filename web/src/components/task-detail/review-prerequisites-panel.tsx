import { useEffect, useState } from 'react'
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
  coverage: RepoReviewCoverageResponse[]
  checkpoints: ReviewCheckpointResponse[]
  stale?: boolean
  checking?: boolean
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
  canManage,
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
      (c) => c.repo_id === repoId && ['queued', 'in_review', 'pending'].includes(c.state),
    )?.id
  const hasDesign = waits.some((w) => w.disposition === 'wait_for_design')
  const hasEvidence = waits.some((w) => w.disposition === 'wait_for_evidence')
  const editorId = 'review-inputs-' + repoId
  const open = expanded && canManage
  const openLabel =
    hasDesign && hasEvidence ? 'waitAction' : hasDesign ? 'waitActionDesign' : 'waitActionEvidence'
  return (
    <div className="min-w-0 rounded-lg border border-amber-400/50 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-t-lg bg-muted/40 px-3 py-2">
        <strong className="min-w-0 [overflow-wrap:anywhere]">
          <RepositoryIdentity repoId={repoId} />
        </strong>
        {canManage ? (
          <Button
            type="button"
            size="sm"
            variant={open ? 'outline' : 'default'}
            aria-expanded={open}
            aria-controls={editorId}
            onClick={() => {
              setVisited(true)
              setExpanded(!open)
            }}
          >
            {text(open ? 'waitHide' : openLabel)}
          </Button>
        ) : (
          <span className="text-xs text-muted-foreground">{text('waitReadOnly')}</span>
        )}
      </div>
      {activeId ? (
        <p className="border-t p-3 text-xs">
          {text('waitInReview')}{' '}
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
                <span className="font-medium text-amber-800 dark:text-amber-300">
                  {prerequisiteLabel(f.disposition)}
                </span>
              </div>
              <p className="font-medium">{f.title}</p>
              {f.resume_when ? (
                <p className="whitespace-pre-wrap text-sm text-muted-foreground">{f.resume_when}</p>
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
