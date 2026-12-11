import { useId, useState } from 'react'
import { useQueries } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import {
  edgePath,
  layoutProjectGraph,
  NODE_HEIGHT,
  NODE_WIDTH,
} from '@/features/project-plan/graph-layout'
import type {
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
  if (unit.status === 'cancelled') return 'Cancelled'
  if (unit.readiness.active_execution_ids.length) return 'Running'
  if (unit.readiness.awaiting_acceptance) return 'Result awaiting acceptance'
  if (unit.readiness.awaiting_integration) return 'Integration pending'
  if (unit.status === 'completed') return 'Completed'
  if (!unit.assigned_actor) return 'Actor required'
  if (unit.readiness.unsatisfied_dependency_ids.length) return 'Dependencies pending'
  if (unit.readiness.awaiting_review_approval) return 'Review approval pending'
  if (dispatch) return dispatch.reason ?? dispatch.state.replaceAll('_', ' ')
  return unit.readiness.runnable ? 'Ready for admission checks' : 'Needs attention'
}

type Props = {
  units: WorkUnitResponse[]
  selectedId: string | null
  onSelect: (id: string) => void
  actorLabel: (unit: WorkUnitResponse) => string
  dispatchUnits?: WorkUnitDispatchResponse[]
}

export function WorkUnitNavigator({
  units,
  selectedId,
  onSelect,
  actorLabel,
  dispatchUnits = [],
}: Props) {
  const marker = useId().replaceAll(':', '')
  const [search, setSearch] = useState('')
  const [history, setHistory] = useState(false)
  const [zoom, setZoom] = useState(0.8)
  const queries = useQueries({
    queries: units.map((unit) => ({
      queryKey: ['work-unit-dependencies', unit.id, unit.version],
      queryFn: () => apiFetch<WorkUnitDependencyResponse[]>(`/work-units/${unit.id}/dependencies`),
      staleTime: 30_000,
    })),
  })
  const dependencies = queries.flatMap((query) => query.data ?? [])
  const loading = queries.some((query) => query.isPending)
  const failed = queries.some((query) => query.isError)
  const needle = search.trim().toLocaleLowerCase()
  const visible = units.filter(
    (unit) =>
      (history || unit.status === 'open' || unit.id === selectedId) &&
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
      <Input
        aria-label="Find a WorkUnit"
        placeholder="Find work by title, actor, role or ID"
        value={search}
        onChange={(event) => setSearch(event.target.value)}
      />
      <div
        role="list"
        aria-label="WorkUnit list"
        className="grid max-h-72 gap-2 overflow-auto sm:grid-cols-2"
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
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="mr-auto font-medium">WorkUnit dependency graph</h3>
        <Button
          size="sm"
          variant="outline"
          aria-label="Zoom out WorkUnit graph"
          onClick={() => setZoom((value) => Math.max(0.4, value - 0.1))}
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
        WorkUnit. Dashed arrows mark unmet prerequisites. Parent/child grouping does not create
        dependencies.
      </p>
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
          role="region"
          aria-label="WorkUnit dependency graph"
          className="max-h-[32rem] overflow-auto rounded border bg-muted/10"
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
                    onClick={() => onSelect(unit.id)}
                    aria-pressed={selectedId === unit.id}
                    className={`absolute overflow-auto rounded-lg border bg-background p-3 text-left shadow-sm ${selectedId === unit.id ? 'border-primary ring-2 ring-primary' : 'border-border-subtle'}`}
                    style={{
                      left: position.x,
                      top: position.y,
                      width: NODE_WIDTH,
                      height: NODE_HEIGHT,
                    }}
                  >
                    <strong className="block text-sm">{unit.title}</strong>
                    <span className="mt-2 block text-xs">
                      {workUnitState(
                        unit,
                        dispatchUnits.find((item) => item.work_unit_id === unit.id),
                      )}
                    </span>
                    <span className="mt-2 block text-xs text-muted-foreground">
                      {unit.role} · {actorLabel(unit)}
                    </span>
                    <span className="mt-2 block break-all text-xs text-muted-foreground">
                      {unit.id}
                    </span>
                  </button>
                )
              })}
            </div>
          </div>
        </div>
      )}
    </section>
  )
}
