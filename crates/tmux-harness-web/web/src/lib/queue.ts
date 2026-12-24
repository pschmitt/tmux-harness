/** A prompt that is on its way; `out` when it was sent from here. */
export interface Pending<O> {
  key: string
  text: string
  out?: O
}

/**
 * The agent's queue in its own order, with what was sent from here in its
 * places, and after it what the agent does not name yet.
 */
export function inOrder<O extends { id: string; text: string; state: string }>(queue: string[], ours: O[], same: (o: O, queued: string) => boolean): Pending<O>[] {
  const left = [...ours]
  const list = queue.map((text, n): Pending<O> => {
    const at = left.findIndex((o) => o.state === 'queued' && same(o, text))
    const [out] = at < 0 ? [] : left.splice(at, 1)
    return out ? { key: out.id, text: out.text, out } : { key: `queue-${n}`, text }
  })
  return [...list, ...left.map((out) => ({ key: out.id, text: out.text, out }))]
}
