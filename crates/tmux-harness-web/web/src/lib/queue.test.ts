import { expect, it } from 'vitest'
import { givenBack, idsFor, inOrder, Taken } from './queue'

const sent = (id: string, text: string, state = 'queued') => ({ id, text, state })
const list = (queue: string[], ours: ReturnType<typeof sent>[]) =>
  inOrder(queue, ours, (o, q) => o.text === q).map((p) => [p.text, !!p.out])

it('keeps the order of the queue, wherever a prompt was sent from', () => {
  expect(list(['settings', 'more', 'paste'], [sent('1', 'paste')])).toEqual([['settings', false], ['more', false], ['paste', true]])
})
it('shows what the queue does not name yet after it', () => {
  expect(list(['a'], [sent('1', 'b', 'sending'), sent('2', 'a')])).toEqual([['a', true], ['b', true]])
})
it('takes one that was not confirmed as arrived once the queue has it', () => {
  const unsure = { id: '1', text: 'look', state: 'unsure', note: 'lost', tried: true }
  expect(inOrder(['a', 'look'], [unsure], (o, q) => o.text === q)[1]).toEqual({ key: '1', text: 'look', out: { ...unsure, state: 'queued', note: undefined } })
  expect(inOrder([], [unsure], (o, q) => o.text === q)[0]!.out).toEqual(unsure)
  expect(list(['b'], [sent('1', 'b', 'waiting')])).toEqual([['b', false], ['b', true]])
})
it('takes each prompt once', () => {
  expect(list(['yes', 'yes'], [sent('1', 'yes')])).toEqual([['yes', true], ['yes', false]])
  expect(list(['yes'], [sent('1', 'yes'), sent('2', 'yes')])).toEqual([['yes', true], ['yes', true]])
})

it('leaves out what the conversation shows already, until the queue has caught up', () => {
  const taken = new Taken((a, b) => a === b)
  expect(taken.add('a', ['a', 'b'])).toBe(true)
  expect(taken.without(['a', 'b'])).toEqual(['b'])
  // News from before
  expect(taken.without(['a', 'b'], true)).toEqual(['b'])
  expect(taken.without(['b'], true)).toEqual(['b'])
  // The same words once more are another prompt
  expect(taken.without(['b', 'a'], true)).toEqual(['b', 'a'])
  expect(taken.add('c', ['b'])).toBe(false)
})
it('takes one of two that are the same', () => {
  const taken = new Taken((a, b) => a === b)
  taken.add('yes', ['yes', 'yes'])
  expect(taken.without(['yes', 'yes'], true)).toEqual(['yes'])
  expect(taken.without(['yes'], true)).toEqual(['yes'])
})

it('gives each prompt its id, also when one before it was taken up', () => {
  expect(idsFor(['b', 'a'], ['a', 'b', 'a'], ['1', null, '3'])).toEqual([undefined, '1'])
  expect(idsFor(['a', 'a'], ['a', 'b', 'a'], ['1', null, '3'])).toEqual(['1', '3'])
  expect(idsFor(['x'], [], [])).toEqual([undefined])
})

it('puts together what the agent gave back, ours as they were written', () => {
  const same = (o: { text: string }, prompt: string) => prompt.endsWith(o.text)
  const ours = [{ text: 'what is it', files: 1 }, { text: 'not that' }]
  expect(givenBack(['one', '[Image #2] what is it'], ours, same)).toEqual({ text: 'one\n\nwhat is it', from: [ours[0]], lost: 0 })
})
it('tells of images that only the terminal had', () => {
  expect(givenBack(['[Image #5] what colour is this'], [], () => false)).toEqual({ text: 'what colour is this', from: [], lost: 1 })
})
