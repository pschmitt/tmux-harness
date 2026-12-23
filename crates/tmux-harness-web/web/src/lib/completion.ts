// What is completed at the cursor, and how a choice goes into the text.

export interface Trigger {
  kind: 'file' | 'command'
  /** Where the word starts, at its sigil. */
  start: number
  /** Where the word ends. */
  end: number
  /** What was typed after the sigil, up to the cursor. */
  query: string
  /** A command word inside the prompt: only skills can stand there. */
  skillsOnly: boolean
}

export interface Choice {
  label: string
  description: string
  kind: 'file' | 'dir' | 'skill' | 'command' | 'builtin'
  /** What goes into the text. */
  value: string
}

/**
 * The word to complete at the cursor. `@` starts a file at the start of a word, `/` a command at the start of
 * the prompt or a skill further in; Codex writes its skills as `$name`.
 */
export function detect(text: string, caret: number, agent: string): Trigger | null {
  let start = caret
  while (start > 0 && !/\s/.test(text[start - 1]!)) start--
  if (start >= caret) return null
  const sigil = text[start]
  const dollar = sigil === '$' && agent === 'codex'
  if (sigil !== '@' && sigil !== '/' && !dollar) return null
  let end = caret
  while (end < text.length && !/\s/.test(text[end]!)) end++
  return {
    kind: sigil === '@' ? 'file' : 'command',
    start,
    end,
    query: text.slice(start + 1, caret),
    skillsOnly: dollar || (sigil === '/' && !!text.slice(0, start).trim()),
  }
}

export interface FileEntry { path: string; dir: boolean }
export interface CommandEntry { name: string; description: string; kind: 'skill' | 'command' | 'builtin'; insert: string }

export const fileChoices = (entries: FileEntry[]): Choice[] =>
  entries.map((e) => ({ label: e.path, description: '', kind: e.dir ? 'dir' : 'file', value: `@${e.path}` }))

export const commandChoices = (entries: CommandEntry[], skillsOnly: boolean): Choice[] =>
  entries
    .filter((e) => !skillsOnly || e.kind === 'skill')
    .map((e) => ({ label: e.insert, description: e.description, kind: e.kind, value: e.insert }))

/** A directory stays open for what is in it; after anything else comes a blank. */
export function edit(text: string, at: Trigger, choice: Choice) {
  const open = choice.kind === 'dir'
  const blank = /\s/.test(text[at.end] ?? '')
  const insert = open || blank ? choice.value : `${choice.value} `
  return {
    from: at.start,
    to: at.end,
    insert,
    text: text.slice(0, at.start) + insert + text.slice(at.end),
    caret: at.start + choice.value.length + (open ? 0 : 1),
  }
}

/** Whether the word is the choice already, so that taking it would change nothing but a blank. */
export const complete = (text: string, at: Trigger, choice: Choice) =>
  choice.kind !== 'dir' && text.slice(at.start, at.end) === choice.value
