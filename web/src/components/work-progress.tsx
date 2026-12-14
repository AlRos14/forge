import { useTranslation } from 'react-i18next'
import en from '@/locales/en.json'

export function useProgressText() {
  const { t } = useTranslation()
  return (key: keyof typeof en.progress, values: Record<string, string | number> = {}) =>
    t(`progress.${key}`, { defaultValue: en.progress[key], ...values })
}

export function itemLabel(key: string) {
  switch (key) {
    case 'done':
      return 'doneItem'
    case 'blocked':
      return 'blockedItem'
    case 'pending':
      return 'pendingItem'
    case 'cancelled':
      return 'cancelledItem'
    default:
      return null
  }
}

const colors = {
  done: 'bg-emerald-600 dark:bg-emerald-400',
  active: 'bg-sky-600 dark:bg-sky-400',
  blocked: 'bg-amber-500',
  pending: 'bg-muted-foreground/25',
}

export type ProgressCounts = Record<keyof typeof colors, number>

// Adjacent text carries each count. Width represents item count, never effort.
export function WorkProgress({ counts }: { counts: ProgressCounts }) {
  return (
    <span aria-hidden="true" className="flex h-2 w-full overflow-hidden rounded-full bg-muted">
      {(Object.keys(colors) as Array<keyof ProgressCounts>).map((key) =>
        counts[key] ? (
          <span key={key} className={colors[key]} style={{ flex: counts[key] }} />
        ) : null,
      )}
    </span>
  )
}
