import { expect, test } from 'vitest'
import { passed, placeAt, quoted, withQuote } from './quote'

test('every line is quoted, without the empty ones around it', () => {
  expect(quoted('\n One\nTwo  \n\n\n\nThree\n\n')).toBe('>  One\n> Two\n>\n> Three')
  expect(quoted(' \n ')).toBe('')
})

test('it goes below what is written, with room for the answer', () => {
  expect(withQuote('', 'One')).toBe('> One\n\n')
  expect(withQuote('Yes.\n', 'One')).toBe('Yes.\n\n> One\n\n')
  expect(withQuote('Yes.', '\n')).toBe('Yes.')
})

const line = (top: number) => ({ top, bottom: top + 20 })
const room = { top: 100, end: 600 }

test('a mouse finds the button below the text, or above where there is no room', () => {
  expect(placeAt(line(300), line(340), room, 40, false)).toBe(368)
  expect(placeAt(line(500), line(540), room, 40, false)).toBe(452)
  expect(placeAt(line(110), line(560), room, 40, false)).toBe(108)
  expect(placeAt(line(20), line(60), room, 40, false)).toBeUndefined()
})

test('a finger finds it below the handles, and past the menu of the system', () => {
  expect(placeAt(line(300), line(340), room, 44, true)).toBe(398)
  // No room below: above the menu, which is above the text
  expect(placeAt(line(500), line(540), room, 44, true)).toBe(384)
  // The text starts above the window: the menu comes below it
  expect(placeAt(line(-40), line(200), room, 44, true)).toBe(322)
  // Text as high as the page
  expect(placeAt(line(110), line(560), room, 44, true)).toBe(548)
  expect(placeAt(line(20), line(60), room, 44, true)).toBeUndefined()
  expect(placeAt(line(610), line(650), room, 44, true)).toBeUndefined()
})

test('shared text is a quote, a link is not', () => {
  const ours = 'https://agents.example.org'
  expect(passed('Two\nlines', ours)).toEqual({ text: 'Two\nlines', quote: true })
  expect(passed('A page\nhttps://example.org/x', ours)).toEqual({ text: 'A page\nhttps://example.org/x', quote: false })
  expect(passed('"It says "no" here"\n https://agents.example.org/#:~:text=It', ours)).toEqual({ text: 'It says "no" here', quote: true })
  expect(passed('"Theirs" https://example.org/#:~:text=Theirs', ours).quote).toBe(false)
  expect(passed('', ours).quote).toBe(false)
})
