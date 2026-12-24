import { expect, it } from 'vitest'
import { inOrder } from './queue'

const sent = (id: string, text: string, state = 'queued') => ({ id, text, state })
const list = (queue: string[], ours: ReturnType<typeof sent>[]) =>
  inOrder(queue, ours, (o, q) => o.text === q).map((p) => [p.text, !!p.out])

it('keeps the order of the queue, wherever a prompt was sent from', () => {
  expect(list(['settings', 'more', 'paste'], [sent('1', 'paste')])).toEqual([['settings', false], ['more', false], ['paste', true]])
})
it('shows what the queue does not name yet after it', () => {
  expect(list(['a'], [sent('1', 'b', 'sending'), sent('2', 'a')])).toEqual([['a', true], ['b', true]])
})
it('takes each prompt once', () => {
  expect(list(['yes', 'yes'], [sent('1', 'yes')])).toEqual([['yes', true], ['yes', false]])
  expect(list(['yes'], [sent('1', 'yes'), sent('2', 'yes')])).toEqual([['yes', true], ['yes', true]])
})
