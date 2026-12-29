import { useCallback, useState, useSyncExternalStore } from 'react'

// The same widths as the classes `xl` and `md`.
const wide = '(min-width: 80rem)'
const notPhone = '(min-width: 48rem)'

const matches = (query: string) => typeof window !== 'undefined' && window.matchMedia(query).matches

/** Whether the details card has its place beside the list, instead of over it. */
export function useIsWide(): boolean {
  const subscribe = useCallback((changed: () => void) => {
    const query = window.matchMedia(wide)
    query.addEventListener('change', changed)
    return () => query.removeEventListener('change', changed)
  }, [])
  return useSyncExternalStore(subscribe, () => matches(wide), () => false)
}

export interface Selection<T> {
  /** What the details card shows. In a wide window it starts with the first row. */
  item: T | undefined
  /** Whether somebody has chosen it. */
  isPicked: boolean
  pick: (item: T) => void
  close: () => void
}

/** The chosen row of a list. */
export function useSelection<T extends { id: string }>(items: T[]): Selection<T> {
  const isWide = useIsWide()
  const [picked, setPicked] = useState<string>()
  const found = items.find((item) => item.id === picked)
  return {
    item: found ?? (isWide ? items[0] : undefined),
    isPicked: found !== undefined,
    pick: (item) => setPicked(item.id),
    close: () => {
      setPicked(undefined)
      if (picked !== undefined) document.querySelector<HTMLElement>(`[data-row="${CSS.escape(picked)}"]`)?.focus()
    },
  }
}

/** On a phone a row opens the page of its object, because there is no room for a card beside it. */
export const hasRoomForDetails = () => matches(notPhone)
