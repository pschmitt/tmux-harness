import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { dial, dialled, hangUp, take } from './dial'

class Socket {
  static OPEN = 1
  static all: Socket[] = []
  readyState = 0
  constructor(readonly url: string) { Socket.all.push(this) }
  close() { this.readyState = 3 }
}
beforeEach(() => {
  Socket.all = []
  vi.stubGlobal('WebSocket', Socket)
  vi.stubGlobal('location', { origin: 'https://agents.example.org' })
})
afterEach(() => { hangUp(); vi.unstubAllGlobals() })

test('one is ready for one window, and is taken once', () => {
  dial('build/3')
  dial('build/3')
  expect(Socket.all.map((s) => s.url)).toEqual(['wss://agents.example.org/h/build/term/3/ws?cols=80&rows=24&wait=true'])
  expect(take('3')).toBeUndefined()
  expect(take('build/3')).toBe(Socket.all[0])
  expect(take('build/3')).toBeUndefined()
  // Whoever took it closes it
  hangUp()
  expect(Socket.all[0]!.readyState).toBe(0)
})

test('another window ends it, and one the server ended is made anew', () => {
  dial('1')
  dial('2')
  expect(Socket.all.map((s) => s.readyState)).toEqual([3, 0])
  Socket.all[1]!.readyState = 3
  expect(dialled('2')).toBe(false)
  expect(take('2')).toBeUndefined()
  dial('2')
  expect(Socket.all.length).toBe(3)
  expect(dialled('2')).toBe(true)
})
