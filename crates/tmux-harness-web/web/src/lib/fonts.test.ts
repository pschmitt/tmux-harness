import { describe, expect, it, vi } from 'vitest'

const store = new Map<string, string>()
vi.stubGlobal('localStorage', { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) })
vi.stubGlobal('document', { documentElement: { style: { setProperty: () => {}, removeProperty: () => {} } } })
const { familyOf, fonts, lacksFont, panelSizeOf, setFont, setPanelSize } = await import('./fonts.svelte')

describe('fonts', () => {
  it('stay as they are in the styles unless another one is chosen', () => {
    expect(familyOf('chat', 'sans')).toBeUndefined()
    expect(familyOf('panels', 'mono')).toBeUndefined()
    expect(familyOf('chat', 'mono')).toBe('var(--mono)')
    // Not --sans, which is what conversations have now
    expect(familyOf('panels', 'sans')).toBe('var(--plain)')
    expect(familyOf('panels', 'own')).toBe("'Own panels', var(--mono)")
  })
  it('need a file to be one\'s own', () => {
    setFont('chat', 'own')
    expect(fonts.chat).toBe('sans')
    setFont('chat', 'serif')
    expect(fonts.chat).toBe('serif')
  })
  it('are asked for until their file came, and again for another one', () => {
    expect(lacksFont('chat', 'own', 'a')).toBe(true)
    store.set('app-font:chat', 'a')
    expect([lacksFont('chat', 'own', 'a'), lacksFont('chat', 'own', 'b'), lacksFont('chat', 'serif')]).toEqual([false, true, false])
  })
  it('have a size in panels, or go with the page', () => {
    expect([panelSizeOf(3), panelSizeOf(40), panelSizeOf(12.3), panelSizeOf(null), panelSizeOf('x')]).toEqual([6, 28, 12.5, undefined, undefined])
    setPanelSize(14)
    expect([fonts.panelSize, store.get('panel-size')]).toEqual([14, '14'])
    setPanelSize(undefined)
    expect([fonts.panelSize, store.has('panel-size')]).toEqual([undefined, false])
  })
})
