/** What somebody has chosen, and in which list: the same row in a list with other filters is not chosen. */
export interface Pick {
  list: string
  id: string
}

/** A pick ends when its row is gone. That is also so while a list starts again, so nothing opens by itself afterwards. */
export const keptPick = (pick: Pick | undefined, list: string, items: { id: string }[]): Pick | undefined =>
  pick?.list === list && items.some((item) => item.id === pick.id) ? pick : undefined

/** The row in the details card. `automatic`: the first one, until somebody chooses. */
export const shownRow = <T extends { id: string }>(items: T[], pick: Pick | undefined, automatic: boolean): T | undefined =>
  pick ? items.find((item) => item.id === pick.id) : automatic ? items[0] : undefined

/** Whether several lists together have their first row: each has loaded or failed. */
export const isSettled = (lists: { loaded: boolean; error: unknown }[]) => lists.every(({ loaded, error }) => loaded || error != null)

/** The element that a diagram shows as chosen. `picked`: `null` if somebody has chosen nothing. */
export const chosenElement = (picked: string | null | undefined, wrong: string | undefined): string | undefined => (picked === undefined ? wrong : picked ?? undefined)
