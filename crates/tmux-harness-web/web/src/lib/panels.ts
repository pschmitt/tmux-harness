// The pure side of the agents' panels: colours and frames of a log's stream,
// unified diffs, and how far a progress panel is.

import type { Panel, PanelProgress } from './types'

/** Text of one look. Colours 0 to 15 are the palette's, others come as `#rrggbb`. */
export interface Span {
  text: string
  fg?: number | string
  bg?: number | string
  style: number
}

export const BOLD = 1
export const DIM = 2
export const ITALIC = 4
export const UNDERLINE = 8
export const INVERSE = 16
export const STRIKE = 32

const hex = (r: number, g: number, b: number) =>
  `#${[r, g, b].map((n) => Math.max(0, Math.min(255, n || 0)).toString(16).padStart(2, '0')).join('')}`

/** A colour of the 256: the palette below 16, then a cube and greys. */
function indexed(n: number): number | string | undefined {
  if (!(n >= 0 && n < 256)) return undefined
  if (n < 16) return n
  if (n >= 232) return hex(8 + (n - 232) * 10, 8 + (n - 232) * 10, 8 + (n - 232) * 10)
  const step = (v: number) => (v ? 55 + v * 40 : 0)
  const c = n - 16
  return hex(step(Math.floor(c / 36)), step(Math.floor(c / 6) % 6), step(c % 6))
}

type Look = Omit<Span, 'text'>

function sgr(look: Look, parameters: string): Look {
  let { fg, bg, style } = look
  const groups = parameters.split(';').map((g) => g.split(':').map((n) => (n === '' ? 0 : Number(n))))
  for (let i = 0; i < groups.length; i++) {
    const group = groups[i]!
    const n = group[0]!
    if (n === 38 || n === 48 || n === 58) {
      let colour: number | string | undefined
      // `38:5:n` and `38:2::r:g:b` come in one group, `38;5;n` in several
      if (group.length > 1) {
        if (group[1] === 5) colour = indexed(group[2]!)
        else if (group[1] === 2) colour = hex(...(group.slice(-3) as [number, number, number]))
      } else if (groups[i + 1]?.[0] === 5) {
        colour = indexed(groups[i + 2]?.[0] ?? -1)
        i += 2
      } else if (groups[i + 1]?.[0] === 2) {
        colour = hex(groups[i + 2]?.[0] ?? 0, groups[i + 3]?.[0] ?? 0, groups[i + 4]?.[0] ?? 0)
        i += 4
      }
      if (n === 38) fg = colour
      else if (n === 48) bg = colour
    } else if (n === 0) [fg, bg, style] = [undefined, undefined, 0]
    else if (n === 1) style |= BOLD
    else if (n === 2) style |= DIM
    else if (n === 3) style |= ITALIC
    else if (n === 4) style = group[1] === 0 ? style & ~UNDERLINE : style | UNDERLINE
    else if (n === 7) style |= INVERSE
    else if (n === 9) style |= STRIKE
    else if (n === 22) style &= ~(BOLD | DIM)
    else if (n === 23) style &= ~ITALIC
    else if (n === 24) style &= ~UNDERLINE
    else if (n === 27) style &= ~INVERSE
    else if (n === 29) style &= ~STRIKE
    else if (n >= 30 && n <= 37) fg = n - 30
    else if (n === 39) fg = undefined
    else if (n >= 40 && n <= 47) bg = n - 40
    else if (n === 49) bg = undefined
    else if (n >= 90 && n <= 97) fg = n - 82
    else if (n >= 100 && n <= 107) bg = n - 92
  }
  return { fg, bg, style }
}

