import { useQuery } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import type { TaskFailureRetryStatus } from '@/types/generated'
import { openTaskControl } from './saved-triage-recovery-panel'

const labels: Record<string, string> = {
  execution_failed: 'Fallos de ejecución',
  review_request_changes: 'Revisiones que piden cambios',
  validation_failed: 'Validaciones fallidas',
  work_unit_integration_failed: 'Fallos de integración',
  task_merge_failed: 'Fallos de merge de la tarea',
}
const stages: Record<string, string> = {
  queued: 'El orquestador debe solicitar la corrección del informe',
  authorized: 'Corrección del informe autorizada; el revisor está en cola',
  retrying: 'Nuevo intento de revisión admitido',
}

export function TaskFailureRetryBudget({ taskId }: { taskId: string }) {
  const query = useQuery({
    queryKey: ['tasks', taskId, 'failure-retries'],
    queryFn: () => apiFetch<TaskFailureRetryStatus>(`/tasks/${taskId}/failure-retries`),
  })
  return (
    <section
      className="space-y-3 rounded border p-3"
      aria-label="Presupuesto de reintentos por fallos"
    >
      <h4 className="font-medium">Reintentos por fallos</h4>
      <p className="text-xs text-muted-foreground">
        Cada tipo tiene su propio presupuesto por serie autorizada. Los fallos de formato del
        informe vuelven al orquestador y al revisor. Los intentos anteriores se conservan; una
        ampliación no aprueba revisiones ni concede permisos externos.
      </p>
      {query.isLoading ? <p role="status">Cargando reintentos…</p> : null}
      {query.isError ? (
        <p role="alert">
          No se pudieron cargar los reintentos.{' '}
          <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
            Reintentar consulta
          </Button>
        </p>
      ) : null}
      <dl className="grid gap-2 sm:grid-cols-2">
        {(query.data?.budgets ?? []).map((budget) => (
          <div key={budget.failure_kind} className="rounded border p-2 text-sm">
            <dt>{labels[budget.failure_kind] ?? budget.failure_kind}</dt>
            <dd className="font-semibold">
              {budget.consumed} / {budget.retry_budget}
            </dd>
            {budget.pending_exhaustions ? (
              <p className="text-amber-800 dark:text-amber-300">
                Hay un agotamiento registrado que requiere autorizar otra serie, aunque los valores
                por defecto hayan aumentado.
              </p>
            ) : null}
          </div>
        ))}
      </dl>
      {(query.data?.report_repairs ?? []).map((repair) => (
        <article key={repair.source_execution_id} className="space-y-2 rounded border p-3 text-sm">
          <p className="font-medium">Recuperación de un informe inválido</p>
          <p>{stages[repair.state] ?? repair.state}</p>
          <p className="text-xs text-muted-foreground">
            El revisor conserva el alcance y la autoría del juicio de la revisión original.
          </p>
          <details className="break-words text-xs">
            <summary>Error exacto de validación</summary>
            <p>{repair.validation_error}</p>
          </details>
        </article>
      ))}
      {(query.data?.budgets ?? []).some((budget) => budget.pending_exhaustions > 0) ? (
        <Button
          size="sm"
          variant="outline"
          onClick={() => openTaskControl('task-retry-exhaustions')}
        >
          Abrir recuperación de reintentos agotados
        </Button>
      ) : null}
    </section>
  )
}
