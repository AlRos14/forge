import { Link } from '@tanstack/react-router'
import {
  useProjectValidationChecksQuery,
  useTaskValidationCheckRequestsQuery,
  useValidationsQuery,
} from '@/api/hooks'
import { RepositoryIdentity } from '@/components/repository-identity'
import { Button } from '@/components/ui/button'
import { useProgressText } from '@/components/work-progress'
import type { Task, TaskCoordinationOverviewResponse as Overview } from '@/types/generated'
import {
  type CheckPin,
  type CheckDraft,
  checkBase,
  currentChecks,
  draftState,
  exactCheck,
  readPins,
  writableIds,
  validInputs,
  prerequisiteIssues,
} from './acceptance-checks'
import { canEditTaskCoordinationAuthorization } from './task-coordination-status'

function CatalogLink({ task }: { task: Task }) {
  const t = useProgressText()
  return (
    <Link
      to="/projects/$projectId/settings/$tab"
      params={{ projectId: task.project_id, tab: 'validation' }}
      className="text-xs underline underline-offset-2"
    >
      {t('checksSettings')}
    </Link>
  )
}
function when(p: CheckPin) {
  return p.before_review ? 'checksBefore' : p.trigger === 'on_request' ? 'checksAsk' : 'checksAfter'
}
type Selection = ReturnType<typeof draftState>
export function AcceptanceEditor({
  task,
  overview,
  selection,
  loading,
  error,
  change,
}: {
  task: Task
  overview: Overview
  selection: Selection
  loading: boolean
  error: boolean
  change: (draft?: CheckDraft) => void
}) {
  const t = useProgressText()
  const { eligible, pins, conflict, dirty, unreadable, invalid } = selection
  const update = (next: CheckPin[]) => change({ base: checkBase(overview), pins: next })
  const available = eligible.filter((d) => !pins.some((p) => p.check_key === d.check_key))
  const field = 'w-full min-w-0 rounded-md border bg-background p-2 text-sm'
  return (
    <div id="task-check-editor" className="space-y-2 rounded-md border p-3 text-sm" tabIndex={-1}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h4 className="font-medium">
          {t('checksTitle')} · {pins.length}/8
        </h4>
        <CatalogLink task={task} />
      </div>
      {loading ? (
        <p>{t('checksLoading')}</p>
      ) : error || unreadable ? (
        <p role="alert">{t('checksError')}</p>
      ) : conflict ? (
        <p role="alert">{t('checksStale')}</p>
      ) : (
        <>
          {pins.map((p, i) => {
            const def = exactCheck(task, eligible, p)
            const edit = (changes: Partial<CheckPin>) =>
              update(pins.map((other, j) => (i === j ? { ...other, ...changes } : other)))
            return (
              <div key={p.check_key + '-' + i} className="space-y-2 rounded-md bg-muted/40 p-3">
                <div className="flex flex-wrap items-center justify-between gap-1">
                  <strong className="break-all">
                    {p.check_key}
                    {def ? ' · v' + def.version : ''}
                  </strong>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => update(pins.filter((_, j) => i !== j))}
                  >
                    {t('checksRemove')}
                  </Button>
                </div>
                {def ? (
                  <>
                    <div className="text-xs">
                      {def.repo_id ? <RepositoryIdentity repoId={def.repo_id} /> : t('checksScope')}{' '}
                      · {def.timeout_seconds}s
                    </div>
                    <pre className="whitespace-pre-wrap break-all rounded bg-background p-2 text-xs">
                      {def.command}
                    </pre>
                    <select
                      aria-label={p.check_key}
                      className={field}
                      value={when(p)}
                      onChange={(e) =>
                        edit({
                          trigger:
                            e.target.value === 'checksAsk' ? 'on_request' : 'after_integration',
                          before_review: e.target.value === 'checksBefore',
                          required_tools: undefined,
                          required_fixtures: undefined,
                          definition_id: def.id,
                        })
                      }
                    >
                      {(['checksBefore', 'checksAfter', 'checksAsk'] as const).map((k) => (
                        <option
                          key={k}
                          value={k}
                          disabled={pins.some(
                            (other, j) =>
                              j !== i &&
                              p.check_key === other.check_key &&
                              other.trigger ===
                                (k === 'checksAsk' ? 'on_request' : 'after_integration'),
                          )}
                        >
                          {t(k)}
                        </option>
                      ))}
                    </select>
                    <label className="block text-xs">
                      {t('checksCriterion')} {p.before_review ? '*' : ''}
                      <input
                        className={field}
                        value={p.criterion ?? ''}
                        placeholder={t('checksExample')}
                        aria-required={!!p.before_review}
                        onChange={(e) =>
                          edit({ criterion: e.target.value || undefined, definition_id: def.id })
                        }
                      />
                    </label>
                    {p.before_review ? (
                      <fieldset className="space-y-2 border-t pt-2">
                        <legend className="text-xs font-medium">{t('inputsTitle')}</legend>
                        <p className="text-xs text-muted-foreground">{t('inputsHelp')}</p>
                        <div className="grid gap-2 sm:grid-cols-2">
                          {(['required_tools', 'required_fixtures'] as const).map((key) => (
                            <label key={key} className="min-w-0 text-xs">
                              {t(key === 'required_tools' ? 'inputsTools' : 'inputsFiles')}
                              <input
                                className={field}
                                autoCapitalize="none"
                                spellCheck={false}
                                placeholder={
                                  key === 'required_tools'
                                    ? 'git,python3'
                                    : 'tests/fixtures/example.json'
                                }
                                value={p[key]?.join(',') ?? ''}
                                onChange={(event) => {
                                  const raw = event.currentTarget.value
                                  edit({
                                    [key]: raw ? raw.split(',').map((s) => s.trim()) : undefined,
                                  })
                                }}
                              />
                            </label>
                          ))}
                        </div>
                        {!validInputs(p) ? (
                          <p role="alert" className="text-xs text-destructive">
                            {t('inputsInvalid')}
                          </p>
                        ) : null}
                      </fieldset>
                    ) : null}
                  </>
                ) : (
                  <p className="text-destructive">{t('checksMissing')}</p>
                )}
              </div>
            )
          })}
          {available.length > 0 && pins.length < 8 ? (
            <select
              className={field}
              aria-label={t('checksPick')}
              value=""
              onChange={(e) => {
                const d = available.find((item) => item.id === e.target.value)
                if (d)
                  update([
                    ...pins,
                    {
                      definition_id: d.id,
                      check_key: d.check_key,
                      definition_digest: d.definition_digest,
                      trigger: 'after_integration',
                      before_review: true,
                    },
                  ])
              }}
            >
              <option value="" disabled>
                {t('checksPick')}
              </option>
              {available.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.check_key} · v{d.version} · {d.repo_id?.slice(0, 8) ?? t('checksScope')}
                </option>
              ))}
            </select>
          ) : null}
          {!eligible.length ? (
            <p className="text-xs text-muted-foreground">{t('checksEmpty')}</p>
          ) : null}
          {invalid && pins.every((p) => exactCheck(task, eligible, p)) ? (
            <p role="status" className="text-xs text-amber-800 dark:text-amber-300">
              {t('checksInvalid')}
            </p>
          ) : null}
          {pins.length || dirty ? (
            <p className="text-xs text-muted-foreground">{t('checksWarning')}</p>
          ) : null}
        </>
      )}
      {dirty || conflict ? (
        <Button type="button" size="sm" variant="outline" onClick={() => change()}>
          {t('checksReset')}
        </Button>
      ) : null}
    </div>
  )
}
type Context = { task: Task; overview: Overview }
function Evidence({ task, overview, pins }: Context & { pins: CheckPin[] }) {
  const t = useProgressText()
  const catalog = useProjectValidationChecksQuery(task.project_id, 'active')
  const requests = useTaskValidationCheckRequestsQuery(task.id)
  const runs = useValidationsQuery(task.id)
  if (catalog.isError || requests.isError || runs.isError)
    return <p role="alert">{t('checksError')}</p>
  if (!catalog.data || !requests.data || !runs.data) return <p>{t('checksLoading')}</p>
  const { eligible } = draftState(task, overview, catalog.data.items)
  return (
    <ul className="divide-y">
      {pins.map((p) => {
        const def = exactCheck(task, eligible, p)
        const results = def ? currentChecks(p, def, requests.data.items, runs.data, overview) : []
        const repos =
          p.trigger === 'on_request'
            ? [def?.repo_id ?? null]
            : def?.repo_id
              ? [def.repo_id]
              : writableIds(task)
        return (
          <li key={p.trigger + p.check_key} className="space-y-1 py-2">
            <p className="break-words font-medium">{p.criterion || p.check_key}</p>
            <p className="text-xs text-muted-foreground">
              {p.check_key}
              {def ? ' · v' + def.version : ''} · {t(when(p))}
            </p>
            {p.required_tools?.length ? (
              <p className="break-all text-xs">
                {t('inputsTools')} · {p.required_tools.join(', ')}
              </p>
            ) : null}
            {p.required_fixtures?.length ? (
              <p className="break-all text-xs">
                {t('inputsFiles')} · {p.required_fixtures.join(', ')}
              </p>
            ) : null}
            {!def ? (
              <p className="text-destructive">{t('checksMissing')}</p>
            ) : (
              repos.map((repo) => {
                const head = task.repositories?.find((r) => r.repo_id === repo)?.integration
                  ?.after_sha
                const current =
                  p.trigger === 'on_request'
                    ? results[0]
                    : results.find(
                        ({ q, run }) =>
                          head &&
                          q.commit_sha === head &&
                          q.subject_kind === 'task_integration' &&
                          q.subject_id === task.id &&
                          !q.baseline &&
                          (run ? run.repo_id === repo : def.repo_id === repo),
                      )
                const { q, run } = current ?? {}
                const label = !q
                  ? p.trigger === 'on_request'
                    ? 'checksUnrequested'
                    : 'checksPending'
                  : q.state === 'failed_to_start'
                    ? 'checksStopped'
                    : q.state === 'running'
                      ? 'checksRunning'
                      : q.state === 'queued'
                        ? 'checksWaiting'
                        : q.state !== 'completed'
                          ? 'checksNoRun'
                          : run?.status === 'passed'
                            ? 'checksPassed'
                            : run?.status === 'failed' || run?.status === 'error'
                              ? 'checksFailed'
                              : 'checksNoRun'
                const repoId = repo ?? run?.repo_id
                return (
                  <div
                    key={repo ?? 'project'}
                    className="flex flex-wrap items-center gap-2 text-xs"
                  >
                    {repoId ? <RepositoryIdentity repoId={repoId} /> : null}
                    <code>{(q?.commit_sha ?? head)?.slice(0, 8)}</code>
                    <strong
                      className={
                        label === 'checksPassed'
                          ? 'text-emerald-700 dark:text-emerald-400'
                          : label === 'checksFailed' || label === 'checksStopped'
                            ? 'text-destructive'
                            : ''
                      }
                    >
                      {t(label)}
                    </strong>
                    {q?.failure_code ? <span>{q.failure_code}</span> : null}
                  </div>
                )
              })
            )}
          </li>
        )
      })}
    </ul>
  )
}
export function AcceptanceSummary({
  task,
  overview,
  canManage,
  onEdit,
  refresh,
  refreshing,
}: Context & { canManage: boolean; onEdit: () => void; refresh: () => void; refreshing: boolean }) {
  const t = useProgressText()
  const issues = prerequisiteIssues(overview)
  const pins = readPins(overview.envelope)
  const inactive =
    overview.revoked_at ||
    overview.mode === 'manual' ||
    overview.blockers.some((b) => b.code === 'coordination.authorization_stale')
  return (
    <section
      id="task-acceptance"
      tabIndex={-1}
      data-testid="task-acceptance"
      className="min-w-0 space-y-2 rounded-lg border p-4 text-sm lg:col-span-2"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-semibold">
          {t('checksTitle')}
          {pins?.length ? ' · ' + pins.length : ''}
        </h3>
        {canManage ? (
          <div className="flex flex-wrap items-center gap-3">
            <CatalogLink task={task} />
            {canEditTaskCoordinationAuthorization(overview) ? (
              <Button type="button" variant="outline" size="sm" onClick={onEdit}>
                {t('checksEdit')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>
      {issues.length ? (
        <div
          role="status"
          className="space-y-2 rounded-md border border-amber-500/60 bg-amber-500/5 p-3"
        >
          <h4 className="font-medium">{t('inputsWaiting')}</h4>
          <ul className="space-y-1">
            {issues.map((b) => (
              <li className="break-words text-sm" key={[b.repo_id, b.code, b.message].join('/')}>
                {b.repo_id ? <RepositoryIdentity repoId={b.repo_id} /> : null} · {b.message}
              </li>
            ))}
          </ul>
          <p className="text-xs">
            {t(
              issues.some((b) => b.code === 'validation.check_authority')
                ? 'inputsOwner'
                : 'inputsResume',
            )}
          </p>
          <Button type="button" size="sm" variant="outline" disabled={refreshing} onClick={refresh}>
            {t(refreshing ? 'inputsRefreshing' : 'inputsRefresh')}
          </Button>
        </div>
      ) : null}
      {!pins ? (
        <p role="alert">{t('checksError')}</p>
      ) : !pins.length ? (
        <p className="text-xs text-muted-foreground">{t('checksNone')}</p>
      ) : inactive ? (
        <p>{t('checksInactive')}</p>
      ) : (
        <Evidence task={task} overview={overview} pins={pins} />
      )}
    </section>
  )
}
