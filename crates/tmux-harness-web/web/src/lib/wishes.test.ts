import { beforeEach, describe, expect, it, vi } from 'vitest'

const store = new Map<string, string>()
const styles = new Map<string, string>()
vi.stubGlobal('localStorage', { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) })
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {} }))
vi.stubGlobal('document', {
  documentElement: {
    dataset: {}, toggleAttribute: () => {},
    style: { setProperty: (k: string, v: string) => void styles.set(k, v), removeProperty: (k: string) => void styles.delete(k) },
  },
  querySelectorAll: () => [],
})
const { carryOut, on, stylesOf } = await import('./wishes.svelte')
const { prefs, setAgents, setTextSize } = await import('./prefs.svelte')

beforeEach(() => { store.clear(); styles.clear() })

describe("an app's wishes for the page", () => {
  it('count until something is changed in the page, and again when they change', () => {
    carryOut({ textSize: 120, promptBox: 'compact', cleanPhotos: false, swipeSides: false })
    expect([prefs.textSize, prefs.promptBox, prefs.cleanPhotos, prefs.swipeLeft, prefs.swipeRight]).toEqual([120, 'compact', false, 'off', 'off'])
    setTextSize(90)
    carryOut({ textSize: 120, promptBox: 'compact', cleanPhotos: false })
    expect(prefs.textSize).toBe(90)
    carryOut({ textSize: 125, promptBox: 'compact', cleanPhotos: false })
    expect(prefs.textSize).toBe(125)
  })
  it('say what swipes do and where the buttons are, as far as the page knows it', () => {
    carryOut({ swipeSides: true, swipeLeft: 'list', swipeRight: 'fly' as 'off', latestButton: 'center', promptButton: 'top', answersFromStart: true })
    expect([prefs.swipeLeft, prefs.swipeRight, prefs.latestButton, prefs.promptButton, prefs.answersFromStart]).toEqual(['list', 'off', 'center', 'top', true])
  })
  it('name the agents of new conversations', () => {
    const agents = [{ id: 'claude', label: 'Mine' }, { id: 'codex', enabled: false }]
    carryOut({ agents })
    expect(prefs.agents).toEqual(agents)
    setAgents([])
    carryOut({ agents: structuredClone(agents) })
    expect(prefs.agents).toEqual([])
    carryOut({})
    carryOut({ agents: [] })
    expect(prefs.agents).toEqual([])
  })
  it('give the page colours and a font, and take them back', () => {
    carryOut({ accent: '#ffcc00', bubble: '#101010', font: 'mono' })
    expect(Object.fromEntries(styles)).toMatchObject({
      '--link': '#ffcc00', '--on-link': '#000000', '--bubble': '#101010', '--bubble-text': '#ffffff', '--sans': 'var(--mono)',
    })
    carryOut({ accent: null, bubble: null, font: 'sans' })
    expect([...styles.keys()]).toEqual(['--text-size'].filter((k) => styles.has(k)))
  })
  it('are nothing but colours', () => {
    expect(stylesOf({ accent: 'red; background: url(x)', bubble: '#12345' })).toEqual({})
    expect(on('#808080')).toBe('#000000')
  })
})
