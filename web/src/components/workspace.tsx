import { useEffect, useLayoutEffect, useRef, type ReactNode } from 'react'
import { focusTitle } from '../lib/focus.ts'
import { disableAround } from '../lib/modal.ts'
import { cardClass, IconButton } from './ui.tsx'
import { useIsPhone, useIsWide } from './use-selection.ts'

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
    <div className="grid grid-cols-[minmax(0,1fr)] content-start gap-4 p-4 max-md:has-[>[data-page]]:[&>:not([data-page],dialog)]:hidden xl:grid-cols-[minmax(0,1fr)_392px] xl:grid-rows-[auto_1fr]">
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

// Whole class names, because Tailwind looks for them in the text of this file.
const over = {
  always: 'overflow-y-auto max-xl:fixed max-xl:inset-y-4 max-xl:right-4 max-xl:z-20 max-xl:w-[min(392px,calc(100vw-2rem))] max-xl:shadow-dialog',
  fromTablet: 'md:overflow-y-auto md:max-xl:fixed md:max-xl:inset-y-4 md:max-xl:right-4 md:max-xl:z-20 md:max-xl:w-[392px] md:max-xl:shadow-dialog',
}

interface DetailsProps {
  label: string
  /** Whether somebody has opened it. In a wide window it is always there. */
  open: boolean
  onClose: () => void
  /** On a phone it takes the place of the page, so that it does not cover the logo of a diagram. */
  asPage?: boolean
  children: ReactNode
}

/** The details card of a list. In a narrow window it lies over the list like a dialog: it takes the focus,
 * nothing else can be reached, and Escape or a press beside it closes it. */
export function DetailsCard({ label, open, onClose, asPage = false, children }: DetailsProps) {
  const card = useRef<HTMLElement>(null)
  const isOver = !useIsWide() && open
  // As a page there is nothing below it.
  const isPage = useIsPhone() && asPage
  const isModal = isOver && !isPage
  const close = useRef(onClose)
  useEffect(() => {
    close.current = onClose
  })
  // A layout effect, so that the page can take the focus again as soon as the card is closed.
  useLayoutEffect(() => (isModal && card.current ? disableAround(card.current) : undefined), [isModal])
  useEffect(() => {
    if (!isOver) return
    if (!card.current?.contains(document.activeElement)) card.current?.focus()
    const escape = (event: KeyboardEvent) => {
      // Escape in a dialog belongs to the dialog.
      if (event.key === 'Escape' && !event.defaultPrevented && !document.querySelector('dialog[open]')) close.current()
    }
    const press = (event: PointerEvent) => {
      if (isModal && !card.current?.contains(event.target as Node) && !document.querySelector('dialog[open]')) close.current()
    }
    window.addEventListener('keydown', escape)
    window.addEventListener('pointerdown', press)
    return () => {
      window.removeEventListener('keydown', escape)
      window.removeEventListener('pointerdown', press)
      // The row can be gone, and then nothing has the focus.
      focusTitle(true)
    }
  }, [isOver, isModal])
  return (
    <aside ref={card} role={isModal ? 'dialog' : undefined} aria-modal={isModal || undefined} aria-label={label} tabIndex={-1} data-page={(asPage && open) || undefined}
      className={`${cardClass} ${placed} flex min-w-0 flex-col ${asPage ? over.fromTablet : over.always} ${open ? '' : 'max-xl:hidden'}`}>
      <div className="sticky top-0 z-10 flex h-0 justify-end xl:hidden"><IconButton label="Close" icon="close" onClick={onClose} className="m-2 bg-surface" /></div>
      {children}
    </aside>
  )
}

/** The heading of a form in the details card. In a narrow window the card has its own button to close it. */
export const DetailsTitle = ({ children, onClose }: { children: ReactNode; onClose: () => void }) => (
  <div className="flex items-start justify-between gap-2 pr-8 xl:pr-0">
    <h2 data-details-title tabIndex={-1} className="rounded-sm text-[19px] leading-[26px] font-[650] tracking-[-0.005em]">{children}</h2>
    <IconButton label="Close" icon="close" onClick={onClose} className="-my-1.5 -mr-2 max-xl:hidden" />
  </div>
)
