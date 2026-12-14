import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { CaretRight } from '@phosphor-icons/react'
import {
  itemLabel,
  WorkProgress,
  useProgressText,
  type ProgressCounts,
} from '@/components/work-progress'
import type { ProjectPlanNodeResponse as Node } from '@/types/generated'

function group(node: Node): keyof ProgressCounts | 'cancelled' {
  if (node.lifecycle_state === 'cancelled') return 'cancelled'
  if (node.lifecycle_state === 'done') return 'done'
  // Graph readiness is about admission. Tasks in delivery cannot be admitted again.
  if (['ready_to_merge', 'merging'].includes(node.lifecycle_state)) return 'active'
  if (
    node.lifecycle_state === 'blocked' ||
    node.readiness === 'blocked' ||
    node.unsatisfied_task_ids.length ||
    node.dispatch_state === 'paused'
  )
    return 'blocked'
  return node.lifecycle_state === 'active' || node.running_executions > 0 ? 'active' : 'pending'
}

const tones = {
  active: 'text-sky-800 dark:text-sky-300',
  blocked: 'text-amber-800 dark:text-amber-300',
  pending: 'text-muted-foreground',
  done: 'text-emerald-800 dark:text-emerald-300',
  cancelled: 'text-muted-foreground',
}

function TaskLink({ node }: { node: Node }) {
  return (
    <Link
      to="/tasks/$taskId"
      params={{ taskId: node.task_id }}
      className="break-words font-medium underline-offset-4 hover:underline focus-visible:ring-2 focus-visible:ring-ring"
    >
      {node.title}
    </Link>
  )
}

function stateLabel(node: Node) {
  if (node.lifecycle_state === 'ready_to_merge') return 'ready_to_merge'
  if (node.lifecycle_state === 'merging') return 'merging'
  if (group(node) === 'blocked') {
    if (node.unsatisfied_task_ids.length) return 'waiting'
    if (node.dispatch_state === 'paused') return 'paused'
    return 'blockedItem'
  }
  if (node.lifecycle_state === 'ready' && !node.running_executions) return 'ready'
  const category = group(node)
  return itemLabel(category) ?? category
}

