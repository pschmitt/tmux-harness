// What the context menu holds for each kind of thing.
import { words } from './attachment'
import {
  ArchiveRestore, ArrowDownUp, ArrowRightLeft, Ban, Brain, Bell, BellOff, Check, ChevronsDownUp, ChevronsUpDown, Clipboard, Code, Copy, Cpu, Download, ExternalLink, FileText, Folder, GitBranch, History,
  Link, Maximize, MessageSquare, Square, Palette, Settings, PanelBottomClose, PanelBottomOpen, Pencil, Plus, RotateCw, Shield, SquareTerminal,
  PanelLeft, Pin, PinOff, Search, SlidersHorizontal, TextCursorInput, TextQuote, TextSelect, Trash2, X,
} from '@lucide/svelte'
import { call, reason, session as path } from './api'
import { closing } from './closing.svelte'
import { shelf, ShelfIcon, shelve } from './shelf.svelte'
import { choices } from './controls'
import { controls } from './controls.svelte'
import { copyImage, copyText } from './copy'
import { finding } from './finding.svelte'
import { windowKey } from './hosts'
import { phone, touch as coarse } from './layout'
import { label } from './label.svelte'
import { hops } from './hop.svelte'
import { manage, managing } from './manage.svelte'
import { join, type MenuItem } from './menu'
import { menu, type At } from './menu.svelte'
import { folded, prefs, setSlim } from './prefs.svelte'
import { unarrange } from './reorder.svelte'
import { sessions, verdicts } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Item, Panel, Session, Shelved, TmuxWindow, ToolItem } from './types'

/** What only App and the composer can do; they fill these in. */
export const app: {
  start: (what: 'new' | 'history' | 'settings', host?: string, agent?: string) => void
  newTerminal: (host?: string) => void
  bell: () => void | Promise<void>
  /** Opens it on a phone. */
  sidebar: () => void
} = { start: () => {}, newTerminal: () => {}, bell: () => {}, sidebar: () => {} }
export const composer: { put?: (text: string) => void; quote?: (text: string) => void; attach?: (file: File) => void } = {}

const go = (hash: string) => (location.hash = hash)
const tab = (hash: string) => void window.open(`${location.pathname}${hash}`, '_blank', 'noopener')
const linkTo = (hash: string) => `${location.origin}${location.pathname}${hash}`
const chat = (id: string) => `#/s/${encodeURIComponent(id)}`
const shell = (windowId: string) => `#/t/${windowKey(windowId)}`
const copying = (label: string, text: () => string | Promise<string>, icon = Copy, more: { selection?: boolean } = {}): MenuItem =>
  ({ label, icon, run: () => void copyText(text()), ...more })

async function answer(s: Session, action: string) {
  try {
    // The id of the question keeps this from answering a later one
    await call('POST', `${path(s.id)}/respond`, { action, dialogId: s.dialog?.id })
  } catch (error) {
    toast(reason(error))
  }
}

/** As the composer's Stop does. */
export async function stopAgent(s: Session) {
  try {
    await call('POST', `${path(s.id)}/respond`, { action: 'interrupt' })
  } catch (error) {
    toast(reason(error))
  }
}

/** A finger's menu is short: what copies is one step further. A mouse has it all at once. */
function copies(title: string, items: MenuItem[]): MenuItem[] {
  if (!coarse()) return items
  return [{ label: 'Copy…', icon: Copy, run: () => menu.open({ x: 0, y: 0 }, [{ heading: title }, ...items]) }]
}

