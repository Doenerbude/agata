import type { MouseEvent, ReactNode } from 'react'
import type { Pages } from '../lib/queries.ts'
import { Button, Loading, Problem } from './ui.tsx'
import { useRows } from './use-rows.ts'
import { hasRoomForDetails, type Selection } from './use-selection.ts'

export interface Column<T> {
  title: string
  /** Leaves this column out in a narrow window. */
  wide?: boolean
  width?: string
  cell: (item: T) => ReactNode
}

export interface RowProps {
  'tabIndex': number
  'data-row': string
  'className': string
  'aria-current'?: 'true'
  'onFocus': () => void
  'onClick'?: (event: MouseEvent) => void
}

interface Props<T extends { id: string }> {
  label: string
  pages: Pages<T>
  /** Columns before the link. */
  before?: Column<T>[]
  columns: Column<T>[]
  /** The link of each row to the object. It gets the props. */
  link: (item: T, props: RowProps) => ReactNode
  linkTitle: string
  empty: ReactNode
  /** Shows a preview: a row that is not chosen is chosen first, and then its link opens the page. */
  selection?: Selection<T>
}

const wideOnly = (column: { wide?: boolean }) => (column.wide ? 'hidden md:table-cell' : '')
const cellClass = 'px-[7px] first:pl-5 last:pr-5'

export function List<T extends { id: string }>({ label, pages, before = [], columns, link, linkTitle, empty, selection }: Props<T>) {
  const { items } = pages
  const rows = useRows(items.map((item) => item.id))

  const openLink = (event: MouseEvent, item: T) => {
    const withKey = event.ctrlKey || event.metaKey || event.shiftKey || event.altKey
    if (!selection || withKey || !hasRoomForDetails() || selection.item?.id === item.id) return
    event.preventDefault()
    selection.pick(item)
  }
  const clickRow = (event: MouseEvent<HTMLTableRowElement>, item: T) => {
    if ((event.target as Element).closest('a, button') || !window.getSelection()?.isCollapsed) return
    if (selection && hasRoomForDetails()) selection.pick(item)
    else event.currentTarget.querySelector<HTMLElement>('[data-row]')?.click()
  }

  if (!pages.loaded) return pages.error ? <div className="p-4"><Problem error={pages.error} onRetry={pages.refresh} /></div> : <Loading what={label.toLowerCase()} />
  const head = (column: Column<T>) => <th key={column.title} scope="col" className={`${cellClass} h-8 truncate ${column.width ?? ''} ${wideOnly(column)}`}>{column.title}</th>
  const cell = (item: T) => (column: Column<T>) => <td key={column.title} className={`${cellClass} truncate ${wideOnly(column)}`}>{column.cell(item)}</td>
  return (
    <div className="pb-2">
      {items.length > 0 && (
        <table className="w-full table-fixed border-collapse text-left">
          <caption className="sr-only">{label}</caption>
          <thead className="border-b border-line text-label text-ink-muted [&_th]:font-medium">
            <tr>{before.map(head)}<th scope="col" className={`${cellClass} h-8 truncate`}>{linkTitle}</th>{columns.map(head)}</tr>
          </thead>
          <tbody {...rows.list}>
            {items.map((item) => {
              const isShown = selection?.item?.id === item.id
              return (
                <tr key={item.id} onClick={(event) => clickRow(event, item)} className={`h-row cursor-pointer ${isShown ? 'bg-selection text-on-selection' : 'hover:bg-hover'}`}>
                  {before.map(cell(item))}
                  <td className={cellClass}>
                    {link(item, {
                      ...rows.row(item.id),
                      'className': 'block truncate rounded-sm text-body-strong hover:underline focus-visible:outline-offset-0',
                      'onClick': (event) => openLink(event, item),
                      ...(isShown && { 'aria-current': 'true' }),
                    })}
                  </td>
                  {columns.map(cell(item))}
                </tr>
              )
            })}
          </tbody>
        </table>
      )}
      {items.length === 0 && !pages.more && <div className="px-5 py-4 text-ink-muted">{empty}</div>}
      <More pages={pages} />
    </div>
  )
}

/** "Load more", and what went wrong with it. What is loaded stays. */
export function More<T>({ pages }: { pages: Pages<T> }) {
  return (
    <>
      {pages.error && <div className="px-4 py-2"><Problem error={pages.error} /></div>}
      {pages.restarted && <p role="status" className="px-5 py-2">The list has changed, so it starts again at the first page.</p>}
      {pages.more && (
        <div className="px-5 py-2">
          <Button aria-disabled={pages.busy} onClick={() => !pages.busy && void pages.loadMore()}>{pages.busy ? 'Loading…' : 'Load more'}</Button>
        </div>
      )}
    </>
  )
}
