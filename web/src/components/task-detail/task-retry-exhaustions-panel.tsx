import { useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { getApiErrorMessage } from '@/lib/api-error'
import type {
  CreateDecisionRequest,
  CreateProposalRequest,
  RetryExhaustionResponse,
  Task,
} from '@/types/generated'

export function TaskRetryExhaustionsPanel({ task, canManage }: { task: Task; canManage: boolean }) {
  const key = ['task-retry-exhaustions', task.id]
  const query = useQuery({
    queryKey: key,
    queryFn: () => apiFetch<RetryExhaustionResponse[]>(`/tasks/${task.id}/retry-exhaustions`),
    enabled: task.lifecycle?.state === 'blocked',
  })
  const [reason, setReason] = useState('')
  const client = useQueryClient()
  const mutation = useMutation({
    mutationFn: async (item: RetryExhaustionResponse) => {
      const policy = {
        policy_ref: item.policy_ref,
        policy_version: item.policy_version,
        policy_digest: item.policy_digest,
      }
      if (!item.proposal_id) {
        const body: CreateProposalRequest = {
          target: { kind: 'task', id: task.id },
          action: item.action,
          reason: reason.trim(),
          target_version: item.task_version,
          target_digest: null,
          required_policy_ref: item.policy_ref,
          required_policy_version: item.policy_version,
          required_policy_digest: item.policy_digest,
          supersedes_proposal_id: null,
          artifact_ids: [],
        }
        return apiFetch(`/tasks/${task.id}/proposals`, {
          method: 'POST',
          body: JSON.stringify(body),
        })
      }
      if (!item.decision_id) {
        if (item.proposal_version === null) throw new Error('Recarga la propuesta exacta')
        const body: CreateDecisionRequest = {
          proposal_id: item.proposal_id,
          proposal_version: item.proposal_version,
          outcome: 'approve',
          rationale: reason.trim(),
          ...policy,
        }
        return apiFetch(`/tasks/${task.id}/collaboration/decisions`, {
          method: 'POST',
          body: JSON.stringify(body),
        })
      }
      return apiFetch(`/tasks/${task.id}/retry-exhaustions/${item.id}/apply`, {
        method: 'POST',
        body: JSON.stringify({ decision_id: item.decision_id }),
      })
    },
    onSettled: async () => {
      await query.refetch()
      await client.invalidateQueries({ queryKey: ['tasks', task.id] })
    },
  })
  if (task.lifecycle?.state !== 'blocked' || (query.isSuccess && !query.data.length)) return null
  return (
    <section
      id="task-retry-exhaustions"
      className="space-y-3 rounded-lg border p-4"
      aria-label="Excepciones de reintento"
    >
      <h3 className="font-semibold">Reintentos agotados</h3>
      <p className="text-sm text-muted-foreground">
        Una excepción autoriza otra serie de intentos para el fallo concreto. Conserva los intentos
        anteriores y exige una propuesta y una decisión humana. La aplicación puede devolver la
        tarea a preparada cuando se hayan resuelto todos sus bloqueos.
      </p>
      {query.isLoading ? <p role="status">Cargando fallos pendientes…</p> : null}
      {query.isError ? (
        <p role="alert">
          No se pudieron cargar los fallos.{' '}
          <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
            Reintentar
          </Button>
        </p>
      ) : null}
      {canManage ? (
        <label className="block text-sm">
          Motivo de la excepción
          <Input
            value={reason}
            onChange={(event) => setReason(event.target.value)}
            disabled={mutation.isPending}
          />
        </label>
      ) : null}
      {query.data?.map((item) => (
        <article key={item.id} className="space-y-2 rounded border p-3 text-sm">
          <p>
            {item.failure_kind.replaceAll('_', ' ')} · fallo {item.failure_ref}
          </p>
          <details className="break-all text-xs">
            <summary>Alcance exacto y política</summary>
            <p>
              {item.id} · {item.action} · tarea v{item.task_version}
            </p>
            <p>
              {item.policy_ref} v{item.policy_version} · {item.policy_digest}
            </p>
            <p>
              Propuesta: {item.proposal_id ?? 'pendiente'} · decisión:{' '}
              {item.decision_id ?? 'pendiente'}
            </p>
          </details>
          {canManage ? (
            <Button
              size="sm"
              disabled={mutation.isPending || !reason.trim()}
              onClick={() => mutation.mutate(item)}
            >
              {item.decision_id
                ? 'Aplicar la excepción aprobada'
                : item.proposal_id
                  ? 'Aprobar esta excepción concreta'
                  : 'Preparar propuesta de excepción'}
            </Button>
          ) : (
            <p>Requiere un propietario o administrador del proyecto.</p>
          )}
        </article>
      ))}
      {mutation.isError ? (
        <p role="alert" className="text-sm text-destructive">
          {getApiErrorMessage(
            mutation.error,
            'No se pudo completar la operación. Revisa el estado actualizado antes de continuar.',
          )}
        </p>
      ) : null}
    </section>
  )
}
