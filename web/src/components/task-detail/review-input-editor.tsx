import { useRef, useState } from 'react'
import { useMutation, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { qk } from '@/api/query-keys'
import { reviewContextKey, saveReviewContext, useReviewContext } from '@/api/review-context'
import { ProjectMediaPanel, useProjectMedia } from '@/components/project-media-panel'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { getApiErrorCode, getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import { useOperabilityText } from '@/lib/operability-copy'
import type {
  CreateReviewCheckpointRequest,
  ReviewCheckpointResponse,
  ReviewContextEntry,
  ReviewContextResponse,
  ReviewFindingResponse,
  Task,
  UpdateReviewContextRequest,
} from '@/types/generated'
import { prerequisiteLabel } from './task-review-triage'

type Props = {
  task: Task
  repoId: string
  waits: ReviewFindingResponse[]
  checking?: boolean
  canRequest: boolean
  activeId?: string | null
  checkpoints: ReviewCheckpointResponse[]
  onOpenReview: (id: string) => void
  onOpenResults: () => void
}
type Answer = Pick<ReviewContextEntry, 'content' | 'media_asset_id'>
type Draft = { revision: number; answers: Record<string, Answer> }

// A marker is only a way to find editable inputs in the existing context.
// Findings, dispositions and closure always come from the server ledger.
function inputTitle(f: ReviewFindingResponse) {
  let title = '[' + f.id + ']'
  const encoder = new TextEncoder()
  for (const char of ' ' + f.title) {
    if (encoder.encode(title + char).length > 200) break
    title += char
  }
  return title
}
function priorEntry(context: ReviewContextResponse, f: ReviewFindingResponse) {
  return context.entries.find((e) => e.repo_id === f.repo_id && e.title === inputTitle(f))
}
function buildEntries(
  context: ReviewContextResponse,
  waits: ReviewFindingResponse[],
  draft: Draft | null,
) {
  const entries = context.entries.slice()
  for (const f of waits) {
    const answer = draft?.answers[f.id]
    if (!answer?.content.trim()) continue
    const previous = priorEntry(context, f)
    const entry = {
      title: inputTitle(f),
      repo_id: f.repo_id,
      content: answer.content.trim(),
      media_asset_id: answer.media_asset_id,
    }
    if (!previous) entries.push(entry)
    else if (previous.content !== entry.content || previous.media_asset_id !== entry.media_asset_id)
      entries[entries.indexOf(previous)] = entry
  }
  return entries
}

export function ReviewInputEditor(props: Props) {
  const text = useOperabilityText()
  const context = useReviewContext(props.task.id)
  if (!context.data)
    return (
      <p className="p-3" role={context.isError ? 'alert' : 'status'}>
        {context.isError ? (
          <>
            {text('waitLoadError')}{' '}
            <button type="button" className="underline" onClick={() => void context.refetch()}>
              {text('waitLoadRetry')}
            </button>
          </>
        ) : (
          text('waitLoading')
        )}
      </p>
    )
  return <InputForm {...props} context={context.data} />
}

function InputForm({
  task,
  repoId,
  waits,
  canRequest,
  checking,
  activeId,
  checkpoints,
  onOpenReview,
  onOpenResults,
  context,
}: Props & { context: ReviewContextResponse }) {
  const text = useOperabilityText()
  const client = useQueryClient()
  const media = useProjectMedia(task.project_id)
  const [filesOpen, setFilesOpen] = useState(false)
  const [draft, setDraft] = useState<Draft | null>(null)
  const [feedback, setFeedback] = useState<{ error: boolean; message: string } | null>(null)
  const [receipt, setReceipt] = useState<ReviewCheckpointResponse | null>(null)
  const [retry, setRetry] = useState(false)
  const [conflict, setConflict] = useState(false)
  const saving = useRef<UpdateReviewContextRequest | null>(null)
  const latest = checkpoints.find((c) => c.id === receipt?.id) ?? receipt
  const stale = conflict || Boolean(draft && draft.revision !== context.revision)
  const entries = buildEntries(context, waits, draft)
  const changed =
    entries.length !== context.entries.length || entries.some((e, i) => context.entries[i] !== e)
  const tooLarge =
    entries.length > 16 || new TextEncoder().encode(JSON.stringify(entries)).length > 65536
  const hasInput = waits.some((f) => priorEntry(context, f))
  const emptyEdit = waits.some((f) => {
    const edit = draft?.answers[f.id]
    return edit && !edit.content.trim() && (edit.media_asset_id || priorEntry(context, f))
  })
  const alreadyReviewed = Boolean(
    context.created_at &&
    checkpoints.some(
      (c) =>
        c.repo_id === repoId &&
        c.state === 'reviewed' &&
        Date.parse(c.created_at) >= Date.parse(context.created_at!),
    ),
  )
  const disabled = stale || tooLarge || Boolean(emptyEdit)
  const edit = (id: string, next: Answer) => {
    saving.current = null
    setFeedback(null)
    setRetry(false)
    setDraft({
      revision: draft?.revision ?? context.revision,
      answers: { ...draft?.answers, [id]: next },
    })
  }
  const refresh = () => {
    void client.invalidateQueries({ queryKey: qk.reviewFindings(task.id) })
    for (const key of [
      qk.reviewCheckpoints(task.id),
      qk.reviewCoverage(task.id),
      qk.taskCoordination(task.id),
      qk.workUnits(task.id),
      qk.taskDispatch(task.id),
    ]) {
      void client.invalidateQueries({ queryKey: key, exact: true })
    }
  }
  const fetchLatest = () =>
    client.fetchQuery({
      queryKey: reviewContextKey(task.id),
      queryFn: ({ signal }) =>
        apiFetch<ReviewContextResponse>(`/tasks/${task.id}/review-context`, { signal }),
      staleTime: 0,
      retry: false,
    })
  const submit = useMutation({
    retry: false,
    mutationFn: async (request: boolean) => {
      let snapshot = context
      setFeedback(null)
      setRetry(false)
      if (changed) {
        saving.current ??= {
          expected_revision: context.revision,
          entries,
          idempotency_key: crypto.randomUUID(),
        }
        snapshot = await saveReviewContext(task.id, saving.current)
        saving.current = null
        await client.cancelQueries({ queryKey: reviewContextKey(task.id) })
        client.setQueryData(reviewContextKey(task.id), snapshot)
        // An idempotent replay can return a newer current snapshot.
        if (snapshot.revision !== context.revision + 1) {
          setConflict(true)
          return
        }
        setDraft(null)
        setReceipt(null)
      }
      if (!request) {
        setFeedback({ error: false, message: text('waitSaved') })
        return
      }
      if (!changed) {
        const fresh = await fetchLatest()
        if (fresh.revision !== context.revision || fresh.digest !== context.digest) {
          setConflict(true)
          return
        }
      }
      // The two writes are independent. Retrying a failed checkpoint only
      // submits the saved revision. Never resubmit the context or a verdict.
      const body: CreateReviewCheckpointRequest = {
        repo_id: repoId,
        reason:
          'Assess new human input for outstanding review prerequisites, context revision ' +
          snapshot.revision,
        idempotency_key: 'review-input-' + repoId + '-' + snapshot.revision + '-' + snapshot.digest,
      }
      try {
        const cp = await apiFetch<ReviewCheckpointResponse>(
          `/tasks/${task.id}/review-checkpoints`,
          { method: 'POST', body: JSON.stringify(body) },
        )
        setReceipt(cp)
      } catch (error) {
        const noChange = getApiErrorCode(error) === 'review.range.nothing_to_review'
        setRetry(!noChange)
        setFeedback({
          error: true,
          message: noChange
            ? text('waitNoChange')
            : text('waitFailed') + ' ' + getApiErrorMessage(error),
        })
      } finally {
        refresh()
      }
    },
    onError: async (error) => {
      if (isApiStatus(error, 409)) {
        saving.current = null
        setConflict(true)
        await client.invalidateQueries({ queryKey: reviewContextKey(task.id) })
      } else
        setFeedback({ error: true, message: getApiErrorMessage(error, text('waitSaveFailed')) })
    },
  })
  const assets =
    media.data?.pages.flatMap((page) => page.items).filter((a) => a.availability === 'available') ??
    []
  const requestable = canRequest && (changed || (!latest && hasInput && !alreadyReviewed))
  return (
    <div className="min-w-0 space-y-3 border-t p-3">
      <p className="text-sm">{text('waitIntro')}</p>
      {waits.map((f) => {
        const saved = priorEntry(context, f)
        const value = draft?.answers[f.id] ?? saved ?? { content: '', media_asset_id: null }
        const design = f.disposition === 'wait_for_design'
        const inputId = 'answer-' + f.id
        return (
          <fieldset
            key={f.id}
            className="min-w-0 space-y-2 border-t pt-3 [overflow-wrap:anywhere]"
            disabled={submit.isPending}
          >
            <p className="text-xs font-medium text-muted-foreground">
              {f.severity} · {prerequisiteLabel(f.disposition)}
            </p>
            <label className="block font-semibold" htmlFor={inputId}>
              {f.title}
            </label>
            {f.resume_when ? (
              <p className="whitespace-pre-wrap" id={inputId + '-condition'}>
                {f.resume_when}
              </p>
            ) : null}
            {f.evidence ? (
              <details>
                <summary className="w-fit cursor-pointer text-xs underline">
                  {text('waitDetails')}
                </summary>
                <p className="mt-1 whitespace-pre-wrap text-xs">{f.evidence}</p>
              </details>
            ) : null}
            <Textarea
              id={inputId}
              aria-describedby={f.resume_when ? inputId + '-condition' : undefined}
              value={value.content}
              placeholder={text(design ? 'waitText' : 'waitExcerpt')}
              rows={3}
              onChange={(event) => edit(f.id, { ...value, content: event.target.value })}
            />
            {saved && draft?.answers[f.id] && saved.content !== value.content ? (
              <details>
                <summary className="cursor-pointer text-xs">{text('waitExisting')}</summary>
                <p className="whitespace-pre-wrap">{saved.content}</p>
              </details>
            ) : saved ? (
              <p className="text-xs text-muted-foreground">{text('waitAvailable')}</p>
            ) : null}
            {assets.length || value.media_asset_id ? (
              <label className="flex flex-wrap items-center gap-2 text-xs">
                {text('waitSource')}
                <select
                  className="max-w-full rounded border bg-background p-1"
                  value={value.media_asset_id ?? ''}
                  onChange={(e) => edit(f.id, { ...value, media_asset_id: e.target.value || null })}
                >
                  <option value="">{text('waitTextOnly')}</option>
                  {value.media_asset_id && !assets.some((a) => a.id === value.media_asset_id) ? (
                    <option value={value.media_asset_id}>{value.media_asset_id}</option>
                  ) : null}
                  {assets.map((a) => (
                    <option key={a.id} value={a.id}>
                      {a.original_filename}
                    </option>
                  ))}
                </select>
              </label>
            ) : null}
          </fieldset>
        )
      })}
      <p className="text-xs text-muted-foreground">{text('waitFileHint')}</p>
      {media.isError ? <p role="alert">{text('waitMediaError')}</p> : null}
      {media.hasNextPage ? (
        <Button
          size="sm"
          variant="outline"
          type="button"
          disabled={media.isFetchingNextPage}
          onClick={() => void media.fetchNextPage()}
        >
          {text('waitMoreFiles')}
        </Button>
      ) : null}
      <details onToggle={(e) => setFilesOpen(e.currentTarget.open)}>
        <summary className="w-fit cursor-pointer text-xs underline">{text('waitSources')}</summary>
        {filesOpen ? <ProjectMediaPanel projectId={task.project_id} canManage /> : null}
      </details>
      {stale ? (
        <div role="alert">
          {text('waitStale')}{' '}
          <Button
            type="button"
            variant="outline"
            size="sm"
            onClick={async () => {
              try {
                const fresh = await fetchLatest()
                setConflict(false)
                saving.current = null
                setDraft((current) => (current ? { ...current, revision: fresh.revision } : null))
                setFeedback(null)
              } catch {
                setFeedback({ error: true, message: text('waitLoadError') })
              }
            }}
          >
            {text('waitReload')}
          </Button>
        </div>
      ) : null}
      {tooLarge ? (
        <p role="alert">
          {text('waitOver')}{' '}
          <button type="button" className="underline" onClick={onOpenResults}>
            {text('context')}
          </button>
        </p>
      ) : null}
      {emptyEdit ? <p role="alert">{text('waitMissingExcerpt')}</p> : null}
      {!canRequest && !activeId ? <p>{text(checking ? 'waitChecking' : 'waitReady')}</p> : null}
      {feedback ? (
        <p role={feedback.error ? 'alert' : 'status'} className="break-words">
          {feedback.message}
        </p>
      ) : null}
      {latest ? (
        <p role="status">
          {text(
            latest.state === 'blocked'
              ? 'waitBlocked'
              : latest.state === 'reviewed' || latest.state === 'superseded'
                ? 'waitReviewed'
                : 'waitPending',
          )}{' '}
          <button type="button" className="underline" onClick={() => onOpenReview(latest.id)}>
            {text('waitCheck')}
          </button>
        </p>
      ) : null}
      {alreadyReviewed && !changed && !latest && hasInput ? <p>{text('waitNoChange')}</p> : null}
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          className="h-auto min-h-8 whitespace-normal"
          type="button"
          disabled={submit.isPending || !changed || disabled}
          onClick={() => submit.mutate(false)}
        >
          {text(submit.isPending && !submit.variables ? 'waitSending' : 'waitSave')}
        </Button>
        <Button
          size="sm"
          variant="outline"
          className="h-auto min-h-8 whitespace-normal"
          type="button"
          disabled={submit.isPending || !requestable || disabled}
          onClick={() => submit.mutate(true)}
        >
          {text(
            submit.isPending && submit.variables
              ? 'waitRequesting'
              : retry
                ? 'waitRetry'
                : changed
                  ? 'waitSubmit'
                  : 'waitRequest',
          )}
        </Button>
      </div>
    </div>
  )
}
