/** How this browser shows the page. */
export const themes = ['slate', 'violet', 'moss', 'ember'] as const
export const schemes = ['system', 'dark', 'light'] as const
export type Theme = (typeof themes)[number]
export type Scheme = (typeof schemes)[number]

const stored = <T extends string>(key: string, all: readonly T[]) => all.find((v) => v === localStorage.getItem(key)) ?? all[0]!

class Prefs {
  theme = $state<Theme>(stored('theme', themes))
  scheme = $state<Scheme>(stored('scheme', schemes))
  bell = $state(localStorage.getItem('bell') === 'on')
}
export const prefs = new Prefs()

const barColors = { dark: '#1b2029', light: '#e6ebf3' }

export function applyLook() {
  document.documentElement.dataset.theme = prefs.theme
  document.documentElement.dataset.scheme = prefs.scheme
  // The system bars of an installed page follow the choice too
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name=theme-color]')) {
    const own = meta.media.includes('light') ? 'light' : 'dark'
    meta.content = barColors[prefs.scheme === 'system' ? own : prefs.scheme]
  }
}
export function setTheme(theme: Theme) {
  prefs.theme = theme
  localStorage.setItem('theme', theme)
  applyLook()
}
export function setScheme(scheme: Scheme) {
  prefs.scheme = scheme
  localStorage.setItem('scheme', scheme)
  applyLook()
}

const still = matchMedia('(prefers-reduced-motion: reduce)')
/** A duration, or none for those who asked for less motion. */
export const motion = (ms: number) => (still.matches ? 0 : ms)
