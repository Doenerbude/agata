/** After a dialog whose button is gone. With `ifLost`, only if nothing else has the focus. */
export const focusTitle = (ifLost = false) =>
  requestAnimationFrame(() => {
    if (!ifLost || document.activeElement === document.body) document.querySelector('h1')?.focus()
  })
