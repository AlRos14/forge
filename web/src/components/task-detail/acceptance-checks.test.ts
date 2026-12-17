import { describe, expect, it } from 'vitest'
import type {
  Task,
  TaskCoordinationOverviewResponse as Overview,
  ValidationCheckDefinitionResponse as Definition,
  ValidationCheckRequestResponse,
  ValidationRunResponse,
} from '@/types/generated'
import {
  type CheckPin,
  checkBase,
  buildEnvelope,
  currentChecks,
  draftState,
  readPins,
  prerequisiteIssues,
} from './acceptance-checks'

const task = {
  id: 'task',
  project_id: 'project',
  repo_id: 'a',
  repositories: [
    { role: 'primary', repo_id: 'a' },
    { role: 'affected', repo_id: 'b' },
    { role: 'context', repo_id: 'c' },
  ],
} as Task
const overview = {
  task_id: task.id,
  mode: 'prepare_and_execute',
  authorization_version: 8,
  team: [],
  envelope: { schema_version: 2, allow_merge: false, allow_coordinator_replan: true },
} as unknown as Overview
const def = {
  id: 'check-b',
  project_id: 'project',
  state: 'active',
  repo_id: 'b',
  check_key: 'example',
  definition_digest: 'digest',
} as Definition
const pin: CheckPin = {
  check_key: def.check_key,
  definition_digest: def.definition_digest,
  definition_id: def.id,
  trigger: 'after_integration',
  criterion: 'reject expired tokens',
  before_review: true,
}
const draft = { base: checkBase(overview), pins: [pin] }

describe('executable acceptance', () => {
  it('keeps bounded pre-existing inputs only on before-review pins', () => {
    const inputs = {
      ...pin,
      required_tools: ['git', 'python3.12'],
      required_fixtures: ['tests/inputs/control.json'],
    }
    const invalid = (p: CheckPin) =>
      draftState(task, overview, [def], { ...draft, pins: [p] }).invalid
    expect(invalid(inputs)).toBe(false)
    expect(readPins(buildEnvelope(overview, [inputs], true))).toEqual([inputs])
    expect(readPins({ validation_checks: [{ ...pin, required_tools: 'git' }] })).toBeNull()
    expect(invalid({ ...inputs, before_review: false })).toBe(true)
    for (const required_tools of [
      ['git', 'git'],
      ['git add'],
      ['/usr/bin/test'],
      ['a'.repeat(65)],
      Array.from({ length: 9 }, (_, i) => 't' + i),
    ]) {
      expect(invalid({ ...inputs, required_tools })).toBe(true)
    }
    for (const file of [
      '../test',
      'a/.env',
      '/etc/passwd',
      'x//file',
      'tests/file*',
      'a'.repeat(241),
    ]) {
      expect(invalid({ ...inputs, required_fixtures: [file] })).toBe(true)
    }
  })
  it('keeps the affected repository and excludes unrelated blockers from prerequisites', () => {
    const b = {
      repo_id: 'b',
      code: 'validation.missing_tool',
      message: 'git',
      task_role_id: null,
      actor_ref: null,
    }
    expect(
      prerequisiteIssues({
        ...overview,
        blockers: [b, { ...b, code: 'review.checkpoint.pending' }],
      }),
    ).toEqual([b])
  })
  it('selects only the exact definition from a writable repository', () => {
    const selected = draftState(task, overview, [def, { ...def, id: 'other', repo_id: 'c' }], draft)
    expect(selected.eligible).toEqual([def])
    expect(selected.invalid).toBe(false)
    for (const change of [
      { state: 'retired' as const },
      { id: 'different' },
      { project_id: 'other' },
      { repo_id: 'c' },
      { definition_digest: 'other' },
    ]) {
      expect(draftState(task, overview, [{ ...def, ...change }], draft).invalid).toBe(true)
    }
  })
  it('rejects stale drafts, invalid criteria and unsupported grants', () => {
    expect(draftState(task, { ...overview, authorization_version: 9 }, [def], draft).conflict).toBe(
      true,
    )
    for (const criterion of ['  ', 'é'.repeat(257), undefined]) {
      expect(
        draftState(task, overview, [def], { ...draft, pins: [{ ...pin, criterion }] }).invalid,
      ).toBe(true)
    }
    expect(readPins({ validation_checks: [{ unknown: true }] })).toBeNull()
    expect(
      draftState(task, { ...overview, envelope: { schema_version: 3 } }, [], undefined).invalid,
    ).toBe(true)
  })
  it('keeps existing authority, including on removal, and leaves first-time defaults alone', () => {
    const changed = buildEnvelope(overview, [pin], true)
    expect(changed).toEqual({ ...(overview.envelope as object), validation_checks: [pin] })
    expect(buildEnvelope({ ...overview, envelope: changed }, [], true)).toEqual({
      ...(overview.envelope as object),
      validation_checks: [],
    })
    expect(buildEnvelope({ ...overview, mode: 'manual' }, [], false)).toBeNull()
    expect(buildEnvelope(overview, [], false)).toBe(overview.envelope)
  })
  it('does not use evidence from another grant, request or workspace', () => {
    const q = {
      id: 'request',
      task_id: task.id,
      authorization_version: 8,
      check_definition_id: def.id,
      definition_digest: def.definition_digest,
      trigger_kind: 'after_integration',
      candidate_run_id: 'run',
      workspace_id: 'workspace',
      commit_sha: 'commit',
      workspace_snapshot_digest: 'snapshot',
    } as ValidationCheckRequestResponse
    const run = {
      id: 'run',
      task_id: task.id,
      check_request_id: q.id,
      catalog_check_id: def.id,
      definition_digest: def.definition_digest,
      workspace_id: q.workspace_id,
      commit_sha: q.commit_sha,
      workspace_snapshot_digest: q.workspace_snapshot_digest,
      repo_id: 'b',
      status: 'passed',
    } as ValidationRunResponse
    const proof = currentChecks(pin, def, [{ ...q, authorization_version: 7 }, q], [run], overview)
    expect(proof).toEqual([{ q, run }])
    for (const change of [
      { workspace_id: 'wrong' },
      { repo_id: 'a' },
      { commit_sha: 'old' },
      { check_request_id: 'another' },
      { workspace_snapshot_digest: 'old' },
    ]) {
      expect(currentChecks(pin, def, [q], [{ ...run, ...change }], overview)[0].run).toBeUndefined()
    }
  })
})
