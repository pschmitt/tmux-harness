import { tick } from 'svelte'
import { MediaQuery } from 'svelte/reactivity'

/** How this browser shows the page. */
export const themes = ['slate', 'violet', 'moss', 'ember'] as const
export const schemes = ['system', 'dark', 'light'] as const
export type Theme = (typeof themes)[number]
export type Scheme = (typeof schemes)[number]

const stored = <T extends string>(key: string, all: readonly T[]) => all.find((v) => v === localStorage.getItem(key)) ?? all[0]!

class Prefs {
  theme = $state<Theme>(stored('theme', themes))
  scheme = $state<Scheme>(stored('scheme', schemes))
  /** The sidebar folded to its icons; a narrow screen shows it whole. */
  slim = $state(localStorage.getItem('sidebar') === 'slim')
  bell = $state(localStorage.getItem('bell') === 'on')
}
export const prefs = new Prefs()

const wide = new MediaQuery('min-width: 50.0625rem')
export const folded = () => prefs.slim && wide.current

const barColors = { dark: '#1b2029', light: '#e6ebf3' }

export function applyLook() {
  document.documentElement.dataset.theme = prefs.theme
  document.documentElement.dataset.scheme = prefs.scheme
  document.documentElement.toggleAttribute('data-slim', prefs.slim)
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

/** `focus` moves the focus to the button that undoes it: the one pressed is gone. */
export async function setSlim(slim: boolean, focus = false) {
  prefs.slim = slim
  localStorage.setItem('sidebar', slim ? 'slim' : 'full')
  applyLook()
  await tick()
  if (focus) document.querySelector<HTMLElement>('[data-fold]')?.focus()
}

const still = matchMedia('(prefers-reduced-motion: reduce)')
/** A duration, or none for those who asked for less motion. */
export const motion = (ms: number) => (still.matches ? 0 : ms)
