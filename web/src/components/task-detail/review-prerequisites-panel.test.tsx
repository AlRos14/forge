import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor } from '@testing-library/react'
import type { ComponentProps } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { apiFetch, ApiError } from '@/api/client'
import '@/lib/i18n'
import type {
  ReviewFindingResponse,
  ReviewContextEntry,
  RepoReviewCoverageResponse,
  Task,
} from '@/types/generated'
import { ReviewPrerequisites } from './review-prerequisites-panel'

vi.mock('@/api/client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/api/client')>()),
  apiFetch: vi.fn(),
}))
vi.mock('@/components/project-media-panel', () => ({
  useProjectMedia: () => ({
    data: {
      pages: [
        { items: [{ id: 'doc', availability: 'available', original_filename: 'report.txt' }] },
      ],
    },
  }),
  ProjectMediaPanel: () => null,
}))

const unrelated: ReviewContextEntry = {
  title: 'Keep this',
  repo_id: 'backend',
  content: 'Other scope',
  media_asset_id: null,
}
const context = { revision: 2, digest: 'before', entries: [unrelated] }
const waits = [
  {
    id: 'design',
    severity: 'P2',
    open: true,
    title: 'Pool design',
    repo_id: 'infra',
    disposition: 'wait_for_design',
    resume_when: 'Supply an approved sequence.',
  },
  {
    id: 'keys',
    severity: 'P2',
    open: true,
    title: 'Key evidence',
    repo_id: 'infra',
    disposition: 'wait_for_evidence',
  },
] as ReviewFindingResponse[]
const saved = {
  revision: 3,
  digest: 'new',
  entries: [
    unrelated,
    { title: '[design] Pool design', repo_id: 'infra', media_asset_id: null, content: 'Decision' },
  ],
}
const fetch = vi.mocked(apiFetch)
function renderInputs(overrides: Partial<ComponentProps<typeof ReviewPrerequisites>> = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, gcTime: 0 } } })
  return render(
    <QueryClientProvider client={client}>
      <ReviewPrerequisites
        task={{ id: 'task', project_id: 'project' } as Task}
        waits={waits}
        coverage={[
          {
            repo_id: 'infra',
            candidate_commit: 'head',
            status: 'satisfied',
          } as RepoReviewCoverageResponse,
        ]}
        checkpoints={[]}
        canManage
        canRequest
        onOpenReview={vi.fn()}
        onOpenResults={vi.fn()}
        {...overrides}
      />
    </QueryClientProvider>,
  )
}
const button = (name: string) => screen.getByRole('button', { name }) as HTMLButtonElement
const edit = async () => {
  fireEvent.click(button('Provide input'))
  const field = await screen.findByRole('textbox', { name: 'Pool design' })
  fireEvent.change(field, { target: { value: 'Decision' } })
  return field as HTMLTextAreaElement
}
const payload = (i: number) => JSON.parse(String(fetch.mock.calls[i][1]?.body))
describe('Review inputs', () => {
  beforeEach(() => {
    fetch.mockReset()
  })
  it('explains each prerequisite to read-only members without fetching context', () => {
    renderInputs({ canManage: false })
    expect(screen.getByText('Supply an approved sequence.')).toBeTruthy()
    expect(screen.getByText(/owner or administrator/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Provide input' })).toBeNull()
    expect(fetch).not.toHaveBeenCalled()
  })
  it('links a queued evidence search to its actual checkpoint', () => {
    const onOpenReview = vi.fn()
    renderInputs({
      onOpenReview,
      waits: [waits[1]!],
      checkpoints: [
        {
          id: 'cp',
          repo_id: 'infra',
          state: 'pending',
          reasons: ['evidence_search'],
        } as import('@/types/generated').ReviewCheckpointResponse,
      ],
    })
    expect(screen.getByText(/Evidence search queued/)).toBeTruthy()
    fireEvent.click(button('Open review'))
    expect(onOpenReview).toHaveBeenCalledWith('cp')
    expect(fetch).not.toHaveBeenCalled()
  })
  it('saves a single input without starting a review and preserves unrelated context', async () => {
    fetch.mockResolvedValueOnce(context).mockResolvedValueOnce(saved)
    renderInputs()
    expect(fetch).not.toHaveBeenCalled()
    await edit()
    fireEvent.click(button('Hide editor'))
    fireEvent.click(button('Provide input'))
    fireEvent.click(button('Save without starting review'))
    await screen.findByText('Input saved. No review was requested.')
    expect(fetch).toHaveBeenCalledTimes(2)
    expect(fetch.mock.calls[1][1]?.method).toBe('PUT')
    expect(payload(1)).toMatchObject({ expected_revision: 2, entries: saved.entries })
    expect(button('Request review of saved input').disabled).toBe(false)
  })
  it('groups the decision and the excerpt, then retries just the failed request with the same key', async () => {
    const full = {
      ...saved,
      entries: [
        ...saved.entries,
        {
          title: '[keys] Key evidence',
          repo_id: 'infra',
          content: 'Relevant excerpt',
          media_asset_id: 'doc',
        },
      ],
    }
    fetch
      .mockResolvedValueOnce(context)
      .mockResolvedValueOnce(full)
      .mockRejectedValueOnce(new ApiError('offline', 503))
      .mockResolvedValueOnce(full)
      .mockResolvedValueOnce({ id: 'review', state: 'pending' })
    const open = vi.fn()
    renderInputs({ onOpenReview: open })
    await edit()
    fireEvent.change(screen.getAllByRole('combobox')[1], { target: { value: 'doc' } })
    expect(button('Save and request review').disabled).toBe(true)
    fireEvent.change(screen.getByRole('textbox', { name: 'Key evidence' }), {
      target: { value: 'Relevant excerpt' },
    })
    fireEvent.click(button('Save and request review'))
    await screen.findByText(/Input saved. Review request failed/)
    expect(payload(1).entries).toEqual(full.entries)
    fireEvent.click(button('Retry review request'))
    await screen.findByText(/Review requested. Findings remain open/)
    expect(fetch.mock.calls.map(([path, init]) => [path, init?.method ?? 'GET'])).toEqual([
      ['/tasks/task/review-context', 'GET'],
      ['/tasks/task/review-context', 'PUT'],
      ['/tasks/task/review-checkpoints', 'POST'],
      ['/tasks/task/review-context', 'GET'],
      ['/tasks/task/review-checkpoints', 'POST'],
    ])
    expect(payload(2)).toEqual(payload(4))
    expect(payload(2).repo_id).toBe('infra')
    fireEvent.click(button('Open review'))
    expect(open).toHaveBeenCalledWith('review')
  })
  it('keeps unsent text on a concurrent edit and never requests automatically', async () => {
    fetch
      .mockResolvedValueOnce(context)
      .mockRejectedValueOnce(new ApiError('changed', 409))
      .mockResolvedValue({ ...saved, entries: [unrelated] })
    renderInputs()
    const field = await edit()
    fireEvent.click(button('Save and request review'))
    await screen.findByText(/The saved context changed/)
    expect(field.value).toBe('Decision')
    expect(button('Save and request review').disabled).toBe(true)
    fireEvent.click(button('Compare with latest version'))
    await waitFor(() => expect(button('Save and request review').disabled).toBe(false))
    expect(fetch.mock.calls.some(([, init]) => init?.method === 'POST')).toBe(false)
  })
  it('rechecks the saved revision before asking for review', async () => {
    fetch
      .mockResolvedValueOnce(saved)
      .mockResolvedValueOnce({ ...saved, revision: 4, digest: 'newer' })
    renderInputs()
    fireEvent.click(button('Provide input'))
    fireEvent.click(await screen.findByRole('button', { name: 'Request review of saved input' }))
    await screen.findByText(/The saved context changed/)
    expect(fetch).toHaveBeenCalledTimes(2)
  })
  it('allows saving while a queued review prevents a second request', async () => {
    fetch.mockResolvedValueOnce(context)
    renderInputs({
      checkpoints: [
        { id: 'active', repo_id: 'infra', state: 'queued' } as ComponentProps<
          typeof ReviewPrerequisites
        >['checkpoints'][number],
      ],
    })
    await edit()
    expect(screen.getByText(/already queued/)).toBeTruthy()
    expect(button('Save without starting review').disabled).toBe(false)
    expect(button('Save and request review').disabled).toBe(true)
  })
})
