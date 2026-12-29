/** Whether this browser can read a compressed stream (Safari since 16.4). */
export const inflates = (() => {
  try {
    return !!new DecompressionStream('deflate-raw')
  } catch {
    return false
  }
})()

/**
 * Reads the binary messages of a WebSocket that was asked for with `deflate=1`:
 * together they are one raw deflate stream, with a line per frame. Returns what
 * takes the next message; `onBroken` is called once, when the stream cannot be read.
 */
export function inflater(onLine: (line: string) => void, onBroken: () => void): (data: ArrayBuffer) => void {
  const stream = new DecompressionStream('deflate-raw')
  const writer = stream.writable.getWriter()
  let broken = false
  const fail = () => {
    if (!broken) onBroken()
    broken = true
  }
  void (async () => {
    const reader = stream.readable.getReader()
    const decoder = new TextDecoder()
    let rest = ''
    for (;;) {
      const { value, done } = await reader.read()
      if (done) return
      const lines = (rest + decoder.decode(value, { stream: true })).split('\n')
      rest = lines.pop()!
      lines.forEach(onLine)
    }
  })().catch(fail)
  return (data) => void writer.write(new Uint8Array(data)).catch(fail)
}
