import type { Draft } from './variables.ts'

/** What somebody has typed for tasks that are not completed yet. It is only in memory: a reload forgets it. */
export function createDrafts(most = 100) {
  const all = new Map<string, Draft[]>()
  return {
    of: (task: string): Draft[] => all.get(task) ?? [],
    keep: (task: string, drafts: Draft[]) => {
      // The latest one is last, so the oldest one goes first.
      all.delete(task)
      if (drafts.length > 0) all.set(task, drafts)
      const [oldest] = all.keys()
      if (all.size > most && oldest !== undefined) all.delete(oldest)
    },
    drop: (task: string) => void all.delete(task),
  }
}

export const taskDrafts = createDrafts()
