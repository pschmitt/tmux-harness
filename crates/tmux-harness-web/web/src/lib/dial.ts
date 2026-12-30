// A connection for the next terminal, made before it is asked for. A WebSocket takes four or five round trips, most of
// the time one waited for a terminal. No tmux client is behind it until it is taken, so nobody's window changes its size.

import { split, term } from './hosts'

let ready: { window: string; socket: WebSocket } | undefined

/** The address of a tmux window's terminal. */
export function address(window: string, query: Record<string, string | number | boolean>) {
  const [host, number] = split(window)
  return `${location.origin.replace(/^http/, 'ws')}${term(host, `${number}/ws`)}?${new URLSearchParams(Object.entries(query).map(([k, v]) => [k, String(v)]))}`
}

/** Has one ready for that window, and for no other. */
export function dial(window: string) {
  if (ready?.window === window && ready.socket.readyState <= WebSocket.OPEN) return
  hangUp()
  // The size comes with the start
  const socket = new WebSocket(address(window, { cols: 80, rows: 24, wait: true }))
  // What arrives is for the terminal
  socket.binaryType = 'arraybuffer'
  ready = { window, socket }
}

/** Whether there is one for that window. */
export const dialled = (window: string) => ready?.window === window && ready.socket.readyState <= WebSocket.OPEN

/** The one that is ready or on its way, if there is one for that window. It is the caller's then. */
export function take(window: string): WebSocket | undefined {
  if (!dialled(window)) return
  const { socket } = ready!
  ready = undefined
  return socket
}

export function hangUp() {
  ready?.socket.close()
  ready = undefined
}
