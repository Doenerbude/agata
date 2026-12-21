/** Sets `data-theme` on <html> from the system preference and keeps it in step (UI-10). */
export function followSystemTheme() {
  const dark = window.matchMedia('(prefers-color-scheme: dark)')
  const apply = () => {
    document.documentElement.dataset.theme = dark.matches ? 'dark' : 'light'
  }
  apply()
  dark.addEventListener('change', apply)
}
