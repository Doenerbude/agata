/** Takes everything but this element out of reach for keyboard, mouse and screen readers.
 * Dialogs stay, because they lie above it. The result gives everything back. */
export function disableAround(element: HTMLElement): () => void {
  const disabled: HTMLElement[] = []
  for (let inner = element; inner.parentElement && inner.id !== 'root'; inner = inner.parentElement) {
    for (const other of inner.parentElement.children) {
      if (other === inner || !(other instanceof HTMLElement) || other.inert || other.localName === 'dialog') continue
      other.inert = true
      disabled.push(other)
    }
  }
  return () => {
    for (const other of disabled) other.inert = false
  }
}
