// Before the first picture, so that it has the colours that were chosen: a classic script of its own (vite.config.ts).
// The rest of it is applyLook() in lib/prefs.svelte.ts.
(() => {
  const { dataset } = document.documentElement
  try {
    dataset.theme = localStorage.getItem('theme') || 'slate'
    dataset.scheme = localStorage.getItem('scheme') || 'system'
  } catch { /* A browser that keeps nothing: the usual ones */ }
  // The Android app has the same mark over the page until something is drawn
  if (window.tmuxHarnessApp) dataset.app = ''
})()
