import { brief, shortPath } from './timeline'
import type { Session } from './types'
import { label, sort, type Sort } from './work'

/** What the start page says about a conversation, below its title. */
export interface Says {
  /** What an agent at work does, or what one that waits asks. */
  lead?: string
  sort?: Sort
  /** A command, as it would be typed. */
  code?: string
  /** Unix milliseconds: since when that goes on. */
  since?: number
  text?: string
}

const plain = (text = '') => text.replace(/^You: /, '')
/** Markdown on a line or two of plain text. */
const unmarked = (text?: string) => text?.replace(/!?\[([^\]]*)\]\([^)\s]*\)?/g, '$1').replace(/\*\*|`/g, '')

export function says(s: Session): Says {
  if (s.dialog) return { lead: s.dialog.questions?.[0]?.question ?? s.dialog.question, code: s.dialog.detail?.join('\n') }
  if (s.state === 'working' && s.step) {
    // As the step reads in the conversation
    const item = { kind: 'tool_call', id: '', status: 'running', ...s.step } as const
    const what = sort(item)
    const { title, detail } = label(item)
    // Without its input it is unknown whether this is a description or the command: as it came
    const lead = (what === 'command' && brief(s.step.name, s.step.summary).trim()) || title
    return { lead, sort: what, since: s.step.startedAt, text: detail ? shortPath(detail) : undefined }
  }
  // An older daemon has the last two in the snippet only
  if (s.state === 'working') return { text: s.lastSnippet && (s.lastSnippet.startsWith('You: ') ? `Working on: ${plain(s.lastSnippet)}` : s.lastSnippet) }
  return { text: unmarked(s.lastWords || s.lastSnippet) }
}
