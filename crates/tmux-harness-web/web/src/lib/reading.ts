// Where a conversation opens: at its end, or at the start of an answer that nobody has seen the end of.
import { prefs } from './prefs.svelte'
import { answerStart, type Block } from './timeline'

/** By conversation, the answer up to which somebody has been at the end. */
const readTo = new Map<string, string>()

export function haveRead(id: string, list: Block[]) {
  const last = list.findLast((b) => b.type === 'item' && b.item.kind === 'assistant')
  if (last) readTo.set(id, last.id)
}

/** The block that it opens at, if that one does not fit with what is after it. */
export const opensAt = (id: string, list: Block[]) => (prefs.answersFromStart ? answerStart(list, readTo.get(id)) : undefined)

/** So much room is above that block. */
export const ABOVE = 16
