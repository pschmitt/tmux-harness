<script lang="ts">
  import { ArrowDown, ChevronLeft, Folder, Server, SquareTerminal, X } from '@lucide/svelte'
  import { onMount, tick, untrack } from 'svelte'
  import { cubicOut } from 'svelte/easing'
  import AgentMark from './AgentMark.svelte'
  import StateIcon from './StateIcon.svelte'
  import Composer from './Composer.svelte'
  import Controls from './Controls.svelte'
  import DialogCard from './DialogCard.svelte'
  import DropTarget from './DropTarget.svelte'
  import ImageViewer, { setViewer } from './ImageViewer.svelte'
  import Message from './Message.svelte'
  import PanelChips from './PanelChips.svelte'
  import PanelDrawer from './PanelDrawer.svelte'
  import Work from './Work.svelte'
  import { call, reason, session as path } from './lib/api'
  import { daemon, hostOf, windowKey } from './lib/hosts'
  import { Conversation } from './lib/conversation.svelte'
  import { moving } from './lib/move.svelte'
  import { PanelDock } from './lib/panels.svelte'
  import { motion } from './lib/prefs.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { blocks, lasting, shortPath } from './lib/timeline'
  import { toast } from './lib/toasts.svelte'
  import { tray } from './lib/uploads.svelte'
  import type { Session } from './lib/types'

  let { id, onreplaced, onclosed, onopen }: {
    id: string
    onreplaced: (now: string) => void
    onclosed: () => void
    onopen: (id: string) => void
  } = $props()

  // The parent makes a new view for each id
  const talk = untrack(() => new Conversation(id, (now) => onreplaced(now)))
  onMount(() => {
    // The dialog card and the keyboard of a phone take room from the messages
    const resized = new ResizeObserver(() => { if (atEnd) toEnd() })
    resized.observe(scroller)
    return () => {
      resized.disconnect()
      talk.close()
    }
  })

  const panels = new PanelDock()
  let viewed = $state.raw('')
  setViewer((image) => (viewed = image.url))
  let images = $derived([...new Map(talk.items.flatMap((i) => ('images' in i ? (i.images ?? []) : [])).map((i) => [i.url, i])).values()])

  let session = $derived(sessions.find(id))
  $effect(() => { if (session) talk.listed() })
  let phase = $derived(talk.pane?.state ?? session?.state)
  let dialog = $derived(talk.pane ? talk.pane.dialog : session?.dialog)
  let list = $derived(blocks(talk.items))
  let host = $derived(sessions.on(hostOf(id)))
  let ended = $derived(host?.link === 'live' && !session)

  let scroller: HTMLElement
  let atEnd = $state.raw(true)
  let asking: HTMLDialogElement
  let closing = $state.raw(false)

  /** An answer is on its way; the session still says it waits for one. */
  let answered = $state.raw(false)

  function toEnd() {
    atEnd = true
    scroller?.scrollTo({ top: scroller.scrollHeight })
  }
  let top = 0
  /** Only going up leaves the end: an image that grew below may be noticed here first. */
  function scrolled() {
    const up = scroller.scrollTop < top
    top = scroller.scrollTop
    if (up || !atEnd) measure()
  }
  function measure() {
    atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80
  }
  $effect(() => {
    void [talk.items, talk.outgoing.length, dialog, talk.pane, phase]
    if (untrack(() => atEnd)) void tick().then(toEnd)
  })

  let now = $state(Date.now() / 1000)
  $effect(() => {
    if (phase !== 'working') return
    const timer = setInterval(() => (now = Date.now() / 1000), 1000)
    return () => clearInterval(timer)
  })
  let since = $derived(phase === 'working' && session?.state === 'working' ? session.since : undefined)

  /** What comes in while one watches rises in; a page of old messages is just there. */
  let settled = false
  $effect(() => {
    if (talk.loading) return
    const timer = setTimeout(() => (settled = true), 300)
    return () => clearTimeout(timer)
  })
  const rise = (_: Element) => ({
    duration: settled && atEnd && !talk.loadingOlder ? motion(380) : 0,
    easing: cubicOut,
    css: (t: number, u: number) => `opacity: ${t}; transform: translateY(${u * 18}px)`,
  })

  let prompts = $derived(list.flatMap((b) => (b.type === 'item' && b.item.kind === 'user' ? [{ id: b.id, text: b.item.text }] : [])).slice(-40))
  function jump(to: string) {
    scroller.querySelector(`[data-block="${CSS.escape(to)}"]`)?.scrollIntoView({ block: 'start', behavior: motion(1) ? 'smooth' : 'auto' })
  }

  async function older() {
    const before = scroller.scrollHeight - scroller.scrollTop
    try {
      await talk.loadOlder()
      await tick()
      scroller.scrollTop = scroller.scrollHeight - before
    } catch (error) {
      toast(reason(error))
    }
  }

  async function respond(action: string, more?: object) {
    answered = true
    setTimeout(() => (answered = false), 4000)
    try {
      await talk.respond(action, more)
    } catch (error) {
      toast(reason(error))
    }
  }

  async function close() {
    closing = true
    try {
      const closed = await call<{ resume?: string; label: string }>('POST', `${path(id)}/close`)
      sessions.remove(id)
      const { resume } = closed
      toast(`Closed ${closed.label}`, resume ? { label: 'Reopen', run: () => void reopen(resume) } : undefined)
      onclosed()
    } catch (error) {
      toast(`Not closed: ${reason(error)}`)
    } finally {
      closing = false
      asking?.close()
    }
  }

  async function reopen(token: string) {
    try {
      const back = sessions.put(hostOf(id), await call<Session>('POST', daemon(hostOf(id), 'sessions/resume'), { token }))
      onopen(back.id)
    } catch (error) {
      toast(`Not reopened: ${reason(error)}`)
    }
  }
