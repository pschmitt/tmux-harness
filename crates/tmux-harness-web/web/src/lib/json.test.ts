import { expect, test } from 'vitest'
import { pretty, wrongLine } from './json'
import { USUAL } from './extrakeys'

test('a key takes one line, and nothing gets lost', () => {
  const config = { keys: [['ESC', { key: 'CTRL', hold: 'SHIFT' }, { key: '|', 'double-tap': '/', menu: ['~', { key: '-', default: true }] }], ['TAB', '']], swipe: {} }
  expect(pretty(config)).toBe(`{
  "keys": [
    [
      "ESC",
      {"key": "CTRL", "hold": "SHIFT"},
      {"key": "|", "double-tap": "/", "menu": ["~", {"key": "-", "default": true}]}
    ],
    ["TAB", ""]
  ],
  "swipe": {}
}`.replace(/\n {6}\{"key": "\|".*\n/, `
      {
        "key": "|",
        "double-tap": "/",
        "menu": ["~", {"key": "-", "default": true}]
      }
`))
  for (const value of [config, USUAL, [], null, 'a"b', 1.5]) expect(JSON.parse(pretty(value))).toEqual(value)
})

test('the line where it stops being JSON', () => {
  for (const good of ['[]', ' {"a": [1, -2.5e3, true, null, "\\u00e9\\n"]}\n', '"x"']) expect(wrongLine(good)).toBeUndefined()
  const bad: [string, number][] = [
    ['', 1], ['[[', 1], ['[\n"a"\n"b"]', 3], ['[\n"a",\n]', 3], ['{\n"a": 1,\n"b" 2}', 3], ['{"a": \n}', 2],
    ['{a: 1}', 1], ['[1]\n\nx', 3], ['["a\nb"]', 1], ["['a']", 1], ['[01]', 1],
  ]
  for (const [text, line] of bad) {
    expect(() => JSON.parse(text)).toThrow()
    expect([text, wrongLine(text)]).toEqual([text, line])
  }
})
