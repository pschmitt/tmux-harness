import { account } from './account.svelte'
import { daemon, split } from './hosts'

/** An answer of the daemon that is no success. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    message: string,
    readonly code?: string,
    readonly duplicateRisk = false,
    readonly replacedBy?: string,
  ) {
    super(message)
  }
}

/** No answer at all: offline, or a login proxy's session has run out (its redirect is blocked). */
export class Unreachable extends Error {
  constructor() {
    super('No connection. If it does not come back, reload the page to sign in again.')
  }
}

export async function call<T>(method: 'GET' | 'POST', path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  let response: Response
  let text: string
  try {
    response = await fetch(path, {
      method,
      redirect: 'error',
      signal,
      headers: body === undefined ? {} : { 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    text = await response.text()
  } catch {
    throw new Unreachable()
  }
  let json: any
  try {
    json = text ? JSON.parse(text) : undefined
  } catch {
    json = undefined
  }
  if (response.ok) return json as T
  if (response.status === 401) account.out = true
  const message = json?.message ?? (json ? undefined : text.trim().slice(0, 300))
  throw new ApiError(
    response.status,
    message || `The request failed (${response.status}).`,
    json?.code ?? json?.error,
    json?.duplicateRisk === true,
    json?.replacedBy,
  )
}

/** The path of a conversation. */
export function session(id: string) {
  const [host, own] = split(id)
  return daemon(host, `sessions/${encodeURIComponent(own)}`)
}

export const reason = (error: unknown) => (error instanceof Error ? error.message : String(error))

/** 32 hex digits; `crypto.randomUUID` is missing where the page is not served over HTTPS. */
export const newId = () =>
  Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, '0')).join('')

/**
 * Opens a WebSocket and resolves once it ends; `opened` tells whether it ever
 * worked. Ends early when `signal` fires.
 */
export function listen(path: string, onFrame: (frame: any) => void, signal: AbortSignal): Promise<{ opened: boolean }> {
  return new Promise((resolve) => {
    const socket = new WebSocket(`${location.origin.replace(/^http/, 'ws')}${path}`)
    let opened = false
    let hiddenAt = 0
    // A phone or laptop that slept keeps a dead socket that looks open
    const wake = () => {
      if (document.hidden) hiddenAt = Date.now()
      else if (hiddenAt && Date.now() - hiddenAt > 30_000) end()
    }
    const end = () => {
      document.removeEventListener('visibilitychange', wake)
      signal.removeEventListener('abort', end)
      socket.onopen = socket.onmessage = socket.onclose = null
      socket.close()
      if (!opened && !signal.aborted) void account.check()
      resolve({ opened })
    }
    if (signal.aborted) return end()
    socket.onopen = () => (opened = true)
    socket.onmessage = (event) => onFrame(JSON.parse(event.data))
    socket.onclose = end
    document.addEventListener('visibilitychange', wake)
    signal.addEventListener('abort', end)
  })
}

/** Waits, but not once the page is looked at or online again. */
export function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const end = () => {
      clearTimeout(timer)
      window.removeEventListener('online', end)
      document.removeEventListener('visibilitychange', seen)
      signal.removeEventListener('abort', end)
      resolve()
    }
    const seen = () => {
      if (!document.hidden) end()
    }
    const timer = setTimeout(end, ms)
    window.addEventListener('online', end)
    document.addEventListener('visibilitychange', seen)
    signal.addEventListener('abort', end)
  })
}

export const backoff = (failures: number, longest = 15_000) => Math.min(longest, 500 * 2 ** failures) * (0.75 + Math.random() / 2)