export function conversationMenu(s: Session, { phase = s.state as string | undefined } = {}): MenuItem[] {
  const can = choices(s.agent)
  const dialog = s.state === 'waiting' ? s.dialog : undefined
  const verdict = sessions.stale(s) ? [] : verdicts(dialog)
  const pick = (what: 'model' | 'mode' | 'effort') => () => (controls.picking = { id: s.id, what })
  const title = s.title || s.windowName
  return join(
    [{ heading: title }],
    verdict.length > 0 && [
      { heading: dialog!.title ?? dialog!.question, detail: dialog!.detail?.join('\n') },
      ...verdict.map((v) => ({ label: v.label, icon: v.label === 'Deny' ? Ban : Check, run: () => void answer(s, v.action), danger: v.label === 'Deny' })),
    ],
    [
      // A tap on the thing opens it
      !coarse() && location.hash !== chat(s.id) && { label: 'Open', icon: MessageSquare, run: () => go(chat(s.id)) },
      !coarse() && { label: 'Open in a new tab', icon: ExternalLink, run: () => tab(chat(s.id)) },
      !!s.windowId && { label: 'Open terminal', icon: SquareTerminal, run: () => go(shell(s.windowId!)) },
      location.hash === chat(s.id) && { label: 'Find in it', icon: Search, keys: 'Ctrl F', run: () => (finding.asked = { id: s.id, text: '' }) },
    ],
    [
      { label: s.pinned ? 'Unpin' : 'Pin', icon: s.pinned ? PinOff : Pin, run: () => void label(s, { pinned: !s.pinned }) },
      s.rank !== undefined && { label: 'Sort all by time again', icon: ArrowDownUp, run: () => void unarrange() },
      { label: 'Rename', icon: TextCursorInput, run: () => manage(s, 'name') },
      // All of this, move, and what there is to know about it
      { label: 'Manage', icon: SlidersHorizontal, keys: 'M', run: () => manage(s) },
    ],
    [
      can.model && { label: 'Switch model', icon: Cpu, run: pick('model') },
      can.effort && { label: 'Switch effort', icon: Brain, run: pick('effort') },
      can.modes.length > 0 && { label: 'Permission mode', icon: Shield, run: pick('mode') },
    ],
    copies(title, [
      copying('Copy title', () => title),
      copying('Copy working directory', () => s.cwd, Folder),
      copying('Copy link', () => linkTo(chat(s.id)), Link),
    ]),
    [phase === 'working' && { label: 'Stop the agent', icon: Square, run: () => void stopAgent(s) }],
    [shelf.knows(s.host) && { label: 'Shelve', icon: ShelfIcon, run: () => shelve(s, phase) }, { label: 'Close conversation', icon: X, danger: true, run: () => (closing.asked = { id: s.id, phase }) }],
  )
}

/** For a conversation on the shelf. */
export function shelfMenu(s: Shelved): MenuItem[] {
  if (hops.moving(s)) {
    const hop = hops.of(s)
    return join([{ heading: s.title }], hop && hop.phase !== 'closing' && [{ label: 'Cancel the move', icon: X, run: () => void hops.cancel(hop) }])
  }
  return join(
    [{ heading: s.title, detail: s.lastWords }],
    [
      { label: 'Unshelve', icon: ArchiveRestore, run: () => void shelf.resume(s.id) },
      sessions.several && { label: 'Move to another computer', icon: ArrowRightLeft, run: () => (managing.away = { id: s.id, host: s.host, title: s.title, shelved: true }) },
    ],
    copies(s.title, [copying('Copy title', () => s.title), copying('Copy working directory', () => s.cwd, Folder)]),
    [{ label: 'Remove from the shelf', icon: Trash2, danger: true, run: () => void shelf.remove(s.id) }],
  )
}

export function terminalMenu(w: TmuxWindow): MenuItem[] {
  const hash = shell(w.id)
  const title = `${w.sessionName}:${w.index} ${w.name}`
  return join(
    [{ heading: title }],
    !coarse() && [
      location.hash !== hash && { label: 'Open', icon: SquareTerminal, run: () => go(hash) },
      { label: 'Open in a new tab', icon: ExternalLink, run: () => tab(hash) },
    ],
    copies(title, [copying('Copy working directory', () => w.cwd, Folder), copying('Copy link', () => linkTo(hash), Link)]),
    [{ label: 'New terminal', icon: Plus, run: () => app.newTerminal(w.host) }],
    [{ label: 'Close terminal', icon: X, danger: true, run: () => (closing.terminal = w.id) }],
  )
}

/** For the room around the things: what is about the page as a whole. */
export function pageMenu(): MenuItem[] {
  return join(
    [
      { label: 'New conversation', icon: Plus, keys: 'Alt N', run: () => app.start('new') },
      { label: 'New terminal', icon: SquareTerminal, run: () => app.newTerminal() },
      { label: 'Resume a conversation', icon: History, keys: 'Alt H', run: () => app.start('history') },
    ],
    [{ label: prefs.bell ? 'Turn the bell off' : 'Turn the bell on', icon: prefs.bell ? BellOff : Bell, run: () => app.bell() }],
    !phone.current && [{ label: folded() ? 'Expand the sidebar' : 'Collapse the sidebar', icon: PanelLeft, keys: 'Alt B', run: () => void setSlim(!prefs.slim) }],
    [{ label: 'Settings', icon: Settings, run: () => app.start('settings') }],
  )
}

