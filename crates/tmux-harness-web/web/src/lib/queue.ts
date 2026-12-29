/** A prompt that is on its way; `out` when it was sent from here. */
export interface Pending<O> {
  key: string
  text: string
  out?: O
  /** Its id in the agent's queue, where it can be sent on its own. */
  send?: string
  /** Its id there, where it can be taken back on its own. */
  take?: string
}

/**
 * The agent's queue in its own order, with what was sent from here in its
 * places, and after it what the agent does not name yet. One that was sent and
 * not confirmed (`tried`) is through once the queue has it.
 */
export function inOrder<O extends { id: string; text: string; state: string; note?: string; tried?: boolean }>(queue: string[], ours: O[], same: (o: O, queued: string) => boolean): Pending<O>[] {
  const left = [...ours]
  const list = queue.map((text, n): Pending<O> => {
    const at = left.findIndex((o) => (o.state === 'queued' || o.tried) && same(o, text))
    const [found] = at < 0 ? [] : left.splice(at, 1)
    const out = found?.tried ? { ...found, state: 'queued', note: undefined } : found
    return out ? { key: out.id, text: out.text, out } : { key: `queue-${n}`, text }
  })
  return [...list, ...left.map((out) => ({ key: out.id, text: out.text, out }))]
}

/**
 * Prompts the conversation shows before the news of the queue says that they
 * left it: those would show twice.
 */
export class Taken {
  #seen: { text: string; count: number }[] = []

  constructor(readonly same: (a: string, b: string) => boolean) {}

  /** The conversation shows this prompt. True when the queue, as last told, still has it. */
  add(text: string, queue: string[]): boolean {
    const before = this.#seen.filter((s) => this.same(s.text, text)).length
    const count = queue.filter((q) => this.same(q, text)).length - before
    if (count <= 0) return false
    this.#seen.push({ text, count })
    return true
  }
  /** The queue without them; `told` when this is news, which may have caught up. */
  without(queue: string[], told = false): string[] {
    if (told) this.#seen = this.#seen.filter((s) => queue.filter((q) => this.same(q, s.text)).length >= s.count)
    const left = [...queue]
    for (const { text } of this.#seen) {
      const at = left.findIndex((q) => this.same(q, text))
      if (at >= 0) left.splice(at, 1)
    }
    return left
  }
  /** Then the same text in the queue is another prompt. */
  forget(text: string) {
    const at = this.#seen.findIndex((s) => s.text === text)
    if (at >= 0) this.#seen.splice(at, 1)
  }
}

/** The chip of an image in the agent's composer, which says nothing outside of it. */
const CHIP = /\[Image #\d+\]/g

/**
 * What the agent gave back, for the prompt box: ours as they were written, with their files; of the others the words.
 * `lost`: images that only the terminal had.
 */
export function givenBack<O extends { text: string }>(prompts: string[], ours: O[], same: (o: O, prompt: string) => boolean): { text: string; from: O[]; lost: number } {
  const left = [...ours]
  const from: O[] = []
  let lost = 0
  const texts = prompts.map((prompt) => {
    const at = left.findIndex((o) => same(o, prompt))
    if (at < 0) {
      lost += prompt.match(CHIP)?.length ?? 0
      return prompt.replace(CHIP, '').trim()
    }
    const [o] = left.splice(at, 1)
    from.push(o!)
    return o!.text
  })
  return { text: texts.filter(Boolean).join('\n\n'), from, lost }
}

/**
 * The id of each prompt of `shown`, which is the queue `raw` without what the conversation took up already;
 * `ids` are in the order of `raw`. Undefined where the agent has nothing to do for one.
 */
export function idsFor(shown: string[], raw: string[], ids: (string | null)[]): (string | undefined)[] {
  const left = raw.map((text, n) => ({ text, id: ids[n] ?? undefined }))
  return shown.map((text) => {
    const at = left.findIndex((q) => q.text === text)
    return at < 0 ? undefined : left.splice(at, 1)[0]!.id
  })
}
