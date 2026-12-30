// The fonts of conversations and of panels: one of the page's, or a file of the user's own. That stays in this
// browser, in a cache next to the page.

import { native } from './native.svelte'
import { toast } from './toasts.svelte'

export const fontKinds = ['sans', 'serif', 'mono', 'own'] as const
export type FontKind = (typeof fontKinds)[number]
export type FontUse = 'chat' | 'panels'
export const fontNames = { sans: 'Sans serif', serif: 'Serif', mono: 'Monospace', own: 'Your own' }

/** Of the text in panels, in pixels. */
export const SMALLEST_PANEL = 6
export const LARGEST_PANEL = 28
/** A font for all of Unicode is about as large. */
const LARGEST_FILE = 24 * 1024 * 1024
const CACHE = 'fonts'
const place = (use: FontUse) => `/own-font/${use}`
const family = (use: FontUse) => `Own ${use}`
const isKind = (kind: unknown): kind is FontKind => fontKinds.includes(kind as FontKind)
const usual = { chat: 'sans', panels: 'mono' } as const

export const panelSizeOf = (size: unknown) => {
  const px = Number(size)
  return px ? Math.round(Math.max(SMALLEST_PANEL, Math.min(LARGEST_PANEL, px)) * 2) / 2 : undefined
}

function kindOf(use: FontUse): FontKind {
  const kind = localStorage.getItem(`font:${use}`)
  return isKind(kind) ? kind : usual[use]
}

class Fonts {
  chat = $state<FontKind>(kindOf('chat'))
  panels = $state<FontKind>(kindOf('panels'))
  /** What the files are called. */
  names = $state({ chat: localStorage.getItem('own-font:chat') ?? '', panels: localStorage.getItem('own-font:panels') ?? '' })
  /** Undefined: goes with the size of the page's text. */
  panelSize = $state(panelSizeOf(localStorage.getItem('panel-size')))
}
export const fonts = new Fonts()

/** The value of `--sans` or `--panel-font`; undefined: as in app.css. */
export const familyOf = (use: FontUse, kind: FontKind) =>
  kind === usual[use] ? undefined : kind === 'own' ? `'${family(use)}', var(--${usual[use] === 'sans' ? 'plain' : 'mono'})` : `var(--${kind === 'sans' ? 'plain' : kind})`

function put(name: string, value: string | undefined) {
  if (value) document.documentElement.style.setProperty(name, value)
  else document.documentElement.style.removeProperty(name)
}
export function dressFonts() {
  put('--sans', familyOf('chat', fonts.chat))
  put('--panel-font', familyOf('panels', fonts.panels))
  put('--panel-size', fonts.panelSize ? `${fonts.panelSize}px` : undefined)
}

export function setFont(use: FontUse, kind: FontKind) {
  // Without a file there is nothing to show
  if (kind === 'own' && !fonts.names[use]) return
  fonts[use] = kind
  localStorage.setItem(`font:${use}`, kind)
  dressFonts()
}
export function setPanelSize(size: unknown) {
  fonts.panelSize = panelSizeOf(size)
  if (fonts.panelSize) localStorage.setItem('panel-size', String(fonts.panelSize))
  else localStorage.removeItem('panel-size')
  dressFonts()
}

/** Throws when it is no font. */
async function load(use: FontUse, bytes: ArrayBuffer) {
  const face = await new FontFace(family(use), bytes).load()
  for (const old of [...document.fonts]) if (old.family.replaceAll('"', '') === family(use)) document.fonts.delete(old)
  document.fonts.add(face)
}

/** Takes a file as the font from now on. */
export async function ownFont(use: FontUse, name: string, bytes: ArrayBuffer): Promise<boolean> {
  try {
    if (bytes.byteLength > LARGEST_FILE) throw new Error('it is larger than 24 MB')
    await load(use, bytes.slice(0)).catch(() => { throw new Error('it is not a font that a browser can read') })
    await (await caches.open(CACHE)).put(place(use), new Response(bytes))
  } catch (error) {
    toast(`${name} is not used: ${error instanceof Error ? error.message : error}`)
    return false
  }
  fonts.names[use] = name
  localStorage.setItem(`own-font:${use}`, name)
  setFont(use, 'own')
  return true
}

/** At the start of the page. */
export async function startFonts() {
  dressFonts()
  for (const use of ['chat', 'panels'] as const) {
    if (fonts[use] !== 'own') continue
    try {
      const kept = await (await caches.open(CACHE)).match(place(use))
      if (!kept) throw new Error('gone')
      await load(use, await kept.arrayBuffer())
    } catch {
      // The browser threw it away. The app has it still, and is asked for it again
      fonts.names[use] = ''
      localStorage.removeItem(`own-font:${use}`)
      localStorage.removeItem(`app-font:${use}`)
      setFont(use, usual[use])
    }
  }
}

/** The app was asked for a file, but the page was gone before it came, or the browser threw it away since. */
export const lacksFont = (use: FontUse, kind: unknown, tag = '') => kind === 'own' && localStorage.getItem(`app-font:${use}`) !== tag

const wanted = { chat: 0, panels: 0 }
/** What an app around the page wants; `tag` is another one for another file. */
export async function wantFont(use: FontUse, kind: unknown, tag = '') {
  if (!isKind(kind)) return
  const key = `app-font:${use}`
  const turn = ++wanted[use]
  if (kind !== 'own') {
    localStorage.removeItem(key)
    return setFont(use, kind)
  }
  if (localStorage.getItem(key) === tag && fonts.names[use]) return setFont(use, 'own')
  const file = await native.font(use)
  // It wants another one by now
  if (turn !== wanted[use]) return
  if (file) await ownFont(use, file.name, file.bytes)
  else setFont(use, usual[use])
  localStorage.setItem(key, tag)
}