// CSI, OSC (tmux keeps hyperlinks), other escapes, then stray control bytes
const ESCAPE = /\x1b\[([0-?]*)[ -/]*([@-~])|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[ -/]*[0-~]?|[\x00-\x08\x0a-\x1f\x7f]/g

/** One captured line. tmux opens each with the colours it has. */
export function parseAnsi(line: string): Span[] {
  const spans: Span[] = []
  let look: Look = { style: 0 }
  let from = 0
  const put = (to: number) => {
    if (to <= from) return
    const text = line.slice(from, to)
    const last = spans.at(-1)
    if (last && last.fg === look.fg && last.bg === look.bg && last.style === look.style) last.text += text
    else spans.push({ text, ...look })
  }
  for (const match of line.matchAll(ESCAPE)) {
    put(match.index)
    from = match.index + match[0].length
    if (match[2] === 'm' && !/^[<=>?]/.test(match[1]!)) look = sgr(look, match[1]!)
  }
  put(line.length)
  return spans
}

export type Frame =
  | { type: 'snapshot'; lines: string[]; running: boolean; exitStatus: number | null }
  | { type: 'update'; count: number; changes: [number, string][] }
  | { type: 'status'; running: boolean; exitStatus: number | null }

/** What to do to the lines on screen: take `drop` off the top, then write `changed`, then cut to `length`. */
export interface Patch { drop: number; changed: number[]; length: number }

/** How many lines went off the top, when a new snapshot goes on where the old one was. */
function dropped(old: string[], next: string[]): number {
  if (!next.length) return 0
  const probe = Math.min(8, next.length)
  for (let k = old.indexOf(next[0]!); k >= 0; k = old.indexOf(next[0]!, k + 1)) {
    let same = 0
    while (same < probe && k + same < old.length && old[k + same] === next[same]) same++
    if (same === probe || k + same === old.length) return k
  }
  return 0
}

/** The lines of a log as the stream tells them. */
export class LogBuffer {
  lines: string[] = []
  running = true
  exitStatus: number | null = null

  apply(frame: Frame): Patch | undefined {
    if (frame.type === 'status' || frame.type === 'snapshot') {
      this.running = frame.running
      this.exitStatus = frame.exitStatus
    }
    if (frame.type === 'snapshot') {
      const drop = dropped(this.lines, frame.lines)
      const changed: number[] = []
      frame.lines.forEach((line, i) => { if (this.lines[i + drop] !== line) changed.push(i) })
      this.lines = frame.lines.slice()
      return { drop, changed, length: this.lines.length }
    }
    if (frame.type !== 'update') return
    const changed: number[] = []
    for (let i = this.lines.length; i < frame.count; i++) this.lines.push('')
    this.lines.length = frame.count
    for (const [i, line] of frame.changes) {
      if (i >= frame.count) continue
      this.lines[i] = line
      changed.push(i)
    }
    return { drop: 0, changed, length: frame.count }
  }
}

/**
 * How the lines of a pane are set. They are as wide as the pane, so wrapping them again tears tables
 * and trees apart: rather a smaller size, down to `floor`. Wider ones wrap at the full size, but what
 * is drawn with lines keeps its rows and scrolls sideways.
 */
export function setting(columns: number, drawn: boolean, room: number, size: number, floor: number, cell: number): { size: number; wrap: boolean } {
  const fits = columns ? Math.min(size, Math.floor((room / (columns * cell)) * 20) / 20) : size
  if (fits >= floor) return { size: fits, wrap: false }
  return drawn ? { size: floor, wrap: false } : { size, wrap: true }
}

export type Status = 'running' | 'done' | 'failed' | 'none'

/** A pager keeps a diff, image or file pane running; that says nothing. */
export function status(panel: Panel): Status {
  if (panel.kind === 'log') return panel.running ? 'running' : panel.exitStatus === 0 ? 'done' : 'failed'
  if (panel.kind !== 'progress') return 'none'
  if (panel.progress && panel.progress.current === null) return 'done'
  return panel.running ? 'running' : 'failed'
}

export const finished = (p: PanelProgress) => p.steps.filter((s) => s.endedAt != null).length

/** Seconds left, from the average of the finished steps (`PanelProgress::eta_secs` of the daemon). */
export function eta(p: PanelProgress, now: number): number | undefined {
  if (p.current === null) return
  const done = p.steps.flatMap((s) => (s.startedAt != null && s.endedAt != null ? [Math.max(0, s.endedAt - s.startedAt)] : []))
  if (!done.length) return
  const average = Math.floor(done.reduce((a, b) => a + b, 0) / done.length)
  const started = p.steps[p.current]?.startedAt
  const elapsed = started != null ? Math.max(0, now - started) : 0
  return Math.max(0, average - elapsed) + average * (p.steps.length - p.current - 1)
}

export interface DiffFile { name: string; added: number; removed: number; lines: string[] }

/** A unified diff, file by file; the lines before a file's first hunk are left out unless they say something. */
export function diffFiles(diff: string): DiffFile[] {
  const files: DiffFile[] = []
  let file: DiffFile | undefined
  let inHunk = false
  const start = (name: string) => {
    files.push((file = { name, added: 0, removed: 0, lines: [] }))
    inHunk = false
  }
  for (const line of diff.replace(/\n$/, '').split('\n')) {
    if (line.startsWith('diff --git ')) {
      start(/ b\/(.*)$/.exec(line)?.[1] ?? line.slice(11))
      continue
    }
    if (!file) {
      if (!line.startsWith('@@') && !line.startsWith('--- ')) continue
      start('diff')
    }
    const f = file!
    if (line.startsWith('@@')) inHunk = true
    else if (!inHunk) {
      const name = /^\+\+\+ (?:b\/)?(.*)$/.exec(line)?.[1]
      if (name && name !== '/dev/null') f.name = name
      if (/^(new file|deleted file|rename |Binary )/.test(line)) f.lines.push(line)
      continue
    } else if (line.startsWith('+')) f.added++
    else if (line.startsWith('-')) f.removed++
    f.lines.push(line)
  }
  return files
}

/** `src` of a file panel is `path` or `path:line`; `path` is what the daemon opened. */
export function fileLine(src: string, path: string): number | undefined {
  if (src === path) return
  const line = /:(\d+)(?::\d+)?$/.exec(src)?.[1]
  return line ? Number(line) : undefined
}
