// What voice input needs to know of words, places and languages; nothing here listens.

/** Where the words go: into `before` + here + `after`. */
export interface Gap { before: string; after: string }

/** The gap at the caret; what is selected gives way. */
export const gapAt = (text: string, [from, to]: [number, number]): Gap => ({ before: text.slice(0, from), after: text.slice(to) })

/** The words with the spaces that they need there. */
export function fit({ before, after }: Gap, words: string): string {
  const said = words.trim()
  if (!said) return ''
  return (before && !/[\s([{"'„“/@#-]$/.test(before) ? ' ' : '') + said + (after && !/^[\s.,;:!?)\]}"'“”]/.test(after) ? ' ' : '')
}

/** What was typed between `was` and `now`, where only one place changed. */
export function typed(was: string, now: string): string {
  let head = 0
  while (head < was.length && head < now.length && was[head] === now[head]) head++
  let tail = 0
  while (tail < was.length - head && tail < now.length - head && was.at(-1 - tail) === now.at(-1 - tail)) tail++
  return now.slice(head, now.length - tail)
}

const languageOf = (tag: string) => new Intl.Locale(tag).language

/** The languages of somebody whose browser says these: `en-DE` is English in Germany, so German may come too. */
export function languagesOf(tags: readonly string[]): string[] {
  const all: string[] = []
  const add = (tag: string) => { if (!all.some((l) => languageOf(l) === languageOf(tag))) all.push(tag) }
  for (const tag of tags) {
    try {
      add(tag)
    } catch {
      // Not one that anybody speaks
    }
  }
  for (const tag of [...all]) {
    const { region } = new Intl.Locale(tag)
    if (region) add(`${new Intl.Locale(`und-${region}`).maximize().language}-${region}`)
  }
  return all.slice(0, 3)
}

const named = new Intl.DisplayNames(['en'], { type: 'language', languageDisplay: 'standard' })
/** `German (Austria)`; `short`: `DE`. */
export const languageName = (tag: string) => named.of(tag) ?? tag
/** Without the place: `German`. */
export const languageBase = (tag: string) => languageName(tag.split('-')[0]!)
export const languageShort = (tag: string) => tag.split('-')[0]!.toUpperCase()
export const sameLanguage = (a: string, b: string) => a.split('-')[0]!.toLowerCase() === b.split('-')[0]!.toLowerCase()

/** The languages of a recognizer: `there` now, on their way, or to be had. */
export interface Known { there: string[]; coming: string[]; can: string[] }
/** What a phone writes down by itself: `works` where Android has something for it, and what the app brings along. */
export interface Tongues extends Known { works: boolean; own?: Known & { name: string } }

export const allOf = (known?: Known) => (known ? [...known.there, ...known.coming, ...known.can] : [])
/** It has something of its own, whatever it knows now. */
export const onPhone = (tongues: Tongues) => tongues.works || allOf(tongues.own).length > 0

/** What there is for a language on the phone itself; the app's own goes first. `get`: what to ask for. */
export function placeOf(tongues: Tongues, tag: string, own: boolean): { state: keyof Known | 'none'; by: string; own: boolean; get?: string } {
  const both = [...(own && tongues.own ? [{ known: tongues.own, by: tongues.own.name, own: true }] : []), { known: tongues, by: 'Android', own: false }]
  for (const state of ['there', 'coming', 'can'] as const) {
    for (const { known, ...one } of both) {
      const get = known[state].find((t) => t === tag) ?? known[state].find((t) => sameLanguage(t, tag))
      if (get) return { ...one, state, get }
    }
  }
  return { state: 'none', by: '', own: false }
}

/** To choose from, where nobody says which there are: those that both Google's and the browsers' know. */
export const usualLanguages = ['en-US', 'en-GB', 'de-DE', 'de-AT', 'de-CH', 'fr-FR', 'es-ES', 'es-US', 'it-IT', 'pt-BR', 'pt-PT', 'nl-NL', 'pl-PL', 'da-DK', 'sv-SE', 'nb-NO', 'fi-FI', 'cs-CZ', 'tr-TR', 'uk-UA', 'ru-RU', 'ja-JP', 'ko-KR', 'zh-CN', 'hi-IN']

const plain = (name: string) => name.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, '')

/** Names that a recognizer may be told, the likely ones first; each once, and none that is a sentence. */
export function namesOf(all: (string | undefined)[]): string[] {
  const names = new Map<string, string>()
  for (const name of all) {
    const short = name?.trim()
    if (short && short.length >= 3 && short.length <= 40 && /\p{L}/u.test(short) && !names.has(short.toLowerCase())) names.set(short.toLowerCase(), short)
    if (names.size >= 40) break
  }
  return [...names.values()]
}

/**
 * Names as they are written, where a recognizer wrote them as they are spoken: `tmux harness` is `tmux-harness`,
 * `harness shell dot kt` is `HarnessShell.kt`. Only what is the same but for spaces, case and signs, and only names
 * of several words: a single one may just be a word.
 */
export function withNames(words: string, names: readonly string[]): string {
  const known = new Map<string, string>()
  for (const name of names) {
    if (/\s/.test(name) || !/[\p{L}\p{N}][-_.][\p{L}\p{N}]|\p{Ll}\p{Lu}/u.test(name) || plain(name).length < 6) continue
    known.set(plain(name), name)
    known.set(plain(name.replaceAll('.', ' dot ')), name)
    known.set(plain(name.replaceAll('.', ' punkt ')), name)
  }
  if (!known.size) return words
  const parts = words.split(/(\s+)/)
  const said = parts.filter((_, i) => i % 2 === 0)
  let text = ''
  for (let i = 0; i < said.length; i++) {
    let end = 0
    let name = ''
    // The longest one that begins here
    for (let n = Math.min(6, said.length - i); n > 1 && !name; n--) {
      const group = said.slice(i, i + n)
      // A comma between them says that they are not one
      if (group.slice(0, -1).some((w) => /[,.;:!?]$/.test(w))) continue
      name = known.get(plain(group.join(''))) ?? ''
      end = i + n - 1
    }
    text += name ? name + (/[,.;:!?]+$/.exec(said[end]!)?.[0] ?? '') : said[i]
    if (name) i = end
    text += parts[i * 2 + 1] ?? ''
  }
  return text
}
