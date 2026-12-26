import type { Component } from 'svelte'

export interface Toast { id: number; text: string; action?: { label: string; icon?: Component<any>; run: () => void } }

let next = 0
export const toasts = $state<Toast[]>([])

export function toast(text: string, action?: Toast['action']) {
  const id = next++
  toasts.push({ id, text, action })
  setTimeout(() => dismiss(id), action ? 15_000 : 6_000)
}

export function dismiss(id: number) {
  const i = toasts.findIndex((t) => t.id === id)
  if (i >= 0) toasts.splice(i, 1)
}
