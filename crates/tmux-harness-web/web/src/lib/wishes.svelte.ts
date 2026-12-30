// What an app around the page has in its own settings for it. Where the page has the same setting, the last change of
// either counts: a wish is only carried out when it is another one than before. For the rest there is only the app's.

import { type FontKind, lacksFont, setPanelSize, wantFont } from './fonts.svelte'
import { native } from './native.svelte'
import { isSideAction, type SideAction } from './sides'
import { latestPlaces, type LatestPlace, oneOf, type PanelPlace, panelPlaces, prefs, type PromptBox, promptBoxes, promptPlaces, type PromptPlace, setAgents, setAnswersFromStart, setCleanPhotos, setLatestButton, setPanelPlace, setPromptBox, setPromptButton, setSide, setTextSize, setTheme, type Theme, themes } from './prefs.svelte'

interface Wishes {
  theme?: Theme
  textSize?: number
  promptBox?: PromptBox
  cleanPhotos?: boolean
  /** Of apps from before `swipeLeft` and `swipeRight`: both on or off. */
  swipeSides?: boolean
  swipeLeft?: SideAction
  swipeRight?: SideAction
  answersFromStart?: boolean
  latestButton?: LatestPlace
  promptButton?: PromptPlace
  panelPlace?: PanelPlace
  /** What the app makes of the hosts' agents (`lib/agents.ts`). */
  agents?: unknown[]
  /** Of conversations and of panels; `own`: a file that the app is asked for, another one with another tag. */
  font?: FontKind
  fontTag?: string
  panelFont?: FontKind
  panelFontTag?: string
  /** In pixels; null: the page's own. */
  panelSize?: number | null
  /** `#rrggbb`, or null for the theme's. */
  accent?: string | null
  bubble?: string | null
  bubbleText?: string | null
}

const KEPT = 'wishes'
const HEX = /^#[0-9a-f]{6}$/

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
  const other = (key: keyof Wishes) => wishes[key] !== undefined && JSON.stringify(wishes[key]) !== JSON.stringify(before[key])
  localStorage.setItem(KEPT, JSON.stringify(wishes))
  if (other('theme') && themes.includes(wishes.theme!)) setTheme(wishes.theme!)
  if (other('textSize')) setTextSize(Number(wishes.textSize))
  if (other('promptBox') && promptBoxes.includes(wishes.promptBox!)) setPromptBox(wishes.promptBox!)
  if (other('cleanPhotos')) setCleanPhotos(!!wishes.cleanPhotos)
  if (wishes.swipeLeft === undefined && other('swipeSides')) {
    setSide('left', wishes.swipeSides ? 'next' : 'off')
    setSide('right', wishes.swipeSides ? 'previous' : 'off')
  }
  if (other('swipeLeft') && isSideAction(wishes.swipeLeft)) setSide('left', wishes.swipeLeft)
  if (other('swipeRight') && isSideAction(wishes.swipeRight)) setSide('right', wishes.swipeRight)
  if (other('answersFromStart')) setAnswersFromStart(!!wishes.answersFromStart)
  if (other('latestButton')) setLatestButton(oneOf(latestPlaces, wishes.latestButton, prefs.latestButton))
  if (other('promptButton')) setPromptButton(oneOf(promptPlaces, wishes.promptButton, prefs.promptButton))
  if (other('panelPlace')) setPanelPlace(oneOf(panelPlaces, wishes.panelPlace, prefs.panelPlace))
  if (other('agents')) setAgents(wishes.agents)
  // Before the page had this setting itself, the wish alone counted
  if (other('font') || other('fontTag') || lacksFont('chat', wishes.font, wishes.fontTag) || (wishes.font && !localStorage.getItem('font:chat'))) void wantFont('chat', wishes.font, wishes.fontTag)
  if (other('panelFont') || other('panelFontTag') || lacksFont('panels', wishes.panelFont, wishes.panelFontTag)) void wantFont('panels', wishes.panelFont, wishes.panelFontTag)
  if (other('panelSize')) setPanelSize(wishes.panelSize)
  dress(wishes)
  native.look()
}

/** As the app wanted it last, until it says so again. */
export function dressAgain() {
  if (!native.on) return
  native.wishes = carryOut
  dress(kept())
}
