import { Link, useMatch, type LinkProps } from '@tanstack/react-router'
import { useState, type ReactNode } from 'react'
import { readExpanded, writeExpanded } from '../lib/sidebar.ts'
import { Icon, type IconName } from './icons.tsx'
import { pillClass } from './ui.tsx'

const areas: { to: LinkProps['to']; icon: IconName; label: string }[] = [
  { to: '/operate', icon: 'operate', label: 'Operate' },
  { to: '/tasks', icon: 'tasks', label: 'Tasks' },
]

const item = 'flex rounded-md text-small font-medium text-ink-muted transition-colors duration-(--duration-fast) hover:bg-hover hover:text-ink aria-[current]:bg-selection aria-[current]:font-semibold aria-[current]:text-on-selection'
const rail = `${item} condensed w-full flex-col items-center gap-[3px] px-0.5 py-2`
const row = `${item} w-full items-center gap-2.5 px-2.5 py-2 text-left !text-body`
const bar = `${item} condensed min-w-0 flex-1 flex-col items-center gap-0.5 px-0.5 py-2`

/** The areas on the left, on a phone at the bottom, and the page beside them. */
export function Shell({ children }: { children: ReactNode }) {
  const [expanded, setExpanded] = useState(() => readExpanded())
  // On a phone the button that completes a task takes the place of the areas.
  const hasTask = useMatch({ from: '/tasks/$id', shouldThrow: false }) !== undefined
  const toggle = () => {
    writeExpanded(!expanded)
    setExpanded(!expanded)
  }
  return (
    <div className="flex min-h-dvh flex-col bg-ground text-ink md:flex-row">
      <a href="#content" className="sr-only focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:z-50 focus:rounded-md focus:bg-raised focus:px-3 focus:py-2 focus:shadow-popover">Skip to the content</a>
      <div className={`sticky top-0 hidden h-dvh shrink-0 flex-col overflow-y-auto bg-nav py-4 transition-[width] duration-(--duration-base) ease-(--ease-out) md:flex ${expanded ? 'w-58 px-3' : 'w-20 px-2'}`}>
        <Link to="/" aria-label="Agata, start page" className={`mb-3.5 rounded-md text-[18px] leading-7 font-bold ${expanded ? 'pl-2.5' : 'text-center'}`}>Agata</Link>
        <nav aria-label="Areas" className="flex flex-col gap-0.5">
          {areas.map(({ to, icon, label }) => (
            <Link key={label} to={to} className={expanded ? row : rail}><Icon name={icon} size={19} /><span className="max-w-full truncate">{label}</span></Link>
          ))}
        </nav>
        <button type="button" aria-expanded={expanded} onClick={toggle} className={`mt-auto ${expanded ? row : rail}`}>
          <Icon name="sidebar" size={19} /><span className="max-w-full truncate">{expanded ? 'Collapse' : 'Expand'}<span className="sr-only"> the sidebar</span></span>
        </button>
      </div>
      <main id="content" tabIndex={-1} className="min-w-0 grow outline-none">{children}</main>
      <nav aria-label="Areas" className={`sticky bottom-0 z-10 gap-2 border-t border-line bg-surface px-1 pt-1.5 pb-[max(6px,env(safe-area-inset-bottom))] md:hidden ${hasTask ? 'hidden' : 'flex'}`}>
        <Link to="/" activeOptions={{ exact: true }} className={bar}><Icon name="home" size={19} /><span className="max-w-full truncate">Home</span></Link>
        {areas.map(({ to, icon, label }) => (
          <Link key={label} to={to} className={bar}><Icon name={icon} size={19} /><span className="max-w-full truncate">{label}</span></Link>
        ))}
      </nav>
    </div>
  )
}

/** The lists of Operate, above the heading of each. */
export const OperatePages = () => (
  <nav aria-label="Operate" className="flex flex-wrap gap-0.5">
    <Link to="/operate/processes" className={pillClass}>Processes</Link>
    <Link to="/operate/instances" activeOptions={{ includeSearch: false }} className={pillClass}>Instances</Link>
    <Link to="/operate/problems" className={pillClass}>Problems</Link>
  </nav>
)

/** The way back from one object to its list. */
export const Back = ({ children, ...link }: Pick<LinkProps, 'to' | 'params' | 'search'> & { children: ReactNode }) => (
  <Link {...link} className="inline-flex min-h-7 max-w-full items-center gap-2 rounded-md px-2 text-label !font-medium text-ink-muted hover:bg-hover hover:text-ink">
    <Icon name="back" size={15} /><span className="truncate">{children}</span>
  </Link>
)
