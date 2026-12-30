import { shortPath } from './timeline'
import type { Session } from './types'

/** The last part of a path; `~` for a home. */
export function nameOf(path: string): string {
  const short = shortPath(path)
  return short.split('/').filter(Boolean).at(-1) ?? '/'
}

/** Folders to offer for new work: those just chosen, then where something happened last. */
export function recentFolders(chosen: string[], sessions: Pick<Session, 'cwd' | 'since' | 'quick'>[]): string[] {
  const used = sessions.filter((s) => s.cwd && !s.quick).toSorted((a, b) => (b.since ?? 0) - (a.since ?? 0)).map((s) => s.cwd)
  return [...new Set([...chosen, ...used])].slice(0, 10)
}

/** The folders on the way to a path, from the home or the root. */
export function crumbs(path: string): { name: string; path: string }[] {
  const short = shortPath(path)
  const home = short.startsWith('~') ? (short === '~' ? path : path.slice(0, path.length - short.length + 1)) : ''
  let at = home
  const rest = path.slice(home.length).split('/').filter(Boolean)
  return [{ name: home ? '~' : '/', path: home || '/' }, ...rest.map((name) => ({ name, path: (at += `/${name}`) }))]
}

/** What to list for what is typed: a filter of the folder, or a path of its own, whose last part filters. */
export function wanted(folder: string, typed: string): { path: string; filter: string } {
  const text = typed.trim()
  if (!/^[~/]/.test(text)) return { path: folder, filter: text }
  const cut = text.lastIndexOf('/')
  if (cut < 0) return { path: '~', filter: '' }
  return { path: text.slice(0, cut) || '/', filter: text.slice(cut + 1) }
}
