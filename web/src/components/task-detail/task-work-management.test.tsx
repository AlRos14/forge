import type { ReactNode } from 'react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TaskCreateDialog } from '@/components/task-create-dialog'
import type { Execution, Task, WorkUnitResponse } from '@/types/generated'
import { TaskWorkManagement } from './task-work-management'

vi.mock('@tanstack/react-router', () => ({
  Link: ({ children }: { children: ReactNode }) => <a href="#">{children}</a>,
}))

const { createTaskMutation, eligibleAgents } = vi.hoisted(() => ({
  createTaskMutation: vi.fn(),
  eligibleAgents: [] as Array<{ id: string; name: string; owner_id: string }>,
}))

vi.mock('@/components/ui/markdown-editor', () => ({
  MarkdownEditor: ({
    ariaLabel,
    value,
    onChange,
  }: {
    ariaLabel?: string
    value: string
    onChange: (value: string) => void
  }) => (
    <textarea
      aria-label={ariaLabel}
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  ),
  MarkdownView: ({ content }: { content: string }) => <div>{content}</div>,
}))

vi.mock('@/api/hooks', () => ({
  useAgentsInfiniteQuery: () => ({
    data: { pages: [{ items: eligibleAgents }] },
    isError: false,
    isLoading: false,
  }),
  useAgentsQuery: () => ({ data: { items: [] }, isError: false, isLoading: false }),
  useCreateTask: () => ({ mutate: createTaskMutation, isPending: false }),
  useDaemonsQuery: () => ({ data: { items: [] }, isError: false, isLoading: false }),
  useMembersQuery: () => ({ data: [], isError: false, isLoading: false }),
  useProjectQuery: () => ({
    data: { owner_id: 'owner-1', primary_repo_id: 'repo-ui' },
    isError: false,
    isLoading: false,
  }),
  useProjectTaskRoleDefaultsQuery: () => ({
    data: {
      roles: [
        {
          role: 'implementer',
          configuration: { display_label: 'Implementer', capabilities: [] },
          members: [],
        },
      ],
    },
    isError: false,
    isLoading: false,
  }),
  useReposQuery: () => ({
    data: {
      items: [
        { id: 'repo-ui', name: 'Web UI' },
        { id: 'repo-api', name: 'API' },
      ],
    },
    isError: false,
    isLoading: false,
  }),
  useTaskGatesQuery: () => ({ data: [], isLoading: false }),
  useTaskReviewLinesQuery: () => ({ data: [], isLoading: false }),
  useWorkUnitArtifactPackageQuery: () => ({
    data: { work_unit_id: 'unit-implementation', inputs: [], manifests: [] },
    isError: false,
  }),
}))

function role(id: string, name: string) {
  return {
    id,
    task_id: 'task-1',
    role: name,
    coordination_mode: 'collaborative',
    policy: {},
    configuration: {
      schema_version: 1,
      display_label: null,
      capabilities: name === 'reviewer' ? ['formal_review'] : [],
      rework: null,
    },
    version: 1,
    members: [],
    created_at: '',
    updated_at: '',
  }
}

function sourceUnit(): WorkUnitResponse {
  return {
    id: 'unit-implementation',
    task_id: 'task-1',
    repository_ids: [],
    parent_work_unit_id: null,
    title: 'Implement feature',
    scope: 'Implement the requested feature.',
    execution_instructions: null,
    status: 'open',
    role: 'implementer',
    assigned_actor: { kind: 'agent', id: 'agent-1' },
    requires_integration: false,
    provenance: null,
    review_approval_gate_id: null,
    review_approval_line_id: null,
    created_by: { kind: 'human', id: 'user-1' },
    version: 2,
    created_at: '',
    updated_at: '',
    review_subject: null,
    integrations: [],
    readiness: {
      runnable: false,
      ready_for_allocation: false,
      active_execution_ids: [],
      unsatisfied_dependency_ids: [],
      awaiting_integration: false,
      awaiting_acceptance: false,
      awaiting_review_approval: false,
    },
  }
}

