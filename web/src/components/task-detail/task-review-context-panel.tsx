import { useOperabilityText } from '@/lib/operability-copy'
import { useRef, useState } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { ProjectMediaPanel, useProjectMedia } from '@/components/project-media-panel'
import { RepositoryIdentity, RepositoryOption } from '@/components/repository-identity'
import { getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import type {
  ReviewContextEntry,
  ReviewContextResponse,
  Task,
  UpdateReviewContextRequest,
} from '@/types/generated'

export function TaskReviewContextPanel({ task, canManage }: { task: Task; canManage: boolean }) {
  const key = ['task-review-context', task.id]
  const text = useOperabilityText()
  const query = useQuery({
    queryKey: key,
    queryFn: () => apiFetch<ReviewContextResponse>(`/tasks/${task.id}/review-context`),
  })
  const media = useProjectMedia(task.project_id)
  const client = useQueryClient()
  const [draft, setDraft] = useState<{ revision: number; entries: ReviewContextEntry[] } | null>(
    null,
  )
  const [error, setError] = useState<string | null>(null)
  const intent = useRef<UpdateReviewContextRequest | null>(null)
  const entries = draft?.entries ?? query.data?.entries ?? []
  const edit = (next: ReviewContextEntry[]) => {
    if (!query.data) return
    intent.current = null
    setDraft({ revision: draft?.revision ?? query.data.revision, entries: next })
  }
  const save = useMutation({
    mutationFn: async () => {
      if (!draft) throw new Error('No hay cambios pendientes')
      intent.current ??= {
        expected_revision: draft.revision,
        entries: draft.entries,
        idempotency_key: crypto.randomUUID(),
      }
      return apiFetch<ReviewContextResponse>(`/tasks/${task.id}/review-context`, {
        method: 'PUT',
        body: JSON.stringify(intent.current),
      })
    },
    onSuccess: async (data) => {
      client.setQueryData(key, data)
      intent.current = null
      setDraft(null)
      setError(null)
    },
    onError: async (failure) => {
      if (isApiStatus(failure, 409)) intent.current = null
      setError(getApiErrorMessage(failure, 'No se pudo guardar el contexto'))
      await query.refetch()
    },
  })
  return (
    <section
      id="task-review-context"
      className="space-y-3 rounded-lg border p-4"
      aria-label="Contexto y evidencia para revisión"
    >
      <h3 className="font-semibold">{text('context')}</h3>
      <p className="text-sm text-muted-foreground">
        El siguiente revisor de rangos recibirá una copia fija de este texto, su revisión y digest.
        Guarda antes de pedir una nueva revisión. Las revisiones ya preparadas o terminadas
        mantienen sus entradas originales.
      </p>
      <p className="text-xs text-muted-foreground">
        Aportación humana para contrastar, sin valor de aprobación automática. Si procede de un ZIP,
        selecciona el archivo de origen y aporta el extracto relevante; Forge no interpreta su
        contenido automáticamente.
      </p>
      {query.isLoading ? <p role="status">Cargando contexto…</p> : null}
      {query.isError ? (
        <p role="alert">
          No se pudo cargar el contexto.{' '}
          <Button size="sm" variant="outline" onClick={() => void query.refetch()}>
            Reintentar
          </Button>
        </p>
      ) : null}
      {query.data ? (
        <p className="break-all text-xs text-muted-foreground">
          Revisión {query.data.revision} · SHA-256 {query.data.digest}
        </p>
      ) : null}
      {query.isSuccess && entries.length === 0 ? (
        <p className="text-sm">No hay evidencia adicional fijada para los próximos revisores.</p>
      ) : null}
      {entries.map((entry, index) => (
        <fieldset
          key={index}
          disabled={!canManage || save.isPending}
          className="space-y-2 rounded border p-3"
        >
          <legend className="px-1 text-sm">Evidencia {index + 1}</legend>
          <label className="block text-sm">
            Título
            <Input
              value={entry.title}
              maxLength={200}
              onChange={(event) =>
                edit(
                  entries.map((item, i) =>
                    i === index ? { ...item, title: event.target.value } : item,
                  ),
                )
              }
            />
          </label>
          <label className="block text-sm">
            Repositorio
            <select
              className="ml-2 rounded border bg-background p-1"
              value={entry.repo_id ?? ''}
              onChange={(event) =>
                edit(
                  entries.map((item, i) =>
                    i === index ? { ...item, repo_id: event.target.value || null } : item,
                  ),
                )
              }
            >
              <option value="">Todos los repositorios de la tarea</option>
              {task.repositories.map((repo) => (
                <RepositoryOption key={repo.repo_id} repoId={repo.repo_id} />
              ))}
            </select>
            {entry.repo_id ? <RepositoryIdentity repoId={entry.repo_id} /> : null}
          </label>
          <label className="block text-sm">
            Archivo de origen (opcional)
            <select
              className="ml-2 max-w-full rounded border bg-background p-1"
              value={entry.media_asset_id ?? ''}
              disabled={media.isError || media.isPending}
              onChange={(event) =>
                edit(
                  entries.map((item, i) =>
                    i === index ? { ...item, media_asset_id: event.target.value || null } : item,
                  ),
                )
              }
            >
              <option value="">Texto aportado por mí</option>
              {media.data?.pages
                .flatMap((page) => page.items)
                .filter((asset) => asset.availability === 'available')
                .map((asset) => (
                  <option key={asset.id} value={asset.id}>
                    {asset.original_filename}
                  </option>
                ))}
            </select>
          </label>
          <label className="block text-sm">
            Contenido
            <Textarea
              rows={6}
              value={entry.content}
              onChange={(event) =>
                edit(
                  entries.map((item, i) =>
                    i === index ? { ...item, content: event.target.value } : item,
                  ),
                )
              }
            />
          </label>
          <label className="block text-xs">
            Importar texto de un archivo (.txt, .md, .json)
            <input
              type="file"
              accept=".txt,.md,.json"
              onChange={(event) => {
                const file = event.target.files?.[0]
                if (!file) return
                if (file.size > 60 * 1024) {
                  setError('El texto debe ocupar menos de 60 KiB')
                  return
                }
                void file
                  .text()
                  .then((content) =>
                    edit(
                      entries.map((item, i) =>
                        i === index ? { ...item, content, title: item.title || file.name } : item,
                      ),
                    ),
                  )
              }}
            />
          </label>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => edit(entries.filter((_, i) => i !== index))}
          >
            Retirar de próximas revisiones
          </Button>
        </fieldset>
      ))}
      {media.isError ? (
        <p role="alert">
          No se pudo cargar el catálogo de archivos.{' '}
          <Button size="sm" variant="outline" onClick={() => void media.refetch()}>
            Reintentar archivos
          </Button>
        </p>
      ) : null}
      {media.hasNextPage ? (
        <Button
          size="sm"
          variant="outline"
          disabled={media.isFetchingNextPage}
          onClick={() => void media.fetchNextPage()}
        >
          Cargar más archivos de origen
        </Button>
      ) : null}
      {canManage && query.data ? (
        <div className="flex flex-wrap gap-2">
          <Button
            size="sm"
            variant="outline"
            disabled={entries.length >= 16 || save.isPending}
            onClick={() =>
              edit([...entries, { title: '', repo_id: null, media_asset_id: null, content: '' }])
            }
          >
            Añadir evidencia
          </Button>
          <Button
            size="sm"
            disabled={
              !draft ||
              save.isPending ||
              entries.some((entry) => !entry.title.trim() || !entry.content.trim())
            }
            onClick={() => save.mutate()}
          >
            {save.isPending ? 'Guardando…' : text('saveContext')}
          </Button>
          {draft ? (
            <Button
              size="sm"
              variant="outline"
              disabled={save.isPending}
              onClick={() => {
                setDraft(null)
                intent.current = null
                setError(null)
                void query.refetch()
              }}
            >
              Descartar cambios y recargar
            </Button>
          ) : null}
        </div>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
      <ProjectMediaPanel projectId={task.project_id} canManage={canManage} />
    </section>
  )
}
