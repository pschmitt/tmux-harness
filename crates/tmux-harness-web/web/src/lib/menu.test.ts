import { expect, test, vi } from 'vitest'
import { dropdown, isAction, join, place, step, typeahead, type MenuItem } from './menu'
import type { Session } from './types'

// The stores the lists read look at the browser when they load
vi.hoisted(() => {
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => {} })
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => {} }))
  vi.stubGlobal('location', { hash: '#/', origin: 'http://here', pathname: '/' })
})
const { attachmentMenu, conversationMenu, messageMenu, panelMenu, selectionMenu } = await import('./menus')

const item = (label: string, more = {}): MenuItem => ({ label, run: () => {}, ...more })
const labels = (items: MenuItem[] = []) => items.map((i) => ('separator' in i ? '-' : isAction(i) ? i.label : `# ${i.heading}`))

test('groups are joined by a line, empty ones and left out items are not', () => {
  expect(labels(join([item('a'), false], [], false, [undefined], [item('b')]))).toEqual(['a', '-', 'b'])
})

test('opens at the point, flips at the far edges and stays inside', () => {
  const view = { width: 1000, height: 800 }
  expect(place(100, 100, 200, 300, view)).toEqual([100, 100])
  expect(place(950, 700, 200, 300, view)).toEqual([750, 400])
  expect(place(2, 2, 200, 300, view)).toEqual([8, 8])
  expect(place(100, 400, 200, 700, view)).toEqual([100, 8])
})

test('the list of a field stays off the field', () => {
  const view = { width: 1000, height: 800 }
  expect(dropdown(100, 140, 100, 200, 300, view)).toEqual({ left: 100, top: 140, room: 652 })
  // No room below: above it
  expect(dropdown(900, 640, 600, 200, 300, view)).toEqual({ left: 792, top: 300, room: 592 })
  // On neither side: where there is more, and it scrolls
  expect(dropdown(100, 540, 500, 200, 900, view)).toEqual({ left: 100, top: 8, room: 492 })
  expect(dropdown(100, 340, 300, 200, 900, view)).toEqual({ left: 100, top: 340, room: 452 })
})

test('the arrows skip lines and what is off, and go round', () => {
  const items = join([item('a'), item('b', { disabled: true })], [item('c')])
  expect([step(items, -1, 1), step(items, 0, 1), step(items, 3, 1), step(items, -1, -1), step(items, 0, -1)]).toEqual([0, 3, 0, 3, 3])
  expect(step([], -1, 1)).toBe(-1)
})

test('typing goes to the item that starts so, a letter again to the next', () => {
  const items = [item('Open'), item('Copy title'), item('Copy link'), item('Close')]
  expect(typeahead(items, -1, 'c')).toBe(1)
  expect(typeahead(items, 1, 'cc')).toBe(2)
  expect(typeahead(items, 1, 'copy l')).toBe(2)
  expect(typeahead(items, 0, 'x')).toBe(-1)
})

const session = (more: Partial<Session> = {}) =>
  ({ id: 'claude:1', agent: 'claude', windowId: '@3', windowName: 'app', cwd: '/w', host: '', ...more }) as Session

test('a conversation offers only what its agent can switch', () => {
  expect(labels(conversationMenu(session()))).toEqual([
    '# app', '-', 'Open', 'Open in new tab', 'Open terminal', '-', 'Pin', 'Rename', 'Manage', '-', 'Switch model', 'Switch effort', 'Permission mode', '-',
    'Copy title', 'Copy working directory', 'Copy link', '-', 'Close conversation',
  ])
  expect(labels(conversationMenu(session({ agent: 'opencode' })))).not.toContain('Permission mode')
  const gone = labels(conversationMenu(session({ agent: 'antigravity', windowId: undefined })))
  expect(gone).not.toContain('Switch model')
})

test('a pinned conversation can be unpinned', () => {
  expect(labels(conversationMenu(session({ pinned: true })))).toContain('Unpin')
})

test('a prompt is edited in a new chat only where its conversation is known', () => {
  const at = { target: { closest: () => null } as unknown as Element, selection: '', touch: false } as Parameters<typeof messageMenu>[1]
  const prompt = { kind: 'user' as const, id: 'u1', text: 'Go' }
  expect(labels(messageMenu(prompt, at, session()))).toContain('Edit in new chat')
  expect(labels(messageMenu(prompt, at))).not.toContain('Edit in new chat')
  expect(labels(messageMenu({ kind: 'assistant', id: 'a1', markdown: 'Done' }, at, session()))).not.toContain('Edit in new chat')
})

test('allow and deny are there with the command, only for a question that reads in full', () => {
  const dialog = { id: 'd', question: 'Proceed?', detail: ['touch x'], options: [{ key: '1', label: 'Yes', selected: true }, { key: '2', label: 'No', selected: false }] }
  const asked = conversationMenu(session({ state: 'waiting', dialog }))
  expect(labels(asked).slice(2, 5)).toEqual(['# Proceed?', 'Allow', 'Deny'])
  expect(asked).toContainEqual({ heading: 'Proceed?', detail: 'touch x' })
  expect(labels(conversationMenu(session({ state: 'waiting', dialog: { ...dialog, detail: ['rm …'] } })))).not.toContain('Allow')
  expect(labels(conversationMenu(session({ state: 'working', dialog })))).not.toContain('Allow')
})

test('ending a panel that runs is asked twice', () => {
  const panel = { paneId: '%1', title: 'tests', kind: 'log' as const, running: true, exitStatus: null }
  const how = { shown: false, toggle: () => {}, act: () => {} }
  const asks = (running: boolean) => panelMenu(panel, { ...how, running }).filter(isAction).map((a) => [a.label, a.confirm])
  expect(asks(true)).toEqual([['Open', undefined], ['Stop', 'Confirm stop'], ['Remove', 'Confirm stop and remove']])
  expect(asks(false)).toEqual([['Open', undefined], ['Remove', undefined]])
})

test('a failed upload can be tried again, and a terminal has a menu with a selection only', () => {
  const how = { retry: () => {}, remove: () => {} }
  expect(labels(attachmentMenu({ name: 'f', state: 'failed' }, how))).toEqual(['# f', '-', 'Retry', '-', 'Remove'])
  expect(labels(attachmentMenu({ name: 'f', state: 'done', path: '/p' }, how))).toEqual(['# f', '-', 'Copy path', '-', 'Remove'])
  expect(selectionMenu('', () => {})).toBeUndefined()
})
