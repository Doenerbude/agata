import { useEffect, useRef, type ReactNode } from 'react'
import { cardClass, IconButton } from './ui.tsx'
import { useIsWide } from './use-selection.ts'

interface WorkspaceProps {
  header: ReactNode
  children: ReactNode
  aside: ReactNode
  /** The details card is the main thing, so it comes before the rest for the keyboard and in a narrow window. */
  asideFirst?: boolean
}

/** The page of Operate: the heading and the work on the left, the details card on the right. */
export function Workspace({ header, children, aside, asideFirst = false }: WorkspaceProps) {
  return (
    <div className="grid grid-cols-[minmax(0,1fr)] gap-4 p-4 xl:grid-cols-[minmax(0,1fr)_392px] xl:grid-rows-[auto_1fr]">
      <div>{header}</div>
      {asideFirst && aside}
      <div className="min-w-0 space-y-4 xl:col-start-1 xl:row-start-2">{children}</div>
      {!asideFirst && aside}
    </div>
  )
}

const placed = 'xl:sticky xl:top-4 xl:col-start-2 xl:row-span-2 xl:row-start-1 xl:h-[calc(100dvh-2rem)]'

/** The card with its fixed place on the right. In a narrow window it is part of the page. */
export const SideCard = ({ label, children }: { label: string; children: ReactNode }) => (
  <aside aria-label={label} className={`${cardClass} ${placed} flex min-w-0 flex-col xl:overflow-y-auto`}>{children}</aside>
)

interface DetailsProps {
  label: string
  /** Whether somebody has opened it. In a wide window it is always there. */
  open: boolean
  onClose: () => void
  children: ReactNode
}

/** The details card of a list. In a narrow window it lies over the list, takes the focus, and Escape closes it. */
export function DetailsCard({ label, open, onClose, children }: DetailsProps) {
  const card = useRef<HTMLElement>(null)
  const isOver = !useIsWide() && open
  const close = useRef(onClose)
  useEffect(() => {
    close.current = onClose
  })
  useEffect(() => {
    if (!isOver) return
    card.current?.focus()
    const escape = (event: KeyboardEvent) => {
      // Escape in a dialog belongs to the dialog.
      if (event.key === 'Escape' && !event.defaultPrevented && !document.querySelector('dialog[open]')) close.current()
    }
    window.addEventListener('keydown', escape)
    return () => window.removeEventListener('keydown', escape)
  }, [isOver])
  return (
    <aside ref={card} aria-label={label} tabIndex={-1}
      className={`${cardClass} ${placed} flex min-w-0 flex-col overflow-y-auto max-xl:fixed max-xl:inset-y-4 max-xl:right-4 max-xl:z-20 max-xl:w-[min(392px,calc(100vw-2rem))] max-xl:shadow-dialog ${open ? '' : 'max-xl:hidden'}`}>
      <div className="sticky top-0 z-10 flex h-0 justify-end xl:hidden"><IconButton label="Close" icon="close" onClick={onClose} className="m-2 bg-surface" /></div>
      {children}
    </aside>
  )
}
