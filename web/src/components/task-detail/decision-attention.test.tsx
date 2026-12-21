import '@/lib/i18n'
import { fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { DecisionAttention } from './decision-attention'

function panel(taskId: string, userId?: string) {
  return (
    <section>
      <DecisionAttention
        key={JSON.stringify([taskId, userId])}
        taskId={taskId}
        userId={userId}
        answered={2}
      />
      <article data-answerable="true">First</article>
      <article data-answerable="true">Second</article>
      <article>History</article>
    </section>
  )
}

afterEach(() => {
  vi.restoreAllMocks()
  sessionStorage.clear()
})

describe('Task decision attention', () => {
  it('counts short intervals on one actionable decision and stores only an aggregate', () => {
    let time = 0
    vi.spyOn(performance, 'now').mockImplementation(() => time)
    const view = render(panel('task', 'owner'))
    const first = screen.getByText('First')
    const second = screen.getByText('Second')
    const history = screen.getByText('History')
    fireEvent.pointerOver(first)
    time = 31000
    fireEvent.pointerDown(first)
    time += 1000
    fireEvent.click(second)
    time += 1000
    fireEvent.click(history)
    time += 1000
    fireEvent.click(history)
    expect(screen.queryByText(/estimated time/)).toBeNull()
    fireEvent.focusIn(first)
    time += 30000
    fireEvent.keyDown(first)
    time += 30000
    fireEvent.click(first)
    expect(screen.getByText(/estimated time in this tab · 1 min/)).toBeTruthy()
    expect(sessionStorage.getItem('forge:decision-ms:["owner","task"]')).toBe('60000')
    view.rerender(panel('other', 'owner'))
    expect(screen.queryByText(/estimated time/)).toBeNull()
    view.rerender(panel('task', 'different'))
    expect(screen.queryByText(/estimated time/)).toBeNull()
    view.rerender(panel('task', 'owner'))
    expect(screen.getByText(/estimated time in this tab · 1 min/)).toBeTruthy()
  })

  it('ignores events while hidden and gaps across loss of focus', () => {
    let time = 0
    vi.spyOn(performance, 'now').mockImplementation(() => time)
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    render(panel('task', 'owner'))
    const first = screen.getByText('First')
    fireEvent.click(first)
    fireEvent.blur(window)
    time += 5000
    fireEvent.click(first)
    hidden.mockReturnValue(true)
    fireEvent(document, new Event('visibilitychange'))
    time += 5000
    fireEvent.click(first)
    hidden.mockReturnValue(false)
    fireEvent(document, new Event('visibilitychange'))
    time += 5000
    fireEvent.click(first)
    expect(screen.queryByText(/estimated time/)).toBeNull()
    expect(sessionStorage.getItem('forge:decision-ms:["owner","task"]')).toBeNull()
  })

  it('keeps the estimate usable in memory if the browser blocks storage', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('disabled')
    })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('disabled')
    })
    let time = 0
    vi.spyOn(performance, 'now').mockImplementation(() => time)
    render(panel('task', 'owner'))
    const first = screen.getByText('First')
    fireEvent.click(first)
    time += 5000
    fireEvent.click(first)
    expect(screen.getByText(/estimated time in this tab · <1 min/)).toBeTruthy()
  })
})
