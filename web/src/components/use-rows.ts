import { useState, type KeyboardEvent } from 'react'

/** One tab stop for a list. J, K, the arrows, Home and End move between its rows, which have `data-row`. */
export function useRows(ids: string[]) {
  const [current, setCurrent] = useState<string>()
  const active = current !== undefined && ids.includes(current) ? current : ids[0]
  return {
    list: {
      onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
        if (event.ctrlKey || event.metaKey || event.altKey) return
        const rows = [...event.currentTarget.querySelectorAll<HTMLElement>('[data-row]')]
        const at = rows.indexOf(document.activeElement as HTMLElement)
        const to = { j: at + 1, ArrowDown: at + 1, k: at - 1, ArrowUp: at - 1, Home: 0, End: rows.length - 1 }[event.key]
        if (at < 0 || to === undefined) return
        event.preventDefault()
        rows[to]?.focus()
      },
    },
    row: (id: string) => ({ 'data-row': id, 'tabIndex': id === active ? 0 : -1, 'onFocus': () => setCurrent(id) }),
  }
}
