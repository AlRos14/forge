import { useEffect, useRef, useState } from 'react'
import { useProgressText } from '@/components/work-progress'

function readTotal(key: string) {
  try {
    const total = Number(sessionStorage.getItem(key))
    return Number.isFinite(total) && total > 0 ? total : 0
  } catch {
    return 0
  }
}

function formatMinutes(total: number) {
  if (total <= 0) return null
  return total < 60_000 ? '<1' : Math.round(total / 60_000)
}

// Remount on account or task change. Keep only the aggregate in this tab.
// No clock ticks, event history, answers or server requests.
export function DecisionAttention({
  taskId,
  userId,
  answered,
}: {
  taskId: string
  userId?: string
  answered: number
}) {
  const progress = useProgressText()
  const ref = useRef<HTMLDivElement>(null)
  const key = userId ? 'forge:decision-ms:' + JSON.stringify([userId, taskId]) : null
  const [minutes, setMinutes] = useState(() => formatMinutes(key ? readTotal(key) : 0))

  useEffect(() => {
    const panel = ref.current?.closest('section')
    if (!key || !panel) return
    const storageKey = key
    let elapsed = readTotal(key)
    let saved = elapsed
    let last: { card: Element; time: number } | undefined
    function save() {
      if (elapsed === saved) return
      saved = elapsed
      try {
        sessionStorage.setItem(storageKey, String(elapsed))
      } catch {
        // Private browsing may disable storage. Keep the current view usable.
      }
    }
    function reset() {
      last = undefined
      save()
    }
    function activity(event: Event) {
      const card =
        event.target instanceof Element && event.target.closest('[data-answerable="true"]')
      if (!card || document.hidden) return reset()
      const time = performance.now()
      const gap = last?.card === card ? time - last.time : 0
      last = { card, time }
      if (gap <= 0 || gap > 30_000) return
      elapsed += gap
      setMinutes(formatMinutes(elapsed))
      if (event.type === 'click') save()
    }
    const events = ['pointerover', 'pointerdown', 'focusin', 'keydown', 'click']
    events.forEach((name) => panel.addEventListener(name, activity, true))
    panel.addEventListener('pointerleave', reset)
    document.addEventListener('visibilitychange', reset)
    window.addEventListener('blur', reset)
    window.addEventListener('pagehide', reset)
    return () => {
      events.forEach((name) => panel.removeEventListener(name, activity, true))
      panel.removeEventListener('pointerleave', reset)
      document.removeEventListener('visibilitychange', reset)
      window.removeEventListener('blur', reset)
      window.removeEventListener('pagehide', reset)
      save()
    }
  }, [key])

  return (
    <div ref={ref} className="flex flex-wrap gap-x-3 text-xs text-muted-foreground empty:hidden">
      {answered > 0 && <span>{progress('recordedDecisions', { total: answered })}</span>}
      {minutes !== null && (
        <details>
          <summary className="cursor-pointer">
            {progress('attentionTime', {
              minutes,
            })}
          </summary>
          <p className="mt-1 max-w-prose">{progress('attentionHelp')}</p>
        </details>
      )}
    </div>
  )
}