export function ProjectProgress({ nodes, hasPlan }: { nodes: Node[]; hasPlan: boolean }) {
  const text = useProgressText()
  const [filter, setFilter] = useState<keyof ProgressCounts | 'all'>('all')
  const [search, setSearch] = useState('')
  const byId = new Map(nodes.map((node) => [node.task_id, node]))
  const counts: ProgressCounts = { done: 0, active: 0, blocked: 0, pending: 0 }
  const phases = new Map<string, Node[]>()
  const cancelled: Node[] = []
  const matches = (node: Node) =>
    [node.title, node.phase]
      .join(' ')
      .toLocaleLowerCase()
      .includes(search.trim().toLocaleLowerCase())
  for (const node of nodes.toSorted((a, b) => a.parallel_level - b.parallel_level)) {
    const state = group(node)
    if (state === 'cancelled') {
      cancelled.push(node)
      continue
    }
    counts[state]++
    const key = node.phase?.trim() || ''
    if (!phases.has(key)) phases.set(key, [])
    phases.get(key)!.push(node)
  }
  const total = nodes.length - cancelled.length
  const shown = Array.from(phases)
    .map(([name, items]) => ({
      name,
      items,
      visible: items.filter(
        (node) => (filter === 'all' || group(node) === filter) && matches(node),
      ),
    }))
    .filter((phase) => phase.visible.length)
  const archived = cancelled.filter(matches)
  return (
    <section
      aria-labelledby="project-progress-title"
      className="min-w-0 overflow-hidden rounded-xl border bg-card"
    >
      <div className="space-y-3 p-4 sm:p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 id="project-progress-title" className="text-lg font-semibold">
            {total
              ? text(total === 1 ? 'projectSingle' : 'projectCount', { done: counts.done, total })
              : text('noCurrent')}
          </h2>
          <a
            href="#project-plan-graph"
            className="text-sm font-medium text-primary underline-offset-4 hover:underline"
          >
            {text('seeGraph')} ↓
          </a>
        </div>
        {!hasPlan && <p className="text-sm text-muted-foreground">{text('taskScope')}</p>}
        {total > 0 && (
          <>
            <WorkProgress counts={counts} />
            <div className="flex flex-wrap items-center gap-1.5">
              {(['all', 'active', 'blocked', 'pending', 'done'] as const).map((key) => (
                <button
                  type="button"
                  key={key}
                  aria-pressed={filter === key}
                  onClick={() => setFilter(key)}
                  className={`rounded-md border px-2.5 py-1.5 text-xs font-medium aria-pressed:border-primary aria-pressed:bg-primary/5 focus-visible:ring-2 focus-visible:ring-ring ${key === 'all' ? '' : tones[key]}`}
                >
                  {text(key)} · {key === 'all' ? total : counts[key]}
                </button>
              ))}
              <input
                type="search"
                aria-label={text('search')}
                placeholder={text('search')}
                value={search}
                onChange={(event) => setSearch(event.target.value)}
                className="ml-auto min-w-0 w-full rounded-md border bg-background px-3 py-1.5 text-sm sm:w-56"
              />
            </div>
          </>
        )}
      </div>
      {shown.map(({ name, items, visible }) => (
        <div key={name}>
          {(name || phases.size > 1) && (
            <h3 className="flex flex-wrap justify-between gap-2 border-y bg-muted/40 px-4 py-2 text-sm font-medium">
              <span className="break-words">{name || text('unphased')}</span>
              <span className="text-xs text-muted-foreground">
                {text('phaseCount', {
                  done: items.filter((n) => group(n) === 'done').length,
                  total: items.length,
                })}
              </span>
            </h3>
          )}
          <ul className="divide-y">
            {visible.map((node) => (
              <li
                key={node.task_id}
                className="grid min-w-0 gap-2 px-4 py-3 text-sm hover:bg-muted/20 sm:grid-cols-[9rem_minmax(0,1fr)_auto] sm:items-start"
              >
                <span className={`font-semibold ${tones[group(node)]}`}>
                  {text(stateLabel(node))}
                </span>
                <div className="min-w-0 [overflow-wrap:anywhere]">
                  <TaskLink node={node} />
                  {node.unsatisfied_task_ids.length > 0 && (
                    <div className="mt-1 flex flex-wrap gap-x-2 text-xs text-muted-foreground">
                      {text('needs')}
                      {node.unsatisfied_task_ids.map((id) => (
                        <span key={id} className="underline underline-offset-2">
                          {byId.has(id) ? <TaskLink node={byId.get(id)!} /> : text('unavailable')}
                        </span>
                      ))}
                    </div>
                  )}
                  {node.planned_work_units > 0 && (
                    <p className="mt-1 text-xs text-muted-foreground">
                      {text('planCount', {
                        done: node.completed_planned_work_units,
                        total: node.planned_work_units,
                      })}
                    </p>
                  )}
                </div>
                {node.running_executions > 0 ? (
                  <span className="text-xs font-medium text-sky-800 dark:text-sky-300">
                    {text('executions', { count: node.running_executions })}
                  </span>
                ) : (
                  node.lifecycle_state === 'active' && (
                    <span className="text-xs text-muted-foreground">{text('noneRunning')}</span>
                  )
                )}
              </li>
            ))}
          </ul>
        </div>
      ))}
      {!shown.length && total > 0 && (
        <p className="border-t px-4 py-3 text-sm">{text('noMatches')}</p>
      )}
      {cancelled.length > 0 && (
        <details className="group border-t px-4 py-3 text-sm">
          <summary className="flex cursor-pointer items-center gap-1 text-muted-foreground">
            <CaretRight className="group-open:rotate-90" aria-hidden="true" />
            {text('excluded', { count: cancelled.length })}
          </summary>
          <ul className="mt-2 space-y-2 [overflow-wrap:anywhere]">
            {archived.map((node) => (
              <li key={node.task_id}>
                <TaskLink node={node} />
              </li>
            ))}
          </ul>
          {!archived.length && shown.length > 0 && <p>{text('noMatches')}</p>}
        </details>
      )}
    </section>
  )
}
