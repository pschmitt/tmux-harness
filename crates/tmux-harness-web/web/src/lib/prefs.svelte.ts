import { tick } from 'svelte'
import { phone, tablet } from './layout'
import { native } from './native.svelte'
import { textSizeOf } from './pinch'
import { usageStyles, type UsageStyle } from './usage'

/** How this browser shows the page. */
export const themes = ['slate', 'violet', 'moss', 'ember', 'termuxpp'] as const
export const themeNames = { slate: 'Slate', violet: 'Violet', moss: 'Moss', ember: 'Ember', termuxpp: 'TermuxPP' }
export const schemes = ['system', 'dark', 'light'] as const
export const promptBoxes = ['traditional', 'compact'] as const
export const promptBoxNames = { traditional: 'Traditional', compact: 'Compact' }
export type PromptBox = (typeof promptBoxes)[number]
export type Theme = (typeof themes)[number]
export type Scheme = (typeof schemes)[number]

const stored = <T extends string>(key: string, all: readonly T[], usual = all[0]!) => all.find((v) => v === localStorage.getItem(key)) ?? usual

class Prefs {
  theme = $state<Theme>(stored('theme', themes))
  scheme = $state<Scheme>(stored('scheme', schemes))
  /** Of the text of the page, in percent; terminals have their own. */
  textSize = $state(textSizeOf(Number(localStorage.getItem('text-size') ?? 100)))
  /** What the user chose for the sidebar, if they did. */
  sidebar = $state(localStorage.getItem('sidebar'))
  /** The sidebar folded to its icons; a narrow screen shows it whole. */
  get slim() { return this.sidebar ? this.sidebar === 'slim' : tablet.current }
  usage = $state<UsageStyle>(stored('usage', usageStyles, 'pace'))
  /** Numbers beside the bars. */
  usageNumbers = $state(localStorage.getItem('usage-numbers') !== 'off')
  /** Where the prompt has its buttons and settings: in a row inside of the box, or around it. */
  promptBox = $state<PromptBox>(stored('prompt-box', promptBoxes))
  /** The parts of the sidebar that are folded: states, `terminals`, `usage`. The terminals are at first; `folded` is from before that. */
  parts = $state.raw<string[]>((localStorage.getItem('parts') ?? `terminals ${localStorage.getItem('folded') ?? ''}`).split(' ').filter(Boolean))
  /** A message that is pulled to the right is quoted. Off unless chosen: it is in the way of the swipe between conversations. */
  swipeQuote = $state(localStorage.getItem('swipe-quote') === 'on')
  /** A swipe to the side in a conversation goes to the one before or after it. */
  swipeSides = $state(localStorage.getItem('swipe-sides') !== 'off')
  /** A swipe up from the prompt box shows the conversations. */
  swipeUp = $state(localStorage.getItem('swipe-up') !== 'off')
  /** Photos lose what they say of the place, the time and the camera before they are sent. */
  cleanPhotos = $state(localStorage.getItem('clean-photos') !== 'off')
  /** A new conversation is shown once it runs; else it starts in the background. Quick chats always do. */
  openNew = $state(localStorage.getItem('open-new') !== 'off')
  bell = $state(localStorage.getItem('bell') === 'on')
  /** Conversations are kept in this browser, to read without a network. */
  offline = $state(localStorage.getItem('offline') !== 'off')
}
export const prefs = new Prefs()

export const folded = () => prefs.slim && !phone.current

const barColors = { dark: '#1b2029', light: '#e6ebf3' }
const ownBars: Partial<Record<Theme, typeof barColors>> = { termuxpp: { dark: '#141118', light: '#fcf8ff' } }

/** Whatever way the theme writes it. */
native.accent = () => {
  const pen = document.createElement('canvas').getContext('2d')
  if (!pen) return
  pen.fillStyle = getComputedStyle(document.documentElement).accentColor
  pen.fillRect(0, 0, 1, 1)
  return `#${[...pen.getImageData(0, 0, 1, 1).data.slice(0, 3)].map((part) => part.toString(16).padStart(2, '0')).join('')}`
}

export function applyLook() {
  document.documentElement.dataset.theme = prefs.theme
  document.documentElement.dataset.scheme = prefs.scheme
  document.documentElement.style.setProperty('--text-size', String(prefs.textSize / 100))
  document.documentElement.toggleAttribute('data-slim', prefs.slim)
  // The system bars of an installed page follow the choice too
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name=theme-color]')) {
    const own = meta.media.includes('light') ? 'light' : 'dark'
    meta.content = (ownBars[prefs.theme] ?? barColors)[prefs.scheme === 'system' ? own : prefs.scheme]
  }
  native.look()
}
export function setTheme(theme: Theme) {
  prefs.theme = theme
  localStorage.setItem('theme', theme)
  applyLook()
}
export function setTextSize(percent: number) {
  prefs.textSize = textSizeOf(percent)
  localStorage.setItem('text-size', String(prefs.textSize))
  applyLook()
}
export function setUsage(style: UsageStyle, numbers: boolean) {
  prefs.usage = style
  prefs.usageNumbers = numbers
  localStorage.setItem('usage', style)
  localStorage.setItem('usage-numbers', numbers ? 'on' : 'off')
}
/** Folds a part of the sidebar, or unfolds it. */
export function fold(part: string) {
  prefs.parts = prefs.parts.includes(part) ? prefs.parts.filter((p) => p !== part) : [...prefs.parts, part]
  localStorage.setItem('parts', prefs.parts.join(' '))
}
export function setPromptBox(box: PromptBox) {
  prefs.promptBox = box
  localStorage.setItem('prompt-box', box)
}
/** What a finger does in a conversation, and where this browser keeps it. */
const swipes = { swipeSides: 'swipe-sides', swipeUp: 'swipe-up', swipeQuote: 'swipe-quote' } as const
export type SwipeName = keyof typeof swipes
export function setSwipe(name: SwipeName, on: boolean) {
  prefs[name] = on
  localStorage.setItem(swipes[name], on ? 'on' : 'off')
}
export function setCleanPhotos(on: boolean) {
  prefs.cleanPhotos = on
  localStorage.setItem('clean-photos', on ? 'on' : 'off')
}
export function setOpenNew(on: boolean) {
  prefs.openNew = on
  localStorage.setItem('open-new', on ? 'on' : 'off')
}
export function setScheme(scheme: Scheme) {
  prefs.scheme = scheme
  localStorage.setItem('scheme', scheme)
  applyLook()
}

/** `focus` moves the focus to the button that undoes it: the one pressed is gone. */
export async function setSlim(slim: boolean, focus = false) {
  prefs.sidebar = slim ? 'slim' : 'full'
  localStorage.setItem('sidebar', prefs.sidebar)
  applyLook()
  await tick()
  if (focus) document.querySelector<HTMLElement>('[data-fold]')?.focus()
}

const still = matchMedia('(prefers-reduced-motion: reduce)')
/** A duration, or none for those who asked for less motion. */
export const motion = (ms: number) => (still.matches ? 0 : ms)