describe('TaskWorkManagement reviewer setup', () => {
  const originalScroll = HTMLElement.prototype.scrollIntoView
  beforeEach(() => {
    HTMLElement.prototype.scrollIntoView = vi.fn()
  })
  afterEach(() => {
    HTMLElement.prototype.scrollIntoView = originalScroll
    vi.restoreAllMocks()
    createTaskMutation.mockReset()
    eligibleAgents.length = 0
  })

  it('creates a reviewer WorkUnit pinned to the selected implementation WorkUnit', async () => {
    const created = {
      ...sourceUnit(),
      id: 'unit-review',
      title: 'Review implementation',
      role: 'reviewer',
      review_subject: {
        id: 'unit-review',
        review_work_unit_id: 'unit-review',
        reviewed_work_unit_id: 'unit-implementation',
        reviewed_work_unit_version: null,
        result_execution_id: null,
        result_artifact_id: null,
        result_commit_sha: null,
        result_workspace_id: null,
        workspace_snapshot_digest: null,
        repository_results: [],
      },
    }
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      const path = new URL(input.toString()).pathname
      if (path === '/api/v1/task-role-capabilities') {
        return new Response(
          JSON.stringify({
            schema_version: 1,
            capabilities: ['formal_review', 'orchestration', 'request_rework'],
            templates: [],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        )
      }
      if (path.endsWith('/dependencies')) return new Response('[]', { status: 200 })
      if (path === '/api/v1/tasks/task-1/work-units' && init?.method === 'POST') {
        return new Response(JSON.stringify(created), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      }
      return new Response('[]', { status: 200 })
    })
    const onChanged = vi.fn().mockResolvedValue(undefined)
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repo_id: null,
      repositories: [],
      repository_set_revision: 0,
      repository_set_digest: null,
      repository_merge_batches: [],
      task_roles: [role('role-implementer', 'implementer'), role('role-reviewer', 'reviewer')],
    } as unknown as Task

    render(
      <QueryClientProvider client={queryClient}>
        <TaskWorkManagement
          task={task}
          workUnits={[sourceUnit()]}
          executions={[]}
          onChanged={onChanged}
        />
      </QueryClientProvider>,
    )

    fireEvent.click(screen.getByText('Create a new WorkUnit'))
    const createButton = screen.getByRole('button', { name: 'Create WorkUnit' })
    const form = createButton.closest('form')
    if (!form) throw new Error('WorkUnit create form is missing')
    fireEvent.change(within(form).getByLabelText('Title'), {
      target: { value: 'Review implementation' },
    })
    fireEvent.change(within(form).getByLabelText('TaskRole'), {
      target: { value: 'reviewer' },
    })
    fireEvent.change(within(form).getByLabelText('Scope'), {
      target: { value: 'Review the exact implementation result.' },
    })
    fireEvent.change(within(form).getByLabelText(/Exact Artifact inputs/), {
      target: { value: 'artifact-a\nartifact-b' },
    })
    fireEvent.change(screen.getByLabelText('Exact WorkUnit to review'), {
      target: { value: 'unit-implementation' },
    })
    fireEvent.click(createButton)

    await waitFor(() => expect(fetchMock).toHaveBeenCalled())
    const createRequest = fetchMock.mock.calls.find(
      ([input, init]) =>
        new URL(input.toString()).pathname === '/api/v1/tasks/task-1/work-units' &&
        init?.method === 'POST',
    )
    expect(createRequest).toBeDefined()
    expect(JSON.parse(String(createRequest?.[1]?.body))).toMatchObject({
      role: 'reviewer',
      review_subject: { reviewed_work_unit_id: 'unit-implementation' },
      artifact_inputs: ['artifact-a', 'artifact-b'],
    })
    expect(onChanged).toHaveBeenCalledTimes(1)
    queryClient.clear()
  })

  it('multirepo_task_create_and_work_unit_repository_selectors', async () => {
    const created = sourceUnit()
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      const path = new URL(input.toString()).pathname
      if (path === '/api/v1/projects/project-1/repos') {
        return new Response(
          JSON.stringify({
            items: [
              { id: 'repo-ui', name: 'Web UI' },
              { id: 'repo-api', name: 'API' },
            ],
            next_cursor: null,
            has_more: false,
            total_count: 2,
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        )
      }
      if (path === '/api/v1/task-role-capabilities') {
        return new Response(
          JSON.stringify({
            schema_version: 1,
            capabilities: ['formal_review', 'orchestration', 'request_rework'],
            templates: [],
          }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        )
      }
      if (path.endsWith('/dependencies')) return new Response('[]', { status: 200 })
      if (path === '/api/v1/tasks/task-1/work-units' && init?.method === 'POST') {
        return new Response(JSON.stringify(created), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      }
      return new Response('[]', { status: 200 })
    })
    const taskCreate = render(
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <TaskCreateDialog open projectId="project-1" onOpenChange={vi.fn()} />
      </QueryClientProvider>,
    )
    fireEvent.change(screen.getByLabelText('Task'), {
      target: { value: '# Update Web UI\nImplement the new interface.' },
    })
    fireEvent.change(await screen.findByLabelText('Repository role for API'), {
      target: { value: 'affected' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Create Task' }))

    await waitFor(() => expect(createTaskMutation).toHaveBeenCalled())
    expect(createTaskMutation.mock.calls[0]?.[0]).toMatchObject({
      repositories: [
        { repo_id: 'repo-ui', role: 'primary' },
        { repo_id: 'repo-api', role: 'affected' },
      ],
    })
    taskCreate.unmount()

    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repo_id: 'repo-ui',
      repository_set_revision: 3,
      repository_set_digest: null,
      repository_merge_batches: [],
      repositories: [
        { repo_id: 'repo-ui', role: 'primary', position: 0 },
        { repo_id: 'repo-api', role: 'affected', position: 1 },
        { repo_id: 'repo-contracts', role: 'context', position: 2 },
      ],
      task_roles: [role('role-implementer', 'implementer')],
    } as unknown as Task
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })

    render(
      <QueryClientProvider client={queryClient}>
        <TaskWorkManagement task={task} workUnits={[]} executions={[]} onChanged={vi.fn()} />
      </QueryClientProvider>,
    )

    const form = screen.getByRole('button', { name: 'Create WorkUnit' }).closest('form')
    if (!form) throw new Error('WorkUnit create form is missing')
    fireEvent.change(within(form).getByLabelText('Title'), {
      target: { value: 'Update API' },
    })
    fireEvent.change(within(form).getByLabelText('Scope'), {
      target: { value: 'Update the API contract.' },
    })
    fireEvent.click(screen.getByRole('checkbox', { name: 'API · affected' }))
    fireEvent.click(screen.getByRole('button', { name: 'Create WorkUnit' }))

    await waitFor(() => expect(fetchMock).toHaveBeenCalled())
    const workUnitRequest = fetchMock.mock.calls.find(
      ([input, init]) =>
        new URL(input.toString()).pathname === '/api/v1/tasks/task-1/work-units' &&
        init?.method === 'POST',
    )
    expect(workUnitRequest).toBeDefined()
    expect(JSON.parse(String(workUnitRequest?.[1]?.body))).toMatchObject({
      repository_ids: ['repo-api'],
    })
    queryClient.clear()
  })

  it('multirepo_lifecycle_terminal_conflict_is_visible_without_a_pending_retry', async () => {
    const unit = {
      ...sourceUnit(),
      status: 'completed' as const,
      completed_execution_ids: ['execution-1'],
      requires_integration: true,
      integrations: [
        {
          integration_id: 'integration-primary',
          parent_integration_id: 'parent-integration',
          task_id: 'task-1',
          work_unit_id: 'unit-implementation',
          execution_id: 'execution-1',
          repository_set_revision: 2,
          repo_id: 'repo-primary',
          source_workspace_id: 'source-primary',
          source_branch: 'agent/task-1',
          source_sha: 'a'.repeat(40),
          target_workspace_id: 'target-primary',
          target_branch: 'main',
          target_before_sha: 'b'.repeat(40),
          target_after_sha: null,
          outcome: 'conflict' as const,
          version: 1,
          started_at: '',
          finished_at: '',
        },
        {
          integration_id: 'integration-affected',
          parent_integration_id: 'parent-integration',
          task_id: 'task-1',
          work_unit_id: 'unit-implementation',
          execution_id: 'execution-1',
          repository_set_revision: 2,
          repo_id: 'repo-affected',
          source_workspace_id: 'source-affected',
          source_branch: 'agent/task-1',
          source_sha: 'c'.repeat(40),
          target_workspace_id: 'target-affected',
          target_branch: 'main',
          target_before_sha: 'd'.repeat(40),
          target_after_sha: 'e'.repeat(40),
          outcome: 'success' as const,
          version: 1,
          started_at: '',
          finished_at: '',
        },
      ],
    }
    const partialResponse = {
      id: 'parent-integration',
      repositories: [
        { integration_id: 'integration-primary', outcome: 'conflict', repo_id: 'repo-primary' },
        { integration_id: 'integration-affected', outcome: 'success', repo_id: 'repo-affected' },
      ],
    }
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(async (input) => {
      const path = new URL(input.toString()).pathname
      if (path.endsWith('/integrations')) {
        return new Response(JSON.stringify(partialResponse), {
          status: 200,
          headers: { 'content-type': 'application/json' },
        })
      }
      if (path.endsWith('/dependencies')) return new Response('[]', { status: 200 })
      if (path === '/api/v1/task-role-capabilities') {
        return new Response(
          JSON.stringify({ schema_version: 1, capabilities: [], templates: [] }),
          { status: 200, headers: { 'content-type': 'application/json' } },
        )
      }
      return new Response('[]', { status: 200 })
    })
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repo_id: null,
      repositories: [],
      repository_set_revision: 0,
      repository_set_digest: null,
      repository_merge_batches: [],
      task_roles: [role('role-implementer', 'implementer')],
    } as unknown as Task
    const execution = {
      id: 'execution-1',
      work_unit_id: unit.id,
      status: 'completed',
      role: 'implementer',
      actor_ref: null,
    } as unknown as Execution
    const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } })

    render(
      <QueryClientProvider client={queryClient}>
        <TaskWorkManagement
          task={task}
          workUnits={[unit]}
          executions={[
            execution,
            { ...execution, id: 'unrelated-result', work_unit_id: 'another-unit' },
          ]}
          onChanged={vi.fn().mockResolvedValue(undefined)}
        />
      </QueryClientProvider>,
    )

    expect(
      within(
        screen.getByRole('combobox', { name: `Execution to integrate ${unit.title}` }),
      ).queryByRole('option', { name: /unrelated-result/ }),
    ).toBeNull()
    expect(screen.getByText(/repo-primary · conflict/)).toBeTruthy()
    expect(screen.getByText(/repo-affected · success/)).toBeTruthy()
    expect(
      screen.queryByRole('button', { name: 'Retry pending repository integrations' }),
    ).toBeNull()
    fireEvent.change(
      screen.getByRole('combobox', { name: `Execution to integrate ${unit.title}` }),
      { target: { value: 'execution-1' } },
    )
    const integrate = screen.getByRole('button', { name: 'Integrate selected result' })
    fireEvent.click(integrate)
    await waitFor(() =>
      expect(
        fetchMock.mock.calls.filter(([input]) =>
          new URL(input.toString()).pathname.endsWith('/integrations'),
        ),
      ).toHaveLength(1),
    )
    fireEvent.click(integrate)
    await waitFor(() =>
      expect(
        fetchMock.mock.calls.filter(([input]) =>
          new URL(input.toString()).pathname.endsWith('/integrations'),
        ),
      ).toHaveLength(2),
    )
    const requestBodies = fetchMock.mock.calls
      .filter(([input]) => new URL(input.toString()).pathname.endsWith('/integrations'))
      .map(
        ([, init]) =>
          JSON.parse(String(init?.body)) as { execution_id: string; idempotency_key: string },
      )
    expect(requestBodies).toEqual([
      {
        execution_id: 'execution-1',
        idempotency_key: 'work-unit-integration:unit-implementation:execution-1',
      },
      {
        execution_id: 'execution-1',
        idempotency_key: 'work-unit-integration:unit-implementation:execution-1',
      },
    ])
    queryClient.clear()
  })
  it('opens the exact blocked work, shows its full repository scope, and only prepares after an explicit click', async () => {
    const target = {
      ...sourceUnit(),
      id: 'blocked-unit',
      title: 'Infrastructure correction',
      requires_integration: true,
    }
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      const path = new URL(input.toString()).pathname
      if (path === '/api/v1/task-role-capabilities')
        return new Response(JSON.stringify({ schema_version: 1, capabilities: [], templates: [] }))
      if (path.endsWith('/workspace') && init?.method === 'POST') return new Response('{}')
      return new Response('[]')
    })
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repositories: [
        { repo_id: 'repo-ui', role: 'primary' },
        { repo_id: 'repo-api', role: 'affected' },
      ],
      task_roles: [role('role-1', 'implementer')],
    } as unknown as Task
    const onChanged = vi.fn().mockResolvedValue(undefined)
    const dispatch = {
      blockers: [
        {
          code: 'workspace_not_prepared',
          message: 'repository WorkUnit Workspace must be prepared before launch',
          work_unit_id: target.id,
        },
      ],
      work_units: [],
    } as unknown as import('@/types/generated').TaskLaunchPreflightResponse
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={client}>
        <TaskWorkManagement
          task={task}
          workUnits={[sourceUnit(), target]}
          executions={[]}
          initialWorkUnitId={target.id}
          dispatch={dispatch}
          onChanged={onChanged}
        />
      </QueryClientProvider>,
    )
    expect(document.getElementById('work-unit-blocked-unit')).toBeTruthy()
    expect(document.getElementById('work-unit-unit-implementation')).toBeNull()
    expect(screen.getByText('Web UI, API.')).toBeTruthy()
    expect(screen.getByText(/scope includes every writable repository/)).toBeTruthy()
    expect(document.getElementById('work-unit-blocked-unit')?.querySelector('details')?.open).toBe(
      false,
    )
    expect((document.getElementById('work-unit-creation') as HTMLDetailsElement).open).toBe(false)
    expect(fetchMock.mock.calls.some(([, init]) => init?.method === 'POST')).toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'Prepare workspace' }))
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1))
    const mutations = fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST')
    expect(mutations).toHaveLength(1)
    expect(new URL(mutations[0][0].toString()).pathname).toBe(
      '/api/v1/work-units/blocked-unit/workspace',
    )
    expect(JSON.parse(String(mutations[0][1]?.body))).toEqual({})
    client.clear()
  })

  it('explains stale automatic authority while preserving the explicit Human workspace action', async () => {
    vi.spyOn(window, 'fetch').mockImplementation(
      async (input) =>
        new Response(
          new URL(input.toString()).pathname === '/api/v1/task-role-capabilities'
            ? JSON.stringify({ schema_version: 1, capabilities: [], templates: [] })
            : '[]',
        ),
    )
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repositories: [],
      task_roles: [role('role-1', 'implementer')],
    } as unknown as Task
    const unit = { ...sourceUnit(), requires_integration: true }
    const dispatch = {
      blockers: [
        { code: 'workspace_not_prepared', message: 'workspace missing', work_unit_id: unit.id },
      ],
      work_units: [],
    } as unknown as import('@/types/generated').TaskLaunchPreflightResponse
    const open = vi.fn()
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    render(
      <QueryClientProvider client={client}>
        <TaskWorkManagement
          task={task}
          workUnits={[unit]}
          executions={[]}
          dispatch={dispatch}
          teamStale
          onOpenCoordination={open}
          onChanged={vi.fn()}
        />
      </QueryClientProvider>,
    )
    expect(
      (screen.getByRole('button', { name: 'Prepare workspace' }) as HTMLButtonElement).disabled,
    ).toBe(false)
    expect(screen.getByText(/Task team changed/)).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Review team authorization' }))
    expect(open).toHaveBeenCalledTimes(1)
    client.clear()
  })
  it('changes the Actor of an existing range reviewer without requiring a result-review subject or changing its frozen range', async () => {
    eligibleAgents.push({ id: 'sonnet', name: 'Sonnet', owner_id: 'owner-1' })
    const reviewer = {
      ...role('reviewer-role', 'reviewer'),
      members: [
        {
          id: 'membership-sonnet',
          actor_ref: { kind: 'agent', id: 'sonnet' },
          status: 'active',
          version: 1,
        },
      ],
    }
    const unit = {
      ...sourceUnit(),
      id: 'range-review',
      role: 'reviewer',
      title: 'Review frozen range',
      review_subject: null,
      review_range: {
        review_work_unit_id: 'range-review',
        checkpoint_id: 'checkpoint-1',
        input_finding_ids: [],
        range: {
          id: 'range-1',
          task_id: 'task-1',
          repo_id: 'repo-ui',
          repository_set_revision: 1,
          base_commit: 'a'.repeat(40),
          head_commit: 'b'.repeat(40),
          base_tree: 'a',
          head_tree: 'b',
          range_digest: 'c'.repeat(64),
        },
      },
    }
    const fetchMock = vi.spyOn(window, 'fetch').mockImplementation(async (input, init) => {
      const path = new URL(input.toString()).pathname
      if (path === '/api/v1/task-role-capabilities')
        return new Response(JSON.stringify({ schema_version: 1, capabilities: [], templates: [] }))
      if (path.endsWith('/allocation') && init?.method === 'POST')
        return new Response(
          JSON.stringify({ ...unit, version: 3, assigned_actor: { kind: 'agent', id: 'sonnet' } }),
        )
      return new Response('[]')
    })
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repositories: [],
      task_roles: [role('implementer-role', 'implementer'), reviewer],
    } as unknown as Task
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    const changed = vi.fn().mockResolvedValue(undefined)
    render(
      <QueryClientProvider client={client}>
        <TaskWorkManagement task={task} workUnits={[unit]} executions={[]} onChanged={changed} />
      </QueryClientProvider>,
    )
    expect(screen.getByText('Exact range review subject:')).toBeTruthy()
    expect(screen.queryByText(/No exact subject is attached/)).toBeNull()
    fireEvent.click(screen.getByText('Change Actor assignment'))
    fireEvent.change(screen.getByLabelText('Allocated Actor'), {
      target: { value: 'agent:sonnet' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'Save allocation' }))
    await waitFor(() => expect(changed).toHaveBeenCalledTimes(1))
    const mutations = fetchMock.mock.calls.filter(([, init]) => init?.method === 'POST')
    expect(mutations).toHaveLength(1)
    expect(new URL(mutations[0][0].toString()).pathname).toBe(
      '/api/v1/work-units/range-review/allocation',
    )
    expect(JSON.parse(String(mutations[0][1]?.body))).toEqual({
      expected_version: 2,
      role: 'reviewer',
      assigned_actor: { kind: 'agent', id: 'sonnet' },
    })
    client.clear()
  })
  it('opens the exact reviewer member controls without mutating the Task', async () => {
    const scroll = vi.fn()
    const scrollBefore = HTMLElement.prototype.scrollIntoView
    HTMLElement.prototype.scrollIntoView = scroll
    const fetchMock = vi
      .spyOn(window, 'fetch')
      .mockImplementation(
        async (input) =>
          new Response(
            new URL(input.toString()).pathname === '/api/v1/task-role-capabilities'
              ? JSON.stringify({ schema_version: 1, capabilities: [], templates: [] })
              : '[]',
          ),
      )
    const task = {
      id: 'task-1',
      project_id: 'project-1',
      repositories: [],
      task_roles: [role('implementer-role', 'implementer'), role('reviewer-role', 'reviewer')],
    } as unknown as Task
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
    try {
      render(
        <QueryClientProvider client={client}>
          <TaskWorkManagement
            task={task}
            workUnits={[sourceUnit()]}
            executions={[]}
            onChanged={vi.fn()}
            initialTaskRoleId="reviewer-role"
          />
        </QueryClientProvider>,
      )
      await waitFor(() => expect(scroll).toHaveBeenCalled())
      const members = document.getElementById('task-role-members-reviewer-role')!
      expect(members.closest('details')?.open).toBe(true)
      expect(scroll.mock.contexts).toContain(members)
      expect(
        fetchMock.mock.calls.every(([, options]) => !options?.method || options.method === 'GET'),
      ).toBe(true)
    } finally {
      HTMLElement.prototype.scrollIntoView = scrollBefore
      client.clear()
    }
  })
})
