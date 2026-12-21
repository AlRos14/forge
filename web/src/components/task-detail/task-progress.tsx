import { openTaskControl } from './saved-triage-recovery-panel'
import { useState } from 'react'
import { CaretRight } from '@phosphor-icons/react'
import { Link } from '@tanstack/react-router'
import {
  itemLabel,
  WorkProgress,
  useProgressText,
  type ProgressCounts,
} from '@/components/work-progress'
import type {
  WorkUnitResponse as Unit,
  WorkUnitDispatchResponse,
  ReviewFindingResponse,
  TaskLifecycleState,
} from '@/types/generated'
import type { ReviewFindingsDataState } from './task-review-triage'

const categories = ['planned', 'correction', 'review', 'recovery', 'other', 'cancelled'] as const
type Category = (typeof categories)[number]

function stage(unit: Unit, waiting: Set<string>) {
  if (unit.status === 'cancelled') return 'cancelled'
  if (unit.status === 'completed')
    return unit.readiness?.awaiting_integration ? 'integration' : 'doneItem'
  const r = unit.readiness
  if (r?.active_execution_ids?.length) return 'working'
  if (r?.awaiting_acceptance) return 'acceptance'
  if (r?.awaiting_review_approval || waiting.has(unit.id)) return 'reviewWait'
  if (r?.unsatisfied_dependency_ids?.length) return 'dependencyWait'
  if (!unit.assigned_actor) return 'unassigned'
  return r?.runnable ? 'prepared' : 'outstanding'
}

const blocked = new Set(['acceptance', 'reviewWait', 'dependencyWait', 'unassigned'])
function countsFor(items: Unit[], waiting: Set<string>) {
  const counts: ProgressCounts = { done: 0, active: 0, blocked: 0, pending: 0 }
  for (const item of items) {
    if (item.status === 'completed') counts.done++
    else if (item.readiness?.active_execution_ids?.length) counts.active++
    else if (blocked.has(stage(item, waiting))) counts.blocked++
    else counts.pending++
  }
  return counts
}

