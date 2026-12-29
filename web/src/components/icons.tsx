// Interface icons from Lucide (ISC, web/public/licenses/Lucide-ISC.txt). States have their own icons in state-icons.tsx.
import type { ReactNode } from 'react'

const paths = {
  'home': <><path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></>,
  'operate': <><rect width="8" height="8" x="3" y="3" rx="2"/><path d="M7 11v4a2 2 0 0 0 2 2h4"/><rect width="8" height="8" x="13" y="13" rx="2"/></>,
  'tasks': <><polyline points="22 12 16 12 14 15 10 15 8 12 2 12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11"/></>,
  'sidebar': <><rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/></>,
  'back': <><path d="m12 19-7-7 7-7"/><path d="M19 12H5"/></>,
  'open': <><path d="M5 12h14"/><path d="m12 5 7 7-7 7"/></>,
  'more': <path d="m9 18 6-6-6-6"/>,
  'minus': <path d="M5 12h14"/>,
  'plus': <><path d="M5 12h14"/><path d="M12 5v14"/></>,
  'fit': <><path d="M8 3H5a2 2 0 0 0-2 2v3"/><path d="M21 8V5a2 2 0 0 0-2-2h-3"/><path d="M3 16v3a2 2 0 0 0 2 2h3"/><path d="M16 21h3a2 2 0 0 0 2-2v-3"/></>,
  'close': <><path d="M18 6 6 18"/><path d="m6 6 12 12"/></>,
  'cancel': <><circle cx="12" cy="12" r="10"/><path d="M4.929 4.929 19.07 19.071"/></>,
  'retry': <><path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/></>,
  'start': <path d="M5 5a2 2 0 0 1 3.008-1.728l11.997 6.998a2 2 0 0 1 .003 3.458l-12 7A2 2 0 0 1 5 19z"/>,
  'upload': <><path d="M12 3v12"/><path d="m17 8-5-5-5 5"/><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/></>,
  'info': <><circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/></>,
} satisfies Record<string, ReactNode>

export type IconName = keyof typeof paths

/** Always beside a text, or in a button with a label: the icon itself says nothing to a screen reader. */
export const Icon = ({ name, size = 16, className = '' }: { name: IconName; size?: number; className?: string }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={`shrink-0 ${className}`}>
    {paths[name]}
  </svg>
)
