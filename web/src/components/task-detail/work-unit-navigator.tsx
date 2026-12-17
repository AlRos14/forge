import { currentWorkerModel } from './worker-activity'
import { useId, useRef, useState } from 'react'
import { useQueries } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Dialog } from '@/components/ui/dialog'
import {
  edgePath,
  layoutProjectGraph,
  NODE_HEIGHT,
  NODE_WIDTH,
} from '@/features/project-plan/graph-layout'
import type {
  ExecutionResponse,
  WorkUnitDependencyResponse,
  WorkUnitDispatchResponse,
  WorkUnitResponse,
} from '@/types/generated'

/** Display geometry only. Server dependencies and readiness remain authoritative. */
export function workUnitLevels(ids: string[], dependencies: WorkUnitDependencyResponse[]) {
  const known = new Set(ids)
  const incoming = new Map(ids.map((id) => [id, 0]))
  const successors = new Map(ids.map((id) => [id, new Set<string>()]))
  const levels = new Map(ids.map((id) => [id, 0]))
  for (const edge of dependencies) {
    if (!known.has(edge.work_unit_id) || !known.has(edge.depends_on_work_unit_id)) continue
    const children = successors.get(edge.depends_on_work_unit_id)!
    if (children.has(edge.work_unit_id)) continue
    children.add(edge.work_unit_id)
    incoming.set(edge.work_unit_id, incoming.get(edge.work_unit_id)! + 1)
  }
  const queue = ids.filter((id) => incoming.get(id) === 0)
  for (let index = 0; index < queue.length; index += 1) {
    const id = queue[index]
    for (const child of successors.get(id)!) {
      levels.set(child, Math.max(levels.get(child)!, levels.get(id)! + 1))
      incoming.set(child, incoming.get(child)! - 1)
      if (incoming.get(child) === 0) queue.push(child)
    }
  }
  return { levels, cyclic: queue.length !== ids.length }
}

export function workUnitState(unit: WorkUnitResponse, dispatch?: WorkUnitDispatchResponse) {
  if (unit.status === 'cancelled')
    return unit.retired_by_review ? 'Already fixed · no run needed' : 'Cancelled'
  if (unit.readiness.active_execution_ids.length) return 'Running'
  if (unit.readiness.awaiting_acceptance) return 'Result awaiting acceptance'
  if (unit.readiness.awaiting_integration) return 'Integration pending'
  if (unit.status === 'completed') return 'Completed'
  if (!unit.assigned_actor) return 'Actor required'
  if (unit.readiness.unsatisfied_dependency_ids.length) return 'Dependencies pending'
  if (unit.readiness.awaiting_review_approval) return 'Review approval pending'
  if (dispatch?.state === 'awaiting_review_checkpoint') return 'Waiting for prerequisite review'
  if (dispatch) return dispatch.reason ?? dispatch.state.replaceAll('_', ' ')
  return unit.readiness.runnable ? 'Ready for admission checks' : 'Needs attention'
}

function workTone(unit: WorkUnitResponse) {
  if (unit.readiness.active_execution_ids.length)
    return 'border-emerald-500 bg-emerald-50 text-emerald-950 dark:bg-emerald-950 dark:text-emerald-100'
  if (unit.status === 'completed')
    return 'border-slate-300 bg-slate-100 text-slate-700 dark:bg-slate-900 dark:text-slate-300'
  if (unit.status === 'cancelled') return 'border-slate-300 bg-background text-muted-foreground'
  if (unit.readiness.runnable)
    return 'border-sky-400 bg-sky-50 text-sky-950 dark:bg-sky-950 dark:text-sky-100'
  return 'border-amber-400 bg-amber-50 text-amber-950 dark:bg-amber-950 dark:text-amber-100'
}

type Props = {
  units: WorkUnitResponse[]
  selectedId: string | null
  onSelect: (id: string) => void
  actorLabel: (unit: WorkUnitResponse) => string
  dispatchUnits?: WorkUnitDispatchResponse[]
  executions?: ExecutionResponse[]
}

