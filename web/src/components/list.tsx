import { useState, type KeyboardEvent, type ReactNode } from 'react'
import type { Pages } from '../lib/queries.ts'
import { Button, Loading, Problem } from './ui.tsx'

export interface Column<T> {
  title: string
  /** Leaves this column out in a narrow window. */
  wide?: boolean
  width?: string
  cell: (item: T) => ReactNode
}

interface Props<T extends { id: string }> {
  label: string
  pages: Pages<T>
  columns: Column<T>[]
  /** The first cell of each row: the link to the object. It gets `tabIndex` and `data-row`. */
  link: (item: T, props: { 'tabIndex': number; 'data-row': string; 'className': string }) => ReactNode
  linkTitle: string
  empty: ReactNode
}

/** A list is one tab stop. J, K, the arrows, Home and End move between the rows, Enter opens one. */
export function List<T extends { id: string }>({ label, pages, columns, link, linkTitle, empty }: Props<T>) {
  const [current, setCurrent] = useState<string>()
  const { items } = pages
  const active = items.some((item) => item.id === current) ? current : items[0]?.id

  const move = (event: KeyboardEvent<HTMLTableSectionElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return
    const rows = [...event.currentTarget.querySelectorAll<HTMLElement>('[data-row]')]
    const at = rows.indexOf(document.activeElement as HTMLElement)
    const to = { j: at + 1, ArrowDown: at + 1, k: at - 1, ArrowUp: at - 1, Home: 0, End: rows.length - 1 }[event.key]
    if (at < 0 || to === undefined) return
    event.preventDefault()
    rows[to]?.focus()
  }

  if (!pages.loaded) return pages.error ? <Problem error={pages.error} onRetry={pages.refresh} /> : <Loading what={label.toLowerCase()} />
  return (
    <div>
      {items.length > 0 && (
        <table className="w-full table-fixed border-collapse text-left">
          <caption className="sr-only">{label}</caption>
          <thead className="bg-sunk text-label text-ink-muted">
            <tr>
              <th scope="col" className="px-4 py-1.5">{linkTitle}</th>
              {columns.map((c) => (
                <th key={c.title} scope="col" className={`px-4 py-1.5 ${c.width ?? ''} ${c.wide ? 'hidden md:table-cell' : ''}`}>{c.title}</th>
              ))}
            </tr>
          </thead>
          <tbody onKeyDown={move}>
            {items.map((item) => (
              <tr key={item.id} onFocus={() => setCurrent(item.id)} className="h-row border-t border-line hover:bg-hover focus-within:bg-selection">
                <td className="px-4">
                  {link(item, { 'tabIndex': item.id === active ? 0 : -1, 'data-row': item.id, 'className': 'block truncate text-body-strong text-action hover:underline focus-visible:-outline-offset-2' })}
                </td>
                {columns.map((c) => (
                  <td key={c.title} className={`truncate px-4 ${c.wide ? 'hidden md:table-cell' : ''}`}>{c.cell(item)}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {items.length === 0 && !pages.more && <div className="p-4 text-ink-muted">{empty}</div>}
      <More pages={pages} />
    </div>
  )
}

/** "Load more", and what went wrong with it. What is loaded stays. */
export function More<T>({ pages }: { pages: Pages<T> }) {
  return (
    <>
      {pages.error && <Problem error={pages.error} />}
      {pages.restarted && <p role="status" className="px-4 py-2">The list has changed, so it starts again at the first page.</p>}
      {pages.more && (
        <div className="border-t border-line px-4 py-2">
          <Button aria-disabled={pages.busy} onClick={() => !pages.busy && void pages.loadMore()}>{pages.busy ? 'Loading…' : 'Load more'}</Button>
        </div>
      )}
    </>
  )
}
