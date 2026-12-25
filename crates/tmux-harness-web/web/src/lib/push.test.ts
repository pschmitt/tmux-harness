import { expect, test, vi } from 'vitest'

vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} })
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {} }))
const { encoded } = await import('./push.svelte')

test('writes a key as the gateway does', () => {
  expect(encoded(new Uint8Array([4, 251, 255, 191]).buffer)).toBe('BPv_vw')
  expect(encoded(null)).toBe('')
})
