import { useOperabilityText } from '@/lib/operability-copy'
import { useRef, useState } from 'react'
import { useInfiniteQuery, useMutation, useQueryClient } from '@tanstack/react-query'
import { apiFetch, apiFetchBlob } from '@/api/client'
import { useProjectQuery } from '@/api/hooks'
import { useAuthStore } from '@/stores/auth'
import { Button } from '@/components/ui/button'
import { getApiErrorMessage, isApiStatus } from '@/lib/api-error'
import type {
  MediaAsset,
  ProjectMediaListResponse,
  ProjectMediaUploadRequest,
} from '@/types/generated'

export const projectMediaKey = (projectId: string) => ['project-media', projectId] as const
export function useProjectMedia(projectId: string) {
  return useInfiniteQuery({
    queryKey: projectMediaKey(projectId),
    initialPageParam: undefined as string | undefined,
    queryFn: ({ pageParam }) =>
      apiFetch<ProjectMediaListResponse>(`/projects/${projectId}/media`, {
        search: { limit: 100, cursor: pageParam },
      }),
    getNextPageParam: (page) => page.next_cursor ?? undefined,
  })
}
export function ProjectMediaPanel({
  projectId,
  canManage,
}: {
  projectId: string
  canManage: boolean
}) {
  const query = useProjectMedia(projectId)
  const text = useOperabilityText()
  const project = useProjectQuery(projectId)
  const user = useAuthStore((state) => state.user)
  const client = useQueryClient()
  const [file, setFile] = useState<File | null>(null)
  const [error, setError] = useState<string | null>(null)
  const pending = useRef<{ file: File; request: ProjectMediaUploadRequest } | null>(null)
  const [downloading, setDownloading] = useState(false)
  const upload = useMutation({
    mutationFn: async () => {
      if (!file || !project.data || !user)
        throw new Error('Selecciona un archivo y carga el proyecto')
      if (!pending.current || pending.current.file !== file)
        pending.current = {
          file,
          request: {
            mutation: {
              expected_version: project.data.version,
              expected_digest: null,
              idempotency_key: crypto.randomUUID(),
              deduplication_key: null,
              authorization: {
                principal: { kind: 'user', id: user.id, display_name: null },
                authorization_basis: 'Explicit Human upload in Forge UI',
                action: 'project.media.upload',
                event_id: crypto.randomUUID(),
                occurred_at: new Date().toISOString(),
              },
            },
          },
        }
      const body = new FormData()
      body.append('mutation', JSON.stringify(pending.current.request))
      body.append('file', pending.current.file)
      return apiFetch<MediaAsset>(`/projects/${projectId}/media`, { method: 'POST', body })
    },
    onSuccess: async () => {
      pending.current = null
      setFile(null)
      setError(null)
      await client.invalidateQueries({ queryKey: projectMediaKey(projectId) })
      await project.refetch()
    },
    onError: async (failure) => {
      if (isApiStatus(failure, 409)) {
        pending.current = null
        await project.refetch()
      }
      setError(getApiErrorMessage(failure, 'No se pudo subir el archivo'))
    },
  })
  const download = async (asset: MediaAsset) => {
    setDownloading(true)
    setError(null)
    try {
      const blob = await apiFetchBlob(`/projects/${projectId}/media/${asset.id}`)
      const actual = Array.from(
        new Uint8Array(await crypto.subtle.digest('SHA-256', await blob.arrayBuffer())),
        (n) => n.toString(16).padStart(2, '0'),
      ).join('')
      if (actual !== asset.checksum)
        throw new Error('El archivo no coincide con su digest; vuelve a cargar la lista')
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = asset.original_filename
      a.click()
      setTimeout(() => URL.revokeObjectURL(url), 1000)
    } catch (failure) {
      setError(getApiErrorMessage(failure, 'No se pudo descargar el archivo'))
    } finally {
      setDownloading(false)
    }
  }
  return (
    <section className="space-y-3 rounded-lg border p-4" aria-label="Archivos del proyecto">
      <h3 className="font-semibold">{text('media')}</h3>
      <p className="text-sm text-muted-foreground">
        Disponibles para descargar y consultar. Para entregarlos a un revisor, guarda el texto
        relevante en el contexto de revisión de la tarea.
      </p>
      {query.isLoading ? <p role="status">Cargando archivos…</p> : null}
      {query.isError ? (
        <p role="alert">
          No se pudieron cargar los archivos.{' '}
          <Button variant="outline" size="sm" onClick={() => void query.refetch()}>
            Reintentar
          </Button>
        </p>
      ) : null}
      <ul className="space-y-2">
        {query.data?.pages
          .flatMap((page) => page.items)
          .map((asset) => (
            <li key={asset.id} className="flex flex-wrap items-center gap-2 text-sm">
              <span>
                {asset.original_filename} · {asset.byte_size} bytes · {asset.availability}
              </span>
              <Button
                variant="outline"
                size="sm"
                disabled={asset.availability !== 'available' || downloading}
                onClick={() => void download(asset)}
              >
                Descargar
              </Button>
            </li>
          ))}
      </ul>
      {query.isSuccess && !query.data.pages.some((page) => page.items.length) ? (
        <p className="text-sm">No hay archivos en este proyecto.</p>
      ) : null}
      {query.hasNextPage ? (
        <Button
          variant="outline"
          size="sm"
          disabled={query.isFetchingNextPage}
          onClick={() => void query.fetchNextPage()}
        >
          Cargar más archivos
        </Button>
      ) : null}
      {canManage ? (
        <form
          className="flex flex-wrap gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            upload.mutate()
          }}
        >
          <label className="text-sm">
            Añadir archivo{' '}
            <input
              type="file"
              accept="image/*,video/*,.pdf,.txt,.zip"
              disabled={upload.isPending}
              onChange={(event) => {
                setFile(event.target.files?.[0] ?? null)
                pending.current = null
              }}
            />
          </label>
          <Button size="sm" disabled={!file || !project.data || upload.isPending}>
            {upload.isPending ? 'Subiendo…' : text('upload')}
          </Button>
        </form>
      ) : null}
      {error ? (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      ) : null}
    </section>
  )
}