/** While no host is there, what is to start on the unnamed one waits. */
const off = (host: string) => sessions.on(host)?.link !== 'live' && (!!host || sessions.link === 'live')

/** For an account's usage limits. */
export function agentMenu(host: string, agent: string, label: string): MenuItem[] {
  const disabled = off(host)
  const where = sessions.several ? ` on ${sessions.on(host)?.label}` : ''
  return join(
    [{ heading: `${label}${where}` }],
    [
      { label: `New conversation with ${label}`, icon: Plus, disabled, run: () => app.start('new', host, agent) },
      { label: 'Resume a conversation', icon: History, disabled, run: () => app.start('history', host) },
    ],
    [{ label: 'How usage is shown', icon: Palette, run: () => app.start('settings') }],
  )
}

export function hostMenu(host: string): MenuItem[] {
  const on = sessions.on(host)
  const where = sessions.several ? ` on ${on?.label}` : ''
  const disabled = off(host)
  return join([
    { label: `New conversation${where}`, icon: Plus, disabled, run: () => app.start('new', host) },
    { label: `New terminal${where}`, icon: SquareTerminal, disabled, run: () => app.newTerminal(host) },
  ], [{ label: 'Resume a conversation', icon: History, run: () => app.start('history', host) }])
}

function linkItems(target: Element): MenuItem[] {
  const href = target.closest('a[href]')?.getAttribute('href')
  if (!href) return []
  return [
    { label: 'Open link', icon: ExternalLink, run: () => void window.open(href, '_blank', 'noopener,noreferrer') },
    copying('Copy link address', () => href, Link),
  ]
}

/** On a touch screen the long press is the menu's, so selecting by hand is asked for here. */
const selecting = (node: Element): MenuItem => ({
  label: 'Select text', icon: TextSelect,
  run: () => {
    node.setAttribute('data-selectable', '')
    getSelection()?.selectAllChildren(node)
  },
})

/** Goes on from an earlier prompt in a second conversation, with the prompt to be edited. */
async function editInNewChat(s: Session, item: { id: string; text: string }) {
  try {
    const opened = sessions.put(s.host, await call<Session>('POST', `${path(s.id)}/branch`, { item: item.id }))
    localStorage.setItem(`draft:${opened.id}`, item.text)
    go(chat(opened.id))
    toast('The first chat stays. Files are not changed back.')
  } catch (error) {
    toast(`Not possible: ${reason(error)}`)
  }
}

/** What a paragraph is made of, from the inside out. */
const PART = 'li, p, pre, blockquote, td, th, h1, h2, h3, h4, h5, h6'

/** Answers a part of a message: what is selected, or the paragraph that was pressed. */
function quoting(target: Element, node: Element, selection: string): MenuItem | false {
  const part = target.closest<HTMLElement>(PART)
  const text = selection || (part && node.contains(part) ? part : (node as HTMLElement)).innerText
  return !!composer.quote && !!text.trim() && { label: selection ? 'Quote selection' : 'Quote', icon: TextQuote, selection: !!selection, run: () => composer.quote?.(text) }
}

/** `session`: the conversation it is in, when it can be gone on from there. */
export function messageMenu(item: Exclude<Item, ToolItem>, { target, selection, touch }: At, session?: Session): MenuItem[] {
  const node = target.closest('.answer, .user, .system') ?? target
  const selected = !!selection && copying('Copy selection', () => selection, Clipboard, { selection: true })
  const quote = quoting(target, node, selection)
  const select = touch && [selecting(node)]
  if (item.kind === 'user') {
    const said = words(item.text, item.images?.length)
    return join(
      [selected, quote],
      [copying('Copy prompt', () => said), !!composer.put && { label: 'Put into the composer', icon: Pencil, run: () => composer.put?.(said) }],
      !!session && [{ label: 'Edit in a new chat', icon: GitBranch, run: () => void editInNewChat(session, item) }],
      select,
    )
  }
  if (item.kind === 'system') return join([selected, quote], [copying('Copy message', () => item.text)], select)
  const code = target.closest('.code')?.querySelector('code')
  return join(
    linkItems(target),
    [selected, quote, !!code && copying('Copy code', () => code!.textContent!, Code)],
    [
      copying('Copy as Markdown', () => item.markdown),
      copying('Copy as plain text', () => {
        const text = node.cloneNode(true) as Element
        for (const button of text.querySelectorAll('button')) button.remove()
        return text.textContent!.trim()
      }, FileText),
    ],
    select,
  )
}

