// State icons, 16 px grid. Color comes from the parent: className="text-state-incident".
// Set --icon-cut to the background when the icon sits on a fill, so the cut-out matches.
import type { ReactNode, SVGProps } from 'react'

export type InstanceState = 'active' | 'suspended' | 'completed' | 'canceled' | 'incident'
export type JobState = 'job-waiting' | 'job-running' | 'job-retrying' | 'job-failed'
export type TaskState = 'task-unassigned' | 'task-mine' | 'task-others' | 'task-due-soon' | 'task-overdue'
export type AgataState = InstanceState | JobState | TaskState

const paths: Record<AgataState, ReactNode> = {
  'active': (
    <><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.75"/><circle cx="8" cy="8" r="2.75" fill="currentColor"/></>
  ),
  'incident': (
    <><path d="M8 1.2 15.4 14.4H.6Z" fill="currentColor" stroke="currentColor" strokeLinejoin="round"/><path d="M8 5.8v4" stroke="var(--icon-cut,var(--surface))" strokeWidth="1.8" strokeLinecap="round"/><circle cx="8" cy="12.2" r="1" fill="var(--icon-cut,var(--surface))"/></>
  ),
  'suspended': (
    <><rect x="3" y="2.5" width="3.6" height="11" rx=".6" fill="currentColor"/><rect x="9.4" y="2.5" width="3.6" height="11" rx=".6" fill="currentColor"/></>
  ),
  'completed': (
    <><path d="m2.5 8.6 3.6 3.6 7.4-8.2" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round"/></>
  ),
  'canceled': (
    <><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.75"/><path d="m4 12 8-8" stroke="currentColor" strokeWidth="1.75"/></>
  ),
  'job-waiting': (
    <><circle cx="2.8" cy="8" r="1.7" fill="currentColor"/><circle cx="8" cy="8" r="1.7" fill="currentColor"/><circle cx="13.2" cy="8" r="1.7" fill="currentColor"/></>
  ),
  'job-running': (
    <><path d="M4 2.2v11.6L13.8 8Z" fill="currentColor" stroke="currentColor" strokeWidth="1" strokeLinejoin="round"/></>
  ),
  'job-retrying': (
    <><path d="M13.4 8.8A5.5 5.5 0 1 1 11.9 4" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"/><path d="M13.6 1v4.6H9Z" fill="currentColor"/></>
  ),
  'job-failed': (
    <><path d="M5 1h6l4 4v6l-4 4H5l-4-4V5Z" fill="currentColor"/><path d="m5.4 5.4 5.2 5.2m0-5.2-5.2 5.2" stroke="var(--icon-cut,var(--surface))" strokeWidth="1.8" strokeLinecap="round"/></>
  ),
  'task-unassigned': (
    <><circle cx="8" cy="8" r="6" fill="none" stroke="currentColor" strokeWidth="1.75" strokeDasharray="2.6 2.11"/></>
  ),
  'task-mine': (
    <><circle cx="8" cy="4.6" r="3.2" fill="currentColor"/><path d="M1.8 14.6c0-3.6 2.6-5.4 6.2-5.4s6.2 1.8 6.2 5.4Z" fill="currentColor"/></>
  ),
  'task-others': (
    <><circle cx="8" cy="4.8" r="2.7" fill="none" stroke="currentColor" strokeWidth="1.6"/><path d="M2.6 14c.2-2.9 2.3-4.3 5.4-4.3s5.2 1.4 5.4 4.3" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round"/></>
  ),
  'task-due-soon': (
    <><circle cx="8" cy="8" r="6.2" fill="none" stroke="currentColor" strokeWidth="1.7"/><path d="M8 4.4V8l2.6 1.7" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round"/></>
  ),
  'task-overdue': (
    <><path d="M3 1.2v13.6" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round"/><path d="M3.6 2h10l-2.6 3.6L13.6 9.2h-10Z" fill="currentColor"/></>
  ),
}

export function StateIcon({ state, size = 14, ...props }: { state: AgataState; size?: number } & SVGProps<SVGSVGElement>) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true" {...props}>
      {paths[state]}
    </svg>
  )
}
