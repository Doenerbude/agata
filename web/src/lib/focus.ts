/** After a dialog whose button is gone. With `ifLost`, only if nothing else has the focus. The heading
 * cannot get it while the dialog is open, and React can close that some frames later. */
export const focusTitle = (ifLost = false, frames = 30) =>
  requestAnimationFrame(() => {
    if (document.querySelector('dialog[open]')) {
      if (frames > 0) focusTitle(ifLost, frames - 1)
    } else if (!ifLost || document.activeElement === document.body) document.querySelector('h1')?.focus()
  })
