import { createContext, useContext, type ReactNode } from 'react'
import { useQuery } from '@tanstack/react-query'
import { apiFetch } from '@/api/client'
import type { PaginatedResponse, Repo } from '@/types/generated'
import { CopyReferenceButton } from '@/components/ui/copy-reference-button'

const RepositoryCatalog = createContext<ReadonlyMap<string, Repo>>(new Map())

export async function fetchRepositoryCatalog(projectId: string): Promise<Repo[]> {
  const repositories: Repo[] = []
  const seen = new Set<string>()
  let cursor: string | undefined
  do {
    const page = await apiFetch<PaginatedResponse<Repo>>(`/projects/${projectId}/repos`, {
      search: { limit: 100, cursor },
    })
    repositories.push(...page.items)
    cursor = page.next_cursor ?? undefined
    if (cursor && seen.has(cursor)) throw new Error('Repository cursor repeated')
    if (cursor) seen.add(cursor)
  } while (cursor)
  return repositories
}

export function RepositoryCatalogProvider({
  projectId,
  children,
}: {
  projectId: string
  children: ReactNode
}) {
  const query = useQuery({
    queryKey: ['repository-catalog', projectId],
    queryFn: () => fetchRepositoryCatalog(projectId),
    enabled: Boolean(projectId),
  })
  return (
    <RepositoryCatalog.Provider value={new Map((query.data ?? []).map((repo) => [repo.id, repo]))}>
      {children}
    </RepositoryCatalog.Provider>
  )
}

export function useRepositoryIdentity(repoId: string) {
  return useContext(RepositoryCatalog).get(repoId)
}

export function RepositoryIdentity({ repoId, copy = false }: { repoId: string; copy?: boolean }) {
  const repo = useRepositoryIdentity(repoId)
  return (
    <span className="inline-flex min-w-0 flex-wrap items-center gap-1" title={repoId}>
      <span className="break-words">{repo?.name ?? `Repository ${repoId.slice(0, 8)}`}</span>
      {copy ? <CopyReferenceButton value={repoId} label="Repository ID" /> : null}
    </span>
  )
}

export function RepositoryOption({ repoId }: { repoId: string }) {
  const repo = useRepositoryIdentity(repoId)
  return <option value={repoId}>{repo?.name ?? `Repository ${repoId.slice(0, 8)}`}</option>
}
