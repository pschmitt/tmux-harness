// How far the move of a conversation to another computer is, in words and numbers.

export interface Moving {
  /** The other computer, as the one that moves it calls it. */
  to: string
  phase: 'waiting' | 'copying' | 'cloning' | 'starting' | 'asking' | 'closing'
  /** Uncompressed, of `total`. */
  bytes: number
  total?: number
  /** Bytes a second. */
  rate?: number
  /** The session over there, by that host's id. */
  arrived?: string
}

export function size(bytes: number) {
  const units = ['bytes', 'KB', 'MB', 'GB', 'TB']
  let n = 0
  while (bytes >= 1000 && n < units.length - 1) { bytes /= 1024; n++ }
  return `${bytes < 10 && n ? bytes.toFixed(1) : Math.round(bytes)} ${units[n]}`
}

/** Of the copy; nothing while it is not known how much there is, or in the other steps. */
export function percent({ phase, bytes, total }: Moving) {
  return phase === 'copying' && total ? Math.min(100, Math.floor((bytes / total) * 100)) : undefined
}

/** How long the rest of the copy takes, about. */
export function left({ phase, bytes, total, rate }: Moving) {
  if (phase !== 'copying' || !total || !rate || bytes >= total) return
  const seconds = (total - bytes) / rate
  if (seconds < 60) return `${Math.max(1, Math.round(seconds))} s left`
  const minutes = Math.round(seconds / 60)
  return minutes < 60 ? `${minutes} min left` : `${Math.floor(minutes / 60)} h ${minutes % 60} min left`
}

export function step({ phase, to }: Moving) {
  switch (phase) {
    case 'waiting': return 'Waiting for the agent to finish its turn'
    case 'copying': return 'Copying'
    case 'cloning': return `Cloning the project on ${to}`
    case 'starting': return `Starting on ${to}`
    case 'asking': return `Waiting for your answer on ${to}`
    case 'closing': return 'Closing the old one'
  }
}

/** The numbers of the copy. */
export function details(moving: Moving) {
  const { phase, bytes, total, rate } = moving
  if (phase !== 'copying' || !bytes) return ''
  return [total ? `${size(bytes)} of ${size(total)}` : size(bytes), rate && `${size(rate)}/s`, left(moving)].filter(Boolean).join(', ')
}

/** What can still be done with it here. */
/** `closed`: it has no window. */
export const rule = ({ phase, to }: Moving, closed = false) =>
  closed ? `It stays closed here until it is on ${to}.`
  : phase === 'waiting' ? 'It takes no new prompts. What it asks can still be answered.' : `Read-only here until it runs on ${to}.`