export function TaskProgress({
  projectId,
  lifecycle,
  units,
  state,
  dispatch,
  findings,
  findingsState,
  totalFindings,
  pendingRisks,
  onOpen,
  onReview,
}: {
  projectId: string
  lifecycle: TaskLifecycleState
  units: Unit[]
  state: ReviewFindingsDataState
  dispatch?: WorkUnitDispatchResponse[]
  findings: ReviewFindingResponse[]
  findingsState: ReviewFindingsDataState
  totalFindings?: number
  pendingRisks?: { p0: number; p1: number; p2: number; p3: number }
  onOpen: (id: string) => void
  onReview: () => void
}) {
  const text = useProgressText()
  const [selected, setSelected] = useState<Category | null>(null)
  const [scope, setScope] = useState<'all' | 'remaining' | 'finished'>('all')
  const [search, setSearch] = useState('')
  const [limit, setLimit] = useState(15)
  const interrupted = new Set(
    dispatch?.filter((item) => item.state === 'awaiting_recovery').map((item) => item.work_unit_id),
  )
  const waiting = new Set(
    dispatch
      ?.filter((item) => item.state === 'awaiting_review_checkpoint')
      .map((item) => item.work_unit_id),
  )
  const groups = new Map<Category, Unit[]>(categories.map((key) => [key, []]))
  for (const unit of units) {
    const kind = unit.status === 'cancelled' ? 'cancelled' : unit.progress_kind
    const category = categories.find((key) => key === kind) ?? 'other'
    groups.get(category)!.push(unit)
  }
  const openCount = new Set(findings.filter((f) => f.open).map((f) => f.id)).size
  const findingCount = totalFindings ?? new Set(findings.map((f) => f.id)).size
  const selectedUnits = selected ? groups.get(selected)! : []
  const visible = selectedUnits
    .filter(
      (unit) =>
        (scope === 'all' ||
          (scope === 'finished' ? unit.status === 'completed' : unit.status === 'open')) &&
        unit.title?.toLocaleLowerCase().includes(search.trim().toLocaleLowerCase()),
    )
    .sort(
      (a, b) =>
        Number(b.status === 'open') - Number(a.status === 'open') ||
        Number(Boolean(b.readiness?.active_execution_ids?.length)) -
          Number(Boolean(a.readiness?.active_execution_ids?.length)),
    )
  const showWork = state === 'loaded' && units.length > 0
  return (
    <section
      aria-labelledby="task-progress-title"
      className="min-w-0 overflow-hidden rounded-lg border bg-background"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 px-3 py-3">
        <h3 id="task-progress-title" className="font-semibold">
          {text('taskProgress')}
        </h3>
        <Link
          to="/projects/$projectId/plan"
          params={{ projectId }}
          className="text-sm text-primary hover:underline"
        >
          {text('backPlan')} ↗
        </Link>
      </div>
      {!showWork ? (
        <p className="px-3 pb-3 text-sm text-muted-foreground">
          {text(state === 'loading' ? 'loading' : state === 'error' ? 'failed' : 'empty')}
        </p>
      ) : (
        <>
          <div className="flex flex-wrap gap-x-4 gap-y-1 px-3 pb-2 text-xs text-muted-foreground">
            <span className="font-semibold text-foreground">
              {text(itemLabel(lifecycle) ?? lifecycle)}
            </span>
            <span>{text('unitBasis')}</span>
          </div>
          <div className="divide-y border-t">
            {categories.map((category) => {
              const items = groups.get(category)!
              if (!items.length) return null
              const counts = countsFor(items, waiting)
              const expanded = selected === category
              const archive = category === 'cancelled'
              return (
                <div key={category}>
                  <button
                    type="button"
                    aria-expanded={expanded}
                    onClick={() => {
                      setSelected(expanded ? null : category)
                      setScope('all')
                      setSearch('')
                      setLimit(15)
                    }}
                    className="grid w-full min-w-0 grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-1.5 px-3 py-2.5 text-left text-sm hover:bg-muted/40 focus-visible:ring-inset focus-visible:ring-2 focus-visible:ring-ring lg:grid-cols-[minmax(10rem,1fr)_minmax(6rem,1fr)_minmax(12rem,1.3fr)]"
                  >
                    <span className="flex items-center gap-2 font-medium">
                      <CaretRight
                        aria-hidden="true"
                        size={14}
                        className={expanded ? 'rotate-90' : ''}
                      />
                      {text(archive ? 'history' : category)}
                    </span>
                    {archive ? (
                      <span className="text-xs text-muted-foreground lg:col-span-2 sm:text-right">
                        {text('excludedUnits', { count: items.length })}
                      </span>
                    ) : (
                      <>
                        <span className="col-span-2 row-start-2 flex items-center gap-3 lg:col-span-1 lg:col-start-2 lg:row-start-1">
                          <WorkProgress counts={counts} />
                          <strong className="shrink-0 tabular-nums">
                            {counts.done} / {items.length}
                          </strong>
                        </span>
                        <span className="flex flex-wrap justify-end gap-x-2 text-right text-xs">
                          {counts.active > 0 && (
                            <span className="font-medium text-sky-800 dark:text-sky-300">
                              {text('working')} · {counts.active}
                            </span>
                          )}
                          {counts.blocked > 0 && (
                            <span className="text-amber-800 dark:text-amber-300">
                              {text('waiting')} · {counts.blocked}
                            </span>
                          )}
                          {counts.pending > 0 && (
                            <span className="text-muted-foreground">
                              {text('pending')} · {counts.pending}
                            </span>
                          )}
                          {counts.done === items.length && (
                            <span className="text-emerald-800 dark:text-emerald-300">
                              {text('finished')}
                            </span>
                          )}
                        </span>
                      </>
                    )}
                  </button>
                  {expanded && (
                    <div className="border-t bg-muted/20 p-3">
                      <div className="flex flex-wrap items-center gap-2">
                        {!archive &&
                          (['all', 'remaining', 'finished'] as const).map((key) => (
                            <button
                              key={key}
                              type="button"
                              aria-pressed={scope === key}
                              className="rounded border bg-background px-2 py-1 text-xs aria-pressed:border-primary aria-pressed:text-primary"
                              onClick={() => {
                                setScope(key)
                                setLimit(15)
                              }}
                            >
                              {text(key)}
                            </button>
                          ))}
                        <input
                          type="search"
                          aria-label={text('findUnit')}
                          placeholder={text('findUnit')}
                          value={search}
                          onChange={(event) => {
                            setSearch(event.target.value)
                            setLimit(15)
                          }}
                          className="ml-auto w-full min-w-0 rounded border bg-background px-2 py-1 text-sm sm:w-56"
                        />
                      </div>
                      <ul className="mt-2 divide-y">
                        {visible.slice(0, limit).map((unit) => (
                          <li key={unit.id}>
                            <button
                              type="button"
                              className="grid w-full min-w-0 gap-1 py-2 text-left text-sm hover:text-primary sm:grid-cols-[minmax(0,1fr)_auto] sm:gap-4"
                              onClick={() =>
                                interrupted.has(unit.id) &&
                                document.getElementById('task-interrupted-work')
                                  ? openTaskControl('task-interrupted-work')
                                  : onOpen(unit.id)
                              }
                            >
                              <span className="[overflow-wrap:anywhere]">{unit.title}</span>
                              <span className="text-xs font-medium text-muted-foreground">
                                {text(
                                  interrupted.has(unit.id)
                                    ? 'interruptedItem'
                                    : stage(unit, waiting),
                                )}{' '}
                                ↗
                              </span>
                            </button>
                          </li>
                        ))}
                      </ul>
                      {!visible.length && <p className="text-sm">{text('noMatches')}</p>}
                      {visible.length > limit && (
                        <button
                          type="button"
                          className="mt-2 text-sm text-primary hover:underline"
                          onClick={() => setLimit(limit + 15)}
                        >
                          {text('more', { count: visible.length - limit })}
                        </button>
                      )}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        </>
      )}
      {findingsState === 'loading' && (
        <p
          aria-live="polite"
          className="border-t bg-muted/20 px-3 py-2 text-sm text-muted-foreground"
        >
          {pendingRisks && Object.values(pendingRisks).some((n) => n > 0) && (
            <strong className="mr-2 text-foreground">
              {text('riskCounts', pendingRisks)}
              {pendingRisks.p2 > 0 && ' · P2 × ' + pendingRisks.p2}
              {pendingRisks.p3 > 0 && ' · P3 × ' + pendingRisks.p3}
            </strong>
          )}
          {text('findingsLoading')}
        </p>
      )}
      {findingsState === 'loaded' && findingCount > 0 && (
        <button
          type="button"
          onClick={onReview}
          className="block w-full border-t bg-muted/20 px-3 py-2 text-left text-sm font-medium hover:underline"
        >
          {text('findings', { open: openCount, total: findingCount })} ↗
        </button>
      )}
    </section>
  )
}