</script>

{#if viewed}<ImageViewer {images} first={viewed} onclose={() => (viewed = '')} />{/if}

<article>
  {#if session}<DropTarget tray={tray(id)} />{/if}
  <header class={phase}>
    <a class="back" href="#/" aria-label="All conversations"><ChevronLeft /></a>
    {#if session}<AgentMark agent={session.agent} color={session.color} />{/if}
    <div class="about">
      <h2>{session?.title || session?.windowName || 'Conversation'}</h2>
      <p>
        {#if sessions.several}<span><Server />{host?.label}</span>{/if}
        {#if session}
          <button class="window" title="Move this window" onclick={() => moving.start(session!)}><SquareTerminal />{session.tmuxSessionName || session.tmuxSession}:{session.windowIndex} {session.windowName}</button>
          <span><Folder />{shortPath(session.cwd)}</span>
        {:else if ended}<span>No longer in tmux</span>{:else if host?.problem}<span>{host.problem}</span>{/if}
      </p>
    </div>
    {#if phase}<span class="state"><StateIcon state={phase} />{talk.pane?.compacting ? 'Compacting' : ''}</span>{/if}
    {#if session?.windowId}<a class="to-terminal" href="#/t/{windowKey(session.windowId)}" title="Open the terminal of this window"><SquareTerminal /><span>Terminal</span></a>{/if}
    {#if session}<button class="plain close" title="Close this conversation" onclick={() => asking.showModal()}><X /><span>Close</span></button>{/if}
  </header>

  <div class="scroll" bind:this={scroller} onscroll={scrolled} ontogglecapture={measure} onloadcapture={() => { if (atEnd) toEnd() }}>
    <div class="column">
      {#if talk.older !== undefined}
        <button class="plain older" disabled={talk.loadingOlder} onclick={older}>{talk.loadingOlder ? 'Loading' : 'Show earlier messages'}</button>
      {/if}
      {#each list as block (block.id)}
        <div class="block" data-block={block.id} in:rise>
          {#if block.type === 'work'}
            <Work items={block.items} conversation={id} />
          {:else}
            <Message item={block.item} />
          {/if}
        </div>
      {:else}
        {#if !talk.problem}<p class="quiet">{talk.loading ? 'Loading the conversation.' : 'Nothing said yet. Write the first prompt below.'}</p>{/if}
      {/each}
      {#each talk.outgoing as out (out.id)}
        <div class="outgoing" in:rise>
          {#if out.files?.length}
            <div class="sent-files">
              {#each out.files as file (file.key)}
                {#if file.thumb}<img src={file.thumb} alt={file.name} />{:else}<span>{file.name}</span>{/if}
              {/each}
            </div>
          {/if}
          <p>{out.text}</p>
          <small class={{ problem: out.state === 'unsure' }}>
            {out.state === 'sending' ? (out.note ?? 'Sending')
              : out.state === 'queued' ? 'Queued until the agent finishes this turn'
              : out.state === 'unsure' ? `It may have arrived: ${out.note}` : 'Sent'}
          </small>
          {#if out.state === 'unsure'}<button class="plain" onclick={() => talk.drop(out.id)}>Dismiss</button>{/if}
        </div>
      {/each}
      {#if phase === 'working' && !talk.loading}
        <div class="busy">
          <svg viewBox="0 0 44 24" aria-hidden="true"><path d="M2 4C22 4 22 12 42 12" /><path d="M2 12H42" /><path d="M2 20C22 20 22 12 42 12" /></svg>
          <span>{talk.pane?.compacting ? 'Compacting' : 'Working'}{since ? ` for ${lasting(now - since)}` : ''}</span>
        </div>
      {/if}
      {#if talk.pane?.paneError}<p class="problem">{talk.pane.paneError}</p>{/if}
      {#if talk.problem}<p class="problem" role="alert">{talk.problem}</p>{/if}
    </div>
  </div>
  {#if prompts.length > 2}
    <div class="rail">
      {#each prompts as prompt (prompt.id)}
        <button class="plain" aria-label="Jump to: {prompt.text.slice(0, 80)}" onclick={() => jump(prompt.id)}><span>{prompt.text.slice(0, 120)}</span></button>
      {/each}
    </div>
  {/if}

  <PanelDrawer dock={panels} {session} />

  {#if session}
    <footer>
      {#if !atEnd}<button class="latest" onclick={toEnd}><ArrowDown />Go to latest</button>{/if}
      {#if dialog}
        {#key dialog.id ?? dialog.question}
          <DialogCard {dialog} onrespond={respond} />
        {/key}
      {:else if talk.pane?.modal}
        <div class="modal">
          <span>A menu is open in the terminal: {talk.pane.modal}</span>
          <button onclick={() => respond('escape')}>Close the menu</button>
        </div>
      {/if}
      <PanelChips dock={panels} {session} />
      <Composer {talk} {session} working={phase === 'working'} blocked={!!dialog || !!talk.pane?.modal} {answered} onrespond={respond} onsend={toEnd} />
      <Controls {session} {phase} />
    </footer>
  {/if}
</article>

<dialog bind:this={asking}>
  <h2>Close this conversation?</h2>
  <p>The agent ends and its tmux pane closes{phase === 'working' ? ', although it is still working' : ''}. You can reopen it later from History.</p>
  <div class="actions">
    <button onclick={() => asking.close()}>Keep open</button>
    <button class="danger" disabled={closing} onclick={close}>Close conversation</button>
  </div>
</dialog>

<style>
  article { position: relative; display: flex; flex-direction: column; height: 100%; }
  header { display: flex; align-items: center; gap: 0.85rem; padding: 0.8rem 0.9rem 0.8rem 1.25rem; border-bottom: 1px solid var(--edge); }
  .back { display: none; color: inherit; font-size: 1.4rem; }
  .about { flex: 1; min-width: 0; }
  h2 { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 1.18rem; line-height: 1.35; }
  .about p { display: flex; gap: 1.1rem; overflow: hidden; color: var(--quiet); font-size: 0.875rem; white-space: nowrap; }
  .about p span { display: inline-flex; align-items: center; gap: 0.35rem; }
  .window { display: inline-flex; align-items: center; gap: 0.35rem; min-height: 0; padding: 0; border: 0; border-radius: 6px; background: none; font-family: var(--mono); }
  .window:hover { color: var(--link); }
  .to-terminal { display: inline-flex; align-items: center; justify-content: center; gap: 0.5rem; min-height: 2.5rem; padding: 0 0.95rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--raised); color: inherit; text-decoration: none; }
  .to-terminal:hover { border-color: color-mix(in oklab, var(--link) 60%, transparent); }
  .state { display: inline-flex; align-items: center; gap: 0.4rem; color: var(--state); font-size: 0.92rem; font-weight: 650; white-space: nowrap; }
  .state :global(svg) { width: 1.6rem; height: 1.6rem; }
  .scroll { flex: 1; min-height: 0; overflow-y: auto; overflow-anchor: none; mask: linear-gradient(transparent, #000 1.25rem calc(100% - 1.5rem), transparent); }
  .column { display: grid; grid-template-columns: minmax(0, 1fr); gap: 1.3rem; max-width: 54rem; margin-inline: auto; padding: 1.75rem 1.5rem 2rem; }
  .block { position: relative; display: grid; grid-template-columns: minmax(0, 1fr); gap: 0.5rem; scroll-margin-top: 1.5rem; }
  .older { justify-self: center; color: var(--link); }
  .outgoing { justify-self: end; max-width: 85%; padding: 0.7rem 1.1rem; border: 1.5px dashed color-mix(in oklab, var(--link) 60%, transparent); border-radius: 20px 20px 6px 20px; }
  .sent-files { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 0.4rem; margin-block: 0.15rem 0.35rem; font-size: 0.875rem; }
  .sent-files img { width: 3.5rem; height: 3.5rem; border-radius: 10px; object-fit: cover; }
  .sent-files span { padding: 0.1rem 0.6rem; border: 1px solid var(--edge); border-radius: 8px; overflow-wrap: anywhere; }
  .outgoing p { white-space: pre-wrap; overflow-wrap: anywhere; }
  .outgoing small { color: var(--quiet); font-size: 0.875rem; }
  .outgoing small.problem { color: var(--failed); }

  /* Signals on the wires of the logo while the agent works */
  .busy { display: flex; align-items: center; gap: 0.75rem; color: var(--quiet); font-variant-numeric: tabular-nums; }
  .busy svg { width: 2.75rem; height: 1.5rem; fill: none; stroke-width: 2.5; stroke-linecap: round; stroke-dasharray: 10 14; }
  .busy path { animation: run 0.9s linear infinite; }
  .busy path:nth-child(1) { stroke: var(--blue); }
  .busy path:nth-child(2) { stroke: var(--yellow); animation-duration: 1.3s; }
  .busy path:nth-child(3) { stroke: var(--done); animation-duration: 1.1s; }
  @keyframes run { to { stroke-dashoffset: -24; } }

  /* One tick for each prompt; it says which when pointed at */
  .rail { position: absolute; top: 50%; right: 0.35rem; display: none; max-height: 60%; translate: 0 -50%; }
  .rail button { position: relative; justify-content: flex-end; width: 1.75rem; min-height: 0.7rem; height: 0.7rem; padding: 0 0.3rem; border: 0; }
  .rail button:hover:not(:disabled) { background: none; }
  .rail button::after { content: ''; width: 0.7rem; height: 3px; border-radius: 2px; background: var(--quiet); opacity: 0.5; transition: width 0.3s var(--spring), background 0.15s, opacity 0.15s; }
  .rail button:is(:hover, :focus-visible)::after { width: 1.3rem; background: var(--link); opacity: 1; }
  .rail span { position: absolute; right: 2.1rem; width: max-content; max-width: 22rem; padding: 0.45rem 0.8rem; overflow: hidden; border: 1px solid var(--edge); border-radius: 12px; background: var(--raised); box-shadow: var(--shadow); text-overflow: ellipsis; white-space: nowrap; font-size: 0.9rem; opacity: 0; visibility: hidden; transition: opacity 0.15s; }
  .rail button:is(:hover, :focus-visible) span { opacity: 1; visibility: visible; }
  @media (min-width: 75rem) { .rail { display: grid; align-content: center; } }

  footer { position: relative; display: grid; gap: 0.6rem; width: 100%; max-width: 54rem; max-height: 75%; margin-inline: auto; padding: 0.25rem 1.5rem 0.6rem; }
  .latest { position: absolute; top: -3.2rem; left: 50%; border-radius: 999px; box-shadow: var(--shadow); translate: -50% 0; }
  .modal { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0.5rem; color: var(--waiting); }
  @media (max-width: 50rem) {
    .back { display: grid; place-content: center; width: 2.5rem; height: 2.5rem; margin: 0 -0.5rem 0 -0.25rem; }
    header { gap: 0.6rem; padding: 0.6rem 0.5rem 0.6rem 0.75rem; }
    .about p span:nth-child(n + 2) { display: none; }
    .close span, .to-terminal span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
    .close, .to-terminal { width: 2.5rem; padding: 0; }
    .column { padding-inline: 1rem; }
    footer { padding-inline: 0.75rem; }
  }
</style>
