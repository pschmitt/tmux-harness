// What an app around the page has in its own settings for it. Where the page has the same setting, the last change of
// either counts: a wish is only carried out when it is another one than before. For the rest there is only the app's.

import { native } from './native.svelte'
import { type PromptBox, promptBoxes, setCleanPhotos, setPromptBox, setSwipe, setTextSize, setTheme, type Theme, themes } from './prefs.svelte'

interface Wishes {
  theme?: Theme
  textSize?: number
  promptBox?: PromptBox
  cleanPhotos?: boolean
  swipeSides?: boolean
  font?: 'sans' | 'serif' | 'mono'
  /** `#rrggbb`, or null for the theme's. */
  accent?: string | null
  bubble?: string | null
  bubbleText?: string | null
}

const KEPT = 'wishes'
const HEX = /^#[0-9a-f]{6}$/
const fonts = { serif: "'Noto Serif', Georgia, 'Nerd Symbols', serif", mono: 'var(--mono)' }

/** Black or white, whichever is easier to read on it. */
export function on(color: string) {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const part = parseInt(color.slice(i, i + 2), 16) / 255
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4
  }) as [number, number, number]
  return 0.2126 * r + 0.7152 * g + 0.0722 * b > 0.179 ? '#000000' : '#ffffff'
}

/** The styles of the page that they change; undefined: as it is without them. */
export function stylesOf(wishes: Wishes): Record<string, string | undefined> {
  const hex = (color?: string | null) => (color && HEX.test(color) ? color : undefined)
  const accent = hex(wishes.accent)
  const bubble = hex(wishes.bubble)
  return {
    '--link': accent,
    '--on-link': accent && on(accent),
    '--bubble': bubble,
    '--bubble-edge': bubble,
    '--bubble-text': hex(wishes.bubbleText) ?? (bubble && on(bubble)),
    '--sans': wishes.font && wishes.font !== 'sans' ? fonts[wishes.font] : undefined,
  }
}

function dress(wishes: Wishes) {
  for (const [name, value] of Object.entries(stylesOf(wishes))) {
    if (value) document.documentElement.style.setProperty(name, value)
    else document.documentElement.style.removeProperty(name)
  }
}

function kept(): Wishes {
  try {
    return JSON.parse(localStorage.getItem(KEPT) ?? '{}')
  } catch {
    return {}
  }
}

export function carryOut(wishes: Wishes) {
  const before = kept()
  const other = (key: keyof Wishes) => wishes[key] !== undefined && wishes[key] !== before[key]
  localStorage.setItem(KEPT, JSON.stringify(wishes))
  if (other('theme') && themes.includes(wishes.theme!)) setTheme(wishes.theme!)
  if (other('textSize')) setTextSize(Number(wishes.textSize))
  if (other('promptBox') && promptBoxes.includes(wishes.promptBox!)) setPromptBox(wishes.promptBox!)
  if (other('cleanPhotos')) setCleanPhotos(!!wishes.cleanPhotos)
  if (other('swipeSides')) setSwipe('swipeSides', !!wishes.swipeSides)
  dress(wishes)
  native.look()
}

/** As the app wanted it last, until it says so again. */
export function dressAgain() {
  if (!native.on) return
  native.wishes = carryOut
  dress(kept())
}
