import type {
  Task,
  TaskCoordinationOverviewResponse as Overview,
  ValidationCheckDefinitionResponse as Definition,
  ValidationCheckRequestResponse,
  ValidationRunResponse,
} from '@/types/generated'

export type CheckPin = {
  check_key: string
  definition_digest: string
  definition_id?: string
  criterion?: string
  before_review?: boolean
  required_tools?: string[]
  required_fixtures?: string[]
  trigger: 'on_request' | 'after_integration'
}
export type CheckDraft = { base: string; pins: CheckPin[] }
function object(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v)
}
function stringList(value: unknown) {
  return (
    value === undefined || (Array.isArray(value) && value.every((item) => typeof item === 'string'))
  )
}
export function validInputs(pin: CheckPin) {
  const tools = pin.required_tools ?? []
  const files = pin.required_fixtures ?? []
  const unique = (items: string[]) => items.length <= 8 && new Set(items).size === items.length
  const segment = (item: string) => /^[A-Za-z0-9][A-Za-z0-9._+-]*$/.test(item)
  return (
    (pin.before_review || (!tools.length && !files.length)) &&
    unique(tools) &&
    unique(files) &&
    tools.every((item) => item.length <= 64 && segment(item)) &&
    files.every((item) => item.length <= 240 && item.split('/').every(segment))
  )
}
export function prerequisiteIssues(overview: Overview) {
  return overview.blockers.filter((b) =>
    [
      'validation.missing_tool',
      'validation.missing_fixture',
      'validation.workspace_pending',
      'validation.check_authority',
    ].includes(b.code),
  )
}
function isPin(v: unknown): v is CheckPin {
  return (
    object(v) &&
    stringList(v.required_tools) &&
    stringList(v.required_fixtures) &&
    typeof v.check_key === 'string' &&
    typeof v.definition_digest === 'string' &&
    (v.trigger === 'on_request' || v.trigger === 'after_integration') &&
    (v.definition_id === undefined || typeof v.definition_id === 'string') &&
    (v.criterion === undefined || typeof v.criterion === 'string') &&
    (v.before_review === undefined || typeof v.before_review === 'boolean')
  )
}
export function readPins(value: unknown) {
  if (!object(value) || !('validation_checks' in value)) return []
  const checks = value.validation_checks
  return Array.isArray(checks) && checks.every(isPin) ? checks : null
}
export function writableIds(task: Task) {
  return task.repositories?.length
    ? task.repositories
        .filter((r) => r.role === 'primary' || r.role === 'affected')
        .map((r) => r.repo_id)
    : task.repo_id
      ? [task.repo_id]
      : []
}
export function availableChecks(task: Task, items: Definition[]) {
  const ids = writableIds(task)
  return items.filter(
    (d) =>
      d.state === 'active' &&
      d.project_id === task.project_id &&
      ids.length &&
      (!d.repo_id || ids.includes(d.repo_id)),
  )
}
export function exactCheck(task: Task, defs: Definition[], p: CheckPin) {
  return defs.find(
    (d) =>
      d.check_key === p.check_key &&
      d.definition_digest === p.definition_digest &&
      (p.definition_id ? d.id === p.definition_id : !d.repo_id || d.repo_id === task.repo_id),
  )
}
export function checkBase(o: Overview) {
  return [
    o.task_id,
    o.authorization_version,
    o.envelope_digest,
    o.team_digest,
    o.task_version,
  ].join('/')
}
export function draftState(
  task: Task,
  o: Overview,
  defs: Definition[] | undefined,
  draft?: CheckDraft,
) {
  const saved = readPins(o.envelope)
  const pins = draft?.pins ?? saved ?? []
  const eligible = availableChecks(task, defs ?? [])
  const dirty = JSON.stringify(saved) !== JSON.stringify(pins)
  const conflict = Boolean(draft && draft.base !== checkBase(o))
  const badVersion =
    object(o.envelope) &&
    o.envelope.schema_version !== undefined &&
    ![1, 2].includes(Number(o.envelope.schema_version))
  const invalid =
    !saved ||
    badVersion ||
    conflict ||
    pins.length > 8 ||
    pins.some(
      (p) =>
        !validInputs(p) ||
        !exactCheck(task, eligible, p) ||
        (p.before_review &&
          (!p.definition_id || !p.criterion?.trim() || p.trigger !== 'after_integration')) ||
        (p.criterion !== undefined &&
          (!p.criterion.trim() || new TextEncoder().encode(p.criterion).length > 512)),
    )
  return { pins, eligible, dirty, conflict, invalid, unreadable: !saved || badVersion }
}
export function buildEnvelope(o: Overview, pins: CheckPin[], dirty: boolean) {
  const first = !o.requested_by && o.mode === 'manual' && !o.revoked_at
  if (!dirty) return first ? null : o.envelope
  const roles = o.team.filter((r) => r.capabilities.includes('formal_review')).map((r) => r.role)
  const base = object(o.envelope) ? o.envelope : {}
  return {
    ...base,
    ...(first && roles.length ? { allowed_review_roles: roles } : {}),
    schema_version: 2,
    validation_checks: pins,
  }
}
export function currentChecks(
  p: CheckPin,
  def: Definition,
  requests: ValidationCheckRequestResponse[],
  runs: ValidationRunResponse[],
  o: Overview,
) {
  return requests
    .filter(
      (q) =>
        q.task_id === o.task_id &&
        q.check_definition_id === def.id &&
        q.definition_digest === p.definition_digest &&
        q.authorization_version === o.authorization_version &&
        q.trigger_kind ===
          (p.trigger === 'on_request' ? 'coordinator_request' : 'after_integration'),
    )
    .map((q) => {
      const run = runs.find(
        (r) =>
          r.id === q.candidate_run_id &&
          r.task_id === q.task_id &&
          r.check_request_id === q.id &&
          r.workspace_id === q.workspace_id &&
          r.commit_sha === q.commit_sha &&
          r.workspace_snapshot_digest === q.workspace_snapshot_digest &&
          r.catalog_check_id === def.id &&
          r.definition_digest === p.definition_digest &&
          (!def.repo_id || def.repo_id === r.repo_id),
      )
      return { q, run }
    })
}
