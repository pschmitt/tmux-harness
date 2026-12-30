// What the page reads of the daemon's API (docs/design.md, "Daemon API").

import type { Moving } from './moving'

export type State = 'working' | 'waiting' | 'done' | 'idle' | 'error'

export interface QuickOption { label: string; action: string; value: string }

export interface DialogQuestion {
  header?: string
  question: string
  multiSelect: boolean
  options: { key: string; label: string; description?: string; recommended?: boolean }[]
}

export interface Dialog {
  id?: string
  title?: string
  question: string
  detail?: string[]
  options: { key: string; label: string; selected: boolean }[]
  kind?: string
  questions?: DialogQuestion[]
  /** What the agent warns about, as its terminal says it. */
  warning?: string
}

export type PanelKind = 'log' | 'diff' | 'image' | 'file' | 'progress'

export interface ProgressStep { label: string; startedAt?: number | null; endedAt?: number | null }
export interface PanelProgress { steps: ProgressStep[]; current: number | null }

/** A pane the agent opened next to its own to show something. */
export interface Panel {
  paneId: string
  title: string
  running: boolean
  exitStatus: number | null
  kind: PanelKind
  src?: string
  progress?: PanelProgress
}

/** What a diff, image or file panel shows. */
export interface PanelSource { path: string; name: string; isText: boolean; content?: string; truncated?: boolean; imageUrl?: string }

/** Something that runs beside the agent. */
export interface Task {
  /** The id of the tool call that started it. */
  id: string
  kind: 'shell' | 'monitor' | 'agent'
  label: string
  detail?: string
  status: 'running' | 'completed' | 'failed' | 'killed'
  /** Unix milliseconds. */
  startedAt: number
  endedAt?: number
  /** The transcript of a subagent. */
  transcript?: string
  /** What it does can be followed. */
  stream?: boolean
}

/** A conversation on the shelf: closed, and kept to be gone on with. */
export interface Shelved {
  /** Added by the page, as for a session. */
  host: string
  /** The one its session had. */
  id: string
  agent: string
  agentId?: string
  label?: string
  color?: string
  title: string
  cwd: string
  model?: string
  /** The name of the tmux session it opens in again. */
  tmuxSession: string
  pinned?: boolean
  lastWords?: string
  /** Unix seconds. */
  shelvedAt: number
  /** On its way to another computer. */
  moving?: Moving
}

export interface Session {
  /** The host it is on; empty: the one that serves this page. Added by the page. */
  host: string
  id: string
  agent: string
  tmuxSession: string
  tmuxSessionName: string
  windowId?: string
  windowIndex: number
  windowName: string
  paneId: string
  cwd: string
  state?: State
  since?: number
  title?: string
  /** The title is a name given by hand. */
  renamed?: boolean
  /** Started aside, in a scratch folder; closes by itself some time after it is finished. */
  quick?: boolean
  pinned?: boolean
  /** Its place in the user's own order, smallest first. */
  rank?: number
  lastSnippet?: string
  /** How the last answer ends, when the snippet does not say it all. */
  lastWords?: string
  /** The tool call that runs now; `startedAt` in Unix milliseconds. */
  step?: { name: string; summary: string; startedAt?: number }
  options?: QuickOption[]
  dialog?: Dialog
  model?: string
  label?: string
  color?: string
  panels?: Panel[]
  tasks?: Task[]
  agentId?: string
  permissionMode?: string
  effort?: string
  agentName?: string
  tokens?: Tokens
  limitHit?: { since: number; detail?: string; resetsAt?: number }
  /** On its way to another computer, and read-only meanwhile. */
  moving?: Moving
}

export interface Tokens { total?: number; context?: number; window?: number; contextPercent?: number; cost?: number }

export interface AgentUsage {
  agentId: string
  primaryPercent?: number
  secondaryPercent?: number
  reset?: string
  weeklyPercent?: number
  weeklyResetAt?: string
  pace?: number | null
  resets?: SavedResets
}

/** Resets of the usage limits that the account can use when it likes. */
export interface SavedResets {
  available: number
  /** Each kind, the first to end first; may be fewer than there are, or none. */
  list?: SavedReset[]
}
export interface SavedReset {
  id: string
  title?: string
  description?: string
  left: number
  expiresAt?: string
  refills?: string[]
  keeps?: string[]
  /** Only where the agent says. */
  usable?: boolean
  whyNot?: string
}

/** A tmux window as the gateway lists it, with an agent or without. */
export interface TmuxWindow {
  /** As for sessions. */
  host: string
  id: string
  index: number
  session: string
  sessionName: string
  command: string
  panes: number
  cwd: string
  name: string
}

export interface ImageRef {
  id: string
  url: string
  alt?: string
  /** Of one that is not sent yet: puts this in its place. */
  replace?: (file: File) => Promise<void> | void
}
type ToolStatus = 'running' | 'ok' | 'error'
interface Base { id: string; timestamp?: string }

export type ToolItem =
  | (Base & {
      kind: 'tool_call'; name: string; summary: string; input?: string; output?: string
      status: ToolStatus; images?: ImageRef[]; inputTruncated?: boolean; outputTruncated?: boolean
    })
  | (Base & { kind: 'diff'; path: string; diff: string; status: ToolStatus; diffTruncated?: boolean; added?: number; removed?: number })
  | (Base & { kind: 'shell'; command: string; output?: string; status: ToolStatus; outputTruncated?: boolean })
  | (Base & { kind: 'thinking'; text: string })

export type Item =
  | ToolItem
  | (Base & { kind: 'user'; text: string; images?: ImageRef[] })
  | (Base & { kind: 'assistant'; markdown: string; images?: ImageRef[] })
  | (Base & { kind: 'system'; text: string; status?: string; code?: string; httpStatus?: number })

export interface Page { session: Session; items: Item[]; nextCursor?: number; byteOffset: number }

export interface Agent {
  id: string
  kind: string
  label: string
  color?: string
  models?: Model[]
  /** What it takes when none is chosen, as far as the host can tell: one of `models`, or a full id. */
  defaultModel?: string
  /** What its host runs. */
  command?: string
  /** Another icon than that of its kind. */
  icon?: string
  /** The command is not the host's but one from here (lib/agents.ts). */
  own?: boolean
}

export interface Model {
  id: string
  label: string
  /** The id that sessions report when `id` is an alias. */
  resolved?: string
  /** The reasoning efforts it takes, the least first. */
  efforts?: string[]
}

export interface Dirs {
  current: string
  displayPath: string
  parent?: string
  entries: { name: string; path: string; isGitRepo: boolean }[]
}

export interface Recorded {
  /** Where it was recorded, as the page calls that host. */
  host?: string
  agent: string
  id: string
  title?: string
  cwd?: string
  updatedAt: number
  session?: string
  missing?: boolean
  kind?: string
  /** Recorded on another machine. */
  remote?: boolean
  /** The host it was moved to; this is the copy that stayed. */
  movedTo?: string
  /** The message in which the searched text was found. */
  match?: { role: 'user' | 'assistant'; text: string }
}

export interface Delivery { delivered: boolean; queued: boolean; verified: boolean; /** The draft in the terminal that it went over. */ erased?: string }
