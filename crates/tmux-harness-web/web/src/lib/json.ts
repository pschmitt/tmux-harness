/** JSON to read and edit: what fits on a line stays on it, so a key takes one. */
export function pretty(value: unknown, width = 76, indent = ''): string {
  const isList = Array.isArray(value)
  if (typeof value !== 'object' || value === null) return JSON.stringify(value) ?? 'null'
  const flat = (v: unknown): string => {
    if (Array.isArray(v)) return `[${v.map(flat).join(', ')}]`
    if (typeof v !== 'object' || v === null) return JSON.stringify(v) ?? 'null'
    return `{${Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}: ${flat(x)}`).join(', ')}}`
  }
  const line = flat(value)
  if (line.length + indent.length <= width) return line
  const deeper = indent + '  '
  const parts = isList
    ? value.map((v) => pretty(v, width, deeper))
    : Object.entries(value).map(([k, v]) => `${JSON.stringify(k)}: ${pretty(v, width, deeper)}`)
  const [open, close] = isList ? '[]' : '{}'
  return `${open}\n${parts.map((part) => deeper + part).join(',\n')}\n${indent}${close}`
}

const TOKEN = /([{}[\],:])|"(?:[^"\\\u0000-\u001f]|\\(?:["\\/bfnrt]|u[\da-fA-F]{4}))*"|-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null/y

/** The line, from 1, where the text stops being JSON. Browsers tell it each in their own way, or not at all. */
export function wrongLine(text: string): number | undefined {
  let at = 0
  const skip = () => {
    while (/[ \t\r\n]/.test(text[at] ?? '')) at++
  }
  function next(): string {
    skip()
    TOKEN.lastIndex = at
    const token = TOKEN.exec(text)?.[0]
    if (token === undefined) throw new SyntaxError()
    return token
  }
  function take(...wanted: string[]): string {
    const token = next()
    if (wanted.length && !wanted.includes(token)) throw new SyntaxError()
    at += token.length
    return token
  }
  function value() {
    const token = next()
    if (/^[}\],:]/.test(token)) throw new SyntaxError()
    take()
    if (token !== '[' && token !== '{') return
    const close = token === '[' ? ']' : '}'
    if (next() === close) return void take()
    do {
      if (token === '{') {
        if (!next().startsWith('"')) throw new SyntaxError()
        take()
        take(':')
      }
      value()
    } while (take(',', close) === ',')
  }
  try {
    value()
    skip()
    if (at === text.length) return undefined
  } catch {
    // `at` is where it went wrong
  }
  return text.slice(0, at).split('\n').length
}
