// Finding text in the conversation that is open: what the page has of it, not what it shows, as steps are folded.
import { command } from './timeline'
import type { Item } from './types'
import { label } from './work'

/** The words in this order, with any white space between them. */
export function pattern(query: string): RegExp | undefined {
  const words = query.trim().split(/\s+/).filter(Boolean).map((w) => w.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&'))
  return words.length ? new RegExp(words.join('\\s+'), 'giu') : undefined
}

export interface Hit {
  /** The item it is in. */
  id: string
  /** Which one of that item, as far as an item tells. */
  key: string
  /** The how manieth match of the unfolded item this is. */
  nth: number
  /** Only an unfolded step shows it. */
  inside: boolean
}

interface Field {
  text: string
  inside?: boolean
  /** Gone once the step is unfolded. */
  hint?: boolean
}

function fields(item: Item, plain: (markdown: string) => string): Field[] {
  switch (item.kind) {
    case 'user':
    case 'system':
      return [{ text: item.text }]
    case 'assistant':
      return [{ text: plain(item.markdown) }]
  }
  if (item.kind === 'thinking' && !item.text.trim()) return []
  const { title, detail } = label(item)
  const input = item.kind === 'tool_call' && item.input ? command(item.name, item.input) : ''
  const body = item.kind === 'tool_call' ? [input, item.output ?? ''] : item.kind === 'diff' ? [item.diff] : item.kind === 'shell' ? [item.output ?? ''] : [item.text]
  // What the unfolded step says as well counts there
  const hint = item.kind === 'diff' || item.kind === 'shell' || (item.kind === 'tool_call' && !input)
  return [{ text: title }, ...(hint && detail ? [{ text: detail, hint: true }] : []), ...body.map((text) => ({ text, inside: true }))]
}

/**
 * An answer's text without its markup is costly to get, so only for one whose source has all the words.
 * That misses a word with markup in its middle.
 */
const worth = (item: Item, words: string[]) => {
  if (item.kind !== 'assistant') return true
  const source = item.markdown.toLowerCase()
  return words.every((w) => source.includes(w))
}

const known = new WeakMap<Item, { query: string; hits: Hit[] }>()

function within(item: Item, query: string, plain: (markdown: string) => string): Hit[] {
  const had = known.get(item)
  if (had?.query === query) return had.hits
  const hits: Hit[] = []
  const wanted = pattern(query)
  if (wanted && worth(item, query.toLowerCase().trim().split(/\s+/))) {
    let before = 0
    for (const { text, inside = false, hint } of fields(item, plain)) {
      const count = [...text.matchAll(wanted)].length
      for (let i = 0; i < count; i++) hits.push({ id: item.id, key: `${item.id} ${hits.length}`, nth: before + i, inside })
      if (!hint) before += count
    }
  }
  known.set(item, { query, hits })
  return hits
}

/** All matches, from the oldest to the latest. */
export const hits = (items: Item[], query: string, plain: (markdown: string) => string): Hit[] =>
  query.trim() ? items.flatMap((item) => within(item, query, plain)) : []
