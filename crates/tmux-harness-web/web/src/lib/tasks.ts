// What runs beside the agent: its subagents, background commands and monitors.

import { createContext } from 'svelte'
import { daemon, split } from './hosts'
import { lasting } from './timeline'
import type { Item, Session, Task, ToolItem } from './types'

/** What the drawer shows instead of a panel. */
export const ACTIVITY = 'activity'

export const running = (session: Pick<Session, 'tasks'> | undefined) => (session?.tasks ?? []).filter((t) => t.status === 'running').length

/** What runs, the longest first, then what ended, the latest first. */
export function ordered(tasks: Task[]): Task[] {
  const live = tasks.filter((t) => t.status === 'running').sort((a, b) => a.startedAt - b.startedAt)
  const over = tasks.filter((t) => t.status !== 'running').sort((a, b) => (b.endedAt ?? b.startedAt) - (a.endedAt ?? a.startedAt))
  return [...live, ...over]
}

/** An older daemon names only the transcript of a subagent, once that ended. */
export const openable = (task: Task) => !!(task.stream || task.transcript)

export const outcome = { running: 'Running', completed: 'Done', failed: 'Failed', killed: 'Stopped' } as const

/** How long it runs or ran; `now` in milliseconds. */
export function duration(task: Task, now: number): string {
  // The start is not known when only a later report named it
  if (!task.startedAt) return ''
  return lasting(((task.endedAt ?? now) - task.startedAt) / 1000)
}

/** Ended so lately that one may look for it. */
export const recent = (tasks: Task[], now: number) => tasks.some((t) => t.endedAt !== undefined && now - t.endedAt < 600_000)

/** The task a step started, if what it does can be opened. */
export function taskOf(item: ToolItem, session: Session | undefined): string | undefined {
  if (item.kind !== 'tool_call' || !session) return
  const task = session.tasks?.find((t) => t.id === item.id)
  if (task) return openable(task) ? task.id : undefined
  // The list keeps only the latest; Claude's subagents are found by the call
  return session.agent === 'claude' && ['Agent', 'Task'].includes(item.name) && item.status !== 'error' ? item.id : undefined
}

export function taskPath(conversation: string, task: string, what: 'items' | 'stream') {
  const [host, id] = split(conversation)
  return daemon(host, `sessions/${encodeURIComponent(id)}/tasks/${encodeURIComponent(task)}/${what}`)
}

/** Frames of a subagent's stream. */
export type TaskFrame = { type: 'gone' } | { type: 'items'; items: Item[]; reset?: boolean; earlier?: number }

/** For the steps of a conversation: opens what one of them started. */
export const [getTasks, setTasks] = createContext<{ of: (item: ToolItem) => string | undefined; open: (task: string) => void }>()
