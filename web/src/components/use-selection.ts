import { useCallback, useRef, useState, useSyncExternalStore } from 'react'
import { flushSync } from 'react-dom'
import { keptPick, shownRow, type Pick } from '../lib/selection.ts'

// The same widths as the classes `xl` and `md`.
const wide = '(min-width: 80rem)'
const notPhone = '(min-width: 48rem)'

const matches = (query: string) => typeof window !== 'undefined' && window.matchMedia(query).matches

function useMatches(query: string): boolean {
  const subscribe = useCallback((changed: () => void) => {
    const list = window.matchMedia(query)
    list.addEventListener('change', changed)
    return () => list.removeEventListener('change', changed)
  }, [query])
  return useSyncExternalStore(subscribe, () => matches(query), () => false)
}

/** Whether the details card has its place beside the list, instead of over it. */
export const useIsWide = () => useMatches(wide)
export const useIsPhone = () => !useMatches(notPhone)

export interface Selection<T> {
  /** What the details card shows. In a wide window it starts with the first row. */
  item: T | undefined
  /** Whether somebody has chosen it. */
  isPicked: boolean
  pick: (item: T) => void
  close: () => void
  /** Closes the card if it lies over the list, because the page has something to say. */
  uncover: () => void
}

/** The chosen row of a list. `ready`: whether the first row will stay the first one. */
export function useSelection<T extends { id: string }>(list: string, items: T[], ready = true): Selection<T> {
  const isWide = useIsWide()
  const [last, setPick] = useState<Pick>()
  const pick = keptPick(last, list, items)
  if (last !== pick) setPick(pick)
  return {
    item: shownRow(items, pick, isWide && ready),
    isPicked: pick !== undefined,
    pick: (item) => setPick({ list, id: item.id }),
    close: () => {
      // The row can take the focus only when the card does not lie over it any more.
      flushSync(() => setPick(undefined))
      if (pick) document.querySelector<HTMLElement>(`[data-row="${CSS.escape(pick.id)}"]`)?.focus()
    },
    uncover: () => {
      if (!isWide) setPick(undefined)
    },
  }
}

/** On a phone a row opens the page of its object, because there is no room for a card beside it. */
export const hasRoomForDetails = () => matches(notPhone)

/** A form that takes the place of the preview in the details card. What is typed stays while it is not shown. */
export function useSecondView<T extends { id: string }>(selection: Selection<T>) {
  const [view, setView] = useState<'never' | 'shown' | 'hidden'>('never')
  const opener = useRef<Element>(null)
  const isShown = view === 'shown'
  return {
    isShown,
    wasShown: view !== 'never',
    show: () => {
      opener.current = document.activeElement
      setView('shown')
      requestAnimationFrame(() => document.querySelector<HTMLElement>('[data-details-title]')?.focus())
    },
    close: () => {
      if (!isShown) return selection.close()
      // The button can take the focus only when the card is gone.
      flushSync(() => setView('hidden'))
      if (opener.current instanceof HTMLElement) opener.current.focus()
    },
    /** The selection for the list, which closes the form when somebody chooses a row. */
    selection: {
      ...selection,
      item: isShown ? undefined : selection.item,
      pick: (item: T) => {
        if (isShown) setView('hidden')
        selection.pick(item)
      },
    },
  }
}