export function WorkUnitNavigator({
  units,
  selectedId,
  onSelect,
  actorLabel: assignedLabel,
  dispatchUnits = [],
  executions = [],
}: Props) {
  const actorLabel = (unit: WorkUnitResponse) =>
    currentWorkerModel(unit, executions) ?? assignedLabel(unit)
  const marker = useId().replaceAll(':', '')
  const [search, setSearch] = useState('')
  const [history, setHistory] = useState(false)
  const [zoom, setZoom] = useState(1)
  const [expanded, setExpanded] = useState(false)
  const viewport = useRef<HTMLDivElement>(null)
  const running = units.filter((unit) => unit.readiness.active_execution_ids.length > 0)
  const [focusRunning, setActivityOnly] = useState(false)
  const activityOnly = focusRunning && running.length > 0
  const queries = useQueries({
    queries: units
      .filter((unit) => unit.dependencies === undefined)
      .map((unit) => ({
        queryKey: ['work-unit-dependencies', unit.id, unit.version],
        queryFn: () =>
          apiFetch<WorkUnitDependencyResponse[]>(`/work-units/${unit.id}/dependencies`),
        staleTime: 30_000,
      })),
  })
  const dependencies = [
    ...units.flatMap((unit) => unit.dependencies ?? []),
    ...queries.flatMap((query) => query.data ?? []),
  ]
  const loading = queries.some((query) => query.isPending)
  const failed = queries.some((query) => query.isError)
  const needle = search.trim().toLocaleLowerCase()
  const visible = units.filter(
    (unit) =>
      (history || unit.status === 'open' || unit.id === selectedId) &&
      (!activityOnly || unit.readiness.active_execution_ids.length > 0) &&
      `${unit.title} ${unit.id} ${unit.role} ${actorLabel(unit)}`
        .toLocaleLowerCase()
        .includes(needle),
  )
  const graphIds = new Set(visible.map((unit) => unit.id))
  // Keep the actual prerequisites visible, including completed prerequisites.
  for (let changed = true; changed; ) {
    changed = false
    for (const edge of dependencies) {
      if (graphIds.has(edge.work_unit_id) && !graphIds.has(edge.depends_on_work_unit_id)) {
        graphIds.add(edge.depends_on_work_unit_id)
        changed = true
      }
    }
  }
  const graphUnits = units.filter((unit) => graphIds.has(unit.id))
  const geometry = workUnitLevels(
    graphUnits.map((unit) => unit.id),
    dependencies,
  )
  const layout = layoutProjectGraph(
    graphUnits.map((unit) => ({ key: unit.id, parallel_level: geometry.levels.get(unit.id) ?? 0 })),
  )
  const drawEdges = dependencies.filter(
    (edge) =>
      layout.positions.has(edge.work_unit_id) && layout.positions.has(edge.depends_on_work_unit_id),
  )
  const graphContent = (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="mr-auto font-medium">WorkUnit dependency graph</h3>
        <Button
          size="sm"
          variant="outline"
          onClick={() => {
            const box = viewport.current
            if (box)
              setZoom(
                Math.max(
                  0.2,
                  Math.min(1, box.clientWidth / layout.width, box.clientHeight / layout.height),
                ),
              )
          }}
        >
          Fit graph
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={!running.length}
          onClick={() => {
            setSearch('')
            setActivityOnly(true)
            viewport.current?.scrollTo?.({ top: 0, left: 0 })
          }}
        >
          Focus active work
        </Button>
        {activityOnly ? (
          <Button size="sm" variant="outline" onClick={() => setActivityOnly(false)}>
            Show all open work
          </Button>
        ) : null}
        <Button size="sm" variant="outline" onClick={() => setExpanded(!expanded)}>
          {expanded ? 'Close expanded graph' : 'Expand graph'}
        </Button>
        <Button
          size="sm"
          variant="outline"
          aria-label="Zoom out WorkUnit graph"
          onClick={() => setZoom((value) => Math.max(0.2, value - 0.1))}
        >
          −
        </Button>
        <span className="text-xs">{Math.round(zoom * 100)}%</span>
        <Button
          size="sm"
          variant="outline"
          aria-label="Zoom in WorkUnit graph"
          onClick={() => setZoom((value) => Math.min(1.5, value + 0.1))}
        >
          +
        </Button>
      </div>
      <p className="text-xs text-muted-foreground">
        Arrows connect a prerequisite to the work that depends on it. Select a node to inspect that
        WorkUnit. Dashed arrows mark unmet prerequisites. Colours show work state; arrows show
        declared dependencies.
      </p>
      <div aria-label="Work state legend" className="flex flex-wrap gap-3 text-xs">
        <span className="text-emerald-700 dark:text-emerald-300">● Running</span>
        <span className="text-sky-700 dark:text-sky-300">● Ready for admission checks</span>
        <span className="text-amber-700 dark:text-amber-300">● Waiting / needs attention</span>
        <span className="text-muted-foreground">● Completed / cancelled</span>
      </div>
      {loading ? (
        <p role="status">Loading declared dependencies…</p>
      ) : failed ? (
        <div role="alert">
          Some dependencies could not be loaded. The graph is unavailable until they are loaded.{' '}
          <Button
            size="sm"
            variant="outline"
            onClick={() =>
              void Promise.all(
                queries.filter((query) => query.isError).map((query) => query.refetch()),
              )
            }
          >
            Retry dependencies
          </Button>
        </div>
      ) : geometry.cyclic ? (
        <p role="alert">
          Dependency records contain a cycle. Inspect the work list; no execution order is inferred.
        </p>
      ) : (
        <div
          ref={viewport}
          role="region"
          aria-label="WorkUnit dependency graph"
          className={`${expanded ? 'h-[65vh]' : 'h-[34rem]'} overflow-auto rounded border bg-muted/10`}
        >
          <div style={{ width: layout.width * zoom, height: layout.height * zoom }}>
            <div
              className="relative"
              style={{
                width: layout.width,
                height: layout.height,
                transform: `scale(${zoom})`,
                transformOrigin: 'top left',
              }}
            >
              <svg
                aria-hidden="true"
                className="absolute inset-0"
                width={layout.width}
                height={layout.height}
              >
                <defs>
                  <marker
                    id={marker}
                    viewBox="0 0 10 10"
                    refX="8"
                    refY="5"
                    markerWidth="6"
                    markerHeight="6"
                    orient="auto-start-reverse"
                  >
                    <path d="M 0 0 L 10 5 L 0 10 z" fill="currentColor" />
                  </marker>
                </defs>
                {drawEdges.map((edge) => (
                  <path
                    key={`${edge.depends_on_work_unit_id}:${edge.work_unit_id}`}
                    data-work-unit-edge={`${edge.depends_on_work_unit_id}:${edge.work_unit_id}`}
                    d={
                      edgePath(
                        {
                          predecessor_key: edge.depends_on_work_unit_id,
                          successor_key: edge.work_unit_id,
                        },
                        layout.positions,
                      )!
                    }
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeDasharray={edge.satisfied ? undefined : '5 4'}
                    markerEnd={`url(#${marker})`}
                  />
                ))}
              </svg>
              {graphUnits.map((unit) => {
                const position = layout.positions.get(unit.id)!
                return (
                  <button
                    key={unit.id}
                    type="button"
                    onClick={() => {
                      setExpanded(false)
                      onSelect(unit.id)
                    }}
                    aria-pressed={selectedId === unit.id}
                    data-work-state={workUnitState(unit)}
                    className={`absolute overflow-auto rounded-xl border-2 p-4 text-left shadow-sm ${workTone(unit)} ${selectedId === unit.id ? 'ring-2 ring-primary ring-offset-2' : ''}`}
                    style={{
                      left: position.x,
                      top: position.y,
                      width: NODE_WIDTH,
                      height: NODE_HEIGHT,
                    }}
                  >
                    <span className="mb-2 flex items-center gap-2 truncate text-xs font-semibold">
                      <span
                        aria-hidden="true"
                        className={`h-2.5 w-2.5 rounded-full ${unit.readiness.active_execution_ids.length ? 'animate-pulse bg-emerald-600' : 'bg-current opacity-60'}`}
                      />
                      {workUnitState(
                        unit,
                        dispatchUnits.find((item) => item.work_unit_id === unit.id),
                      )}
                    </span>
                    <strong
                      className="line-clamp-2 min-h-10 text-sm leading-snug"
                      title={unit.title}
                    >
                      {unit.title}
                    </strong>
                    <span className="mt-3 flex items-center gap-2 text-sm font-medium">
                      <span
                        aria-hidden="true"
                        className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full border bg-background/70 text-xs"
                      >
                        {actorLabel(unit).slice(0, 2).toUpperCase()}
                      </span>
                      <span className="min-w-0">
                        <span className="block truncate">{actorLabel(unit)}</span>
                        <span className="block text-xs font-normal">{unit.role}</span>
                      </span>
                    </span>
                    {unit.readiness.unsatisfied_dependency_ids.length ? (
                      <span className="mt-2 block text-xs">
                        Waiting for {unit.readiness.unsatisfied_dependency_ids.length} prerequisites
                      </span>
                    ) : null}
                    <span className="mt-2 block text-xs opacity-70">Open work details</span>
                  </button>
                )
              })}
            </div>
          </div>
        </div>
      )}
    </div>
  )
  return (
    <section id="work-unit-navigation" aria-label="Existing WorkUnits" className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-semibold">
          Existing work · {units.filter((unit) => unit.status === 'open').length} open ·{' '}
          {units.length} total
        </h3>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={history}
            onChange={(event) => setHistory(event.target.checked)}
          />
          Include completed and cancelled work
        </label>
      </div>
      <div aria-label="Team activity" className="space-y-3 rounded-xl border bg-muted/20 p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="font-semibold">Team activity · {running.length} running WorkUnits</h3>
          <Button
            size="sm"
            variant="outline"
            onClick={() => {
              setSearch('')
              setActivityOnly(running.length > 0)
              setExpanded(true)
            }}
          >
            Open team graph
          </Button>
        </div>
        {running.length ? (
          <div className="grid gap-3 sm:grid-cols-2">
            {running.map((unit) => {
              const execution = executions.find((item) =>
                unit.readiness.active_execution_ids.includes(item.id),
              )
              return (
                <button
                  key={unit.id}
                  type="button"
                  className={`rounded-lg border-l-4 p-3 text-left ${workTone(unit)}`}
                  onClick={() => onSelect(unit.id)}
                >
                  <span className="block text-xs font-semibold">● Running · {unit.role}</span>
                  <strong className="mt-1 block">{actorLabel(unit)}</strong>
                  <span className="mt-1 block break-words text-sm">{unit.title}</span>
                  {execution ? (
                    <span className="mt-2 block text-xs">
                      Execution updated{' '}
                      <time dateTime={execution.updated_at}>
                        {new Date(execution.updated_at).toLocaleTimeString()}
                      </time>
                    </span>
                  ) : null}
                </button>
              )
            })}
          </div>
        ) : (
          <p className="text-sm text-muted-foreground">
            No worker is running. Inspect the waiting work below. Coordinator turns are shown in
            Overview.
          </p>
        )}
      </div>
      <Input
        aria-label="Find a WorkUnit"
        placeholder="Find work by title, actor, role or ID"
        value={search}
        onChange={(event) => setSearch(event.target.value)}
      />
      <div
        role="list"
        aria-label="WorkUnit list"
        className="grid max-h-72 min-w-0 gap-2 overflow-auto break-words sm:grid-cols-2"
      >
        {visible.map((unit) => (
          <button
            key={unit.id}
            type="button"
            aria-pressed={selectedId === unit.id}
            onClick={() => onSelect(unit.id)}
            className={`rounded border p-3 text-left text-sm ${selectedId === unit.id ? 'border-primary bg-primary/5' : 'border-border-subtle'}`}
          >
            <strong className="block">{unit.title}</strong>
            <span className="block text-xs">
              {workUnitState(
                unit,
                dispatchUnits.find((item) => item.work_unit_id === unit.id),
              )}
            </span>
            <span className="block text-xs text-muted-foreground">
              {unit.role} · {actorLabel(unit)}
            </span>
          </button>
        ))}
        {!visible.length ? (
          <p className="text-sm text-muted-foreground">
            No matching open work. Include completed and cancelled work to browse history.
          </p>
        ) : null}
      </div>
      {expanded ? (
        <Dialog
          open
          onOpenChange={setExpanded}
          ariaLabel="Team work graph"
          className="max-h-[96vh] w-[96vw] max-w-[96vw] overflow-auto p-3 sm:p-5"
        >
          {graphContent}
        </Dialog>
      ) : (
        graphContent
      )}
    </section>
  )
}
