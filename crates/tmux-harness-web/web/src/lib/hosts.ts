// Other hosts are reached through this one. Their things carry the host's name
// in front of the id, `build/claude:1`; ours have the bare id.

import type { Item, Session, TmuxWindow } from './types'

export const at = (host: string, id: string) => (host ? `${host}/${id}` : id)

export function split(id: string): [host: string, id: string] {
  const slash = id.indexOf('/')
  return slash < 0 ? ['', id] : [id.slice(0, slash), id.slice(slash + 1)]
}

export const hostOf = (id: string) => split(id)[0]

const via = (host: string) => (host ? `/h/${encodeURIComponent(host)}` : '')

/** A path of the API of that host's daemon. */
export const daemon = (host: string, path: string) => `${via(host)}/v1/${path}`
export const term = (host: string, path: string) => `${via(host)}/term/${path}`

export const adoptSession = (host: string, s: Session): Session => ({
  ...s,
  host,
  id: at(host, s.id),
  tmuxSession: at(host, s.tmuxSession),
  paneId: at(host, s.paneId),
  windowId: s.windowId && at(host, s.windowId),
})

export const adoptWindow = (host: string, w: TmuxWindow): TmuxWindow => ({
  ...w,
  host,
  id: at(host, w.id),
  session: at(host, w.session),
})

/** Its images are on that host too. */
export function adoptItem<T extends Item>(host: string, item: T): T {
  if (!host || !('images' in item) || !item.images) return item
  return { ...item, images: item.images.map((i) => ({ ...i, url: i.url.startsWith('/v1/') ? via(host) + i.url : i.url })) }
}

/** `3` for the window `@3`, `build/3` for that of another host: what the address of its terminal says. */
export const windowKey = (id: string) => id.replace('@', '')
export function windowId(key: string) {
  const [host, number] = split(key)
  return at(host, `@${number}`)
}

/** Where a window is in tmux: nearly every one is in `main`, so only another session is named. */
export const windowPlace = (session: string, index: number) => (session === 'main' ? `${index}` : `${session}:${index}`)

interface Away { label: string; link: string; problem?: string }

const listed = new Intl.ListFormat('en')

/** Why hosts are away, in a few words, those with the same reason together. What ssh said is for those who ask. */
export function awayRows(hosts: Away[]): { text: string; problems: string[] }[] {
  const why = ({ link, problem }: Away) =>
    link === 'connecting' ? 'connecting'
    : !problem ? 'lost'
    : /permission denied|host key/i.test(problem) ? 'refused'
    : /no route|timed out|too long|unreachable|not resolve|host is down/i.test(problem) ? 'offline' : 'other'
  const groups = new Map<ReturnType<typeof why>, Away[]>()
  for (const host of hosts) groups.set(why(host), [...(groups.get(why(host)) ?? []), host])
  return [...groups].map(([reason, all]) => {
    const names = listed.format(all.map((h) => h.label))
    const are = all.length > 1 ? 'are' : 'is'
    const text = {
      connecting: `Connecting to ${names}`,
      lost: `${names} disconnected. Retrying.`,
      refused: `Sign-in to ${names} failed`,
      offline: `${names} ${are} offline`,
      other: `${names} ${are} disconnected`,
    }[reason]
    return { text, problems: all.flatMap((h) => h.problem ?? []) }
  })
}
