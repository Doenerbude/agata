// Whether the sidebar is expanded. A browser can refuse storage, and then the choice lasts until the next visit.
const key = 'agata.sidebar'

type Store = () => Pick<Storage, 'getItem' | 'setItem'>
// Not `localStorage` itself: reading the property can already throw.
const browser: Store = () => window.localStorage

export function readExpanded(store = browser): boolean {
  try {
    return store().getItem(key) === 'expanded'
  } catch {
    return false
  }
}

export function writeExpanded(expanded: boolean, store = browser): void {
  try {
    store().setItem(key, expanded ? 'expanded' : 'rail')
  } catch {
    // Nothing to do: the sidebar itself has changed.
  }
}