export function imageMenu(url: string, view?: () => void): MenuItem[] {
  return join(
    [!!view && { label: 'Open in viewer', icon: Maximize, run: view! }, // Browsers open no data: address in a tab
      !url.startsWith('data:') && { label: 'Open in a new tab', icon: ExternalLink, run: () => void window.open(url, '_blank', 'noopener') }],
    [
      { label: 'Copy image', icon: Copy, run: () => void copyImage(url) },
      {
        label: 'Download', icon: Download,
        run: () => Object.assign(document.createElement('a'), { href: url, download: '' }).click(),
      },
    ],
  )
}

/** `full` fetches what the stream cut short. */
export function stepMenu(
  item: ToolItem,
  { open, toggle, full, selection, touch, node }: { open: boolean; toggle: () => void; full: () => Promise<ToolItem>; selection: string; touch: boolean; node: Element },
): MenuItem[] {
  const got = async (read: (it: any) => string | undefined, cut?: boolean) => read(cut ? await full() : item) ?? ''
  const copies: (MenuItem | false)[] =
    item.kind === 'tool_call' ? [
      !!item.input && copying(item.name === 'Bash' ? 'Copy command' : 'Copy input', () => got((i) => (item.name === 'Bash' && item.summary && !i.input?.includes('\n') ? item.summary : i.input), item.inputTruncated), Code),
      !!item.output && copying('Copy output', () => got((i) => i.output, item.outputTruncated)),
    ]
    : item.kind === 'diff' ? [copying('Copy path', () => item.path, Folder), copying('Copy diff', () => got((i) => i.diff, item.diffTruncated))]
    : item.kind === 'shell' ? [copying('Copy command', () => item.command, Code), !!item.output && copying('Copy output', () => got((i) => i.output, item.outputTruncated))]
    : [copying('Copy text', () => item.text)]
  return join(
    [!!selection && copying('Copy selection', () => selection, Clipboard, { selection: true })],
    copies,
    [{ label: open ? 'Collapse' : 'Expand', icon: open ? ChevronsDownUp : ChevronsUpDown, run: toggle }],
    touch && open && [selecting(node)],
  )
}

export function panelMenu(
  panel: Panel,
  { shown, running, toggle, act }: { shown: boolean; running: boolean; toggle: () => void; act: (what: 'stop' | 'close') => void },
): MenuItem[] {
  return join(
    [{ heading: panel.title }],
    [{ label: shown ? 'Hide' : 'Open', icon: shown ? PanelBottomClose : PanelBottomOpen, run: toggle }],
    [panel.src !== undefined && copying('Copy path', () => panel.src!, Folder)],
    [
      running && { label: 'Stop', icon: Square, danger: true, confirm: 'Stop it?', run: () => act('stop') },
      // The only way to end and remove at once: the drawer has Stop first, then Remove
      { label: 'Remove', icon: Trash2, confirm: running ? 'Stop and remove it?' : undefined, run: () => act('close') },
    ],
  )
}

export function attachmentMenu(a: { name: string; path?: string; state: string }, { retry, remove }: { retry: () => void; remove: () => void }): MenuItem[] {
  return join(
    [{ heading: a.name }],
    [a.state === 'failed' && { label: 'Retry', icon: RotateCw, run: retry }, !!a.path && copying('Copy path', () => a.path!, Folder)],
    [{ label: 'Remove', icon: X, danger: true, run: remove }],
  )
}

/** Only with a selection: else the browser's menu, which can paste, is the better one. */
export function selectionMenu(selected: string, paste: (text: string) => void): MenuItem[] | undefined {
  if (!selected) return
  return [
    { label: 'Copy', icon: Copy, keys: 'Ctrl Shift C', selection: true, run: () => void copyText(selected) },
    ...(navigator.clipboard?.readText
      ? [{
        label: 'Paste', icon: Clipboard, selection: true,
        run: () => void navigator.clipboard.readText().then(paste, () => toast('This browser did not let the clipboard be read')),
      }]
      : []),
  ]
}
