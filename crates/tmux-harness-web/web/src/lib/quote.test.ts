import { expect, test } from 'vitest'
import { quoted, withQuote } from './quote'

test('every line is quoted, without the empty ones around it', () => {
  expect(quoted('\n One\nTwo  \n\n\n\nThree\n\n')).toBe('>  One\n> Two\n>\n> Three')
  expect(quoted(' \n ')).toBe('')
})

test('it goes below what is written, with room for the answer', () => {
  expect(withQuote('', 'One')).toBe('> One\n\n')
  expect(withQuote('Yes.\n', 'One')).toBe('Yes.\n\n> One\n\n')
  expect(withQuote('Yes.', '\n')).toBe('Yes.')
})
