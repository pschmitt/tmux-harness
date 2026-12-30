<script lang="ts">
  import { fade } from 'svelte/transition'
  import { untrack } from 'svelte'
  import { ChevronLeft, Layers, Square, Trash2, WrapText, X } from '@lucide/svelte'
  import PanelContent from './PanelContent.svelte'
  import PanelIcon from './PanelIcon.svelte'
  import PanelLog from './PanelLog.svelte'
  import PanelProgress from './PanelProgress.svelte'
  import TaskIcon from './TaskIcon.svelte'
  import TaskItems from './TaskItems.svelte'
  import TaskList from './TaskList.svelte'
  import { context } from './lib/menu.svelte'
  import { panelMenu } from './lib/menus'
  import { released } from './lib/sheet'
  import { panelPath, type PanelDock } from './lib/panels.svelte'
  import { ACTIVITY, outcome as endings, taskPath } from './lib/tasks'
  import { prefs } from './lib/prefs.svelte'
  import type { Session } from './lib/types'

  let { dock, session }: { dock: PanelDock; session: Session | undefined } = $props()
  let panel = $derived(dock.list(session).find((p) => p.paneId === dock.open))
  /** The drawer shows what runs beside the agent instead of a panel. */
  let activity = $derived(dock.open === ACTIVITY && !!session)
  let tasks = $derived(session?.tasks ?? [])
  let task = $derived(activity && dock.task ? tasks.find((t) => t.id === dock.task) : undefined)
  /** Only a subagent is still found when the session has forgotten it. */
  let talks = $derived(!task || task.kind === 'agent')

  // Forget a panel the agent closed, so that its pane id does not open the next one
  $effect(() => { if (session && dock.open && !panel && !activity) dock.open = undefined })

  // Long lines of a diff: folded on a phone, scrolled on a wide screen
  let wrap = $state(localStorage.getItem('diff-wrap') === null ? matchMedia('(max-width: 50rem)').matches : localStorage.getItem('diff-wrap') === 'true')
  /** The background tasks that ended are unfolded; lasts while one of them is looked at. */
  let finished = $state(false)
  function fold() {
    wrap = !wrap
    localStorage.setItem('diff-wrap', String(wrap))
  }

  // On a phone the system's back closes the panel first
  let opened = $derived(!!panel || activity)
  $effect(() => {
    if (!opened || !matchMedia('(max-width: 50rem)').matches) return
    if (!history.state?.panel) history.pushState({ ...history.state, panel: true }, '')
    const back = () => { if (!history.state?.panel) dock.open = undefined }
    addEventListener('popstate', back)
    return () => {
      removeEventListener('popstate', back)
      if (history.state?.panel) history.back()
    }
  })

  let box = $state<HTMLElement>()
  let scrim = $state<HTMLElement>()
  let beside = $state(false)
  /** Without room beside the conversation: a place of its own below or above it, if that is wanted. */
  let docked = $derived(opened && !beside && prefs.panelPlace !== 'sheet' ? prefs.panelPlace : undefined)
  /** Else the panel is a sheet over it. */
  let sheet = $derived(opened && !beside && !docked)
  /** The keyboard has left no room for it. */
  let short = $state(false)
  /** The sheet has its full height, not half of it. */
  let tall = $state(false)
  /** What the body says about itself, `+3 −1` of a diff. */
  let note = $state('')
  /** What the stream of a log knows before the session list does. */
  let live = $state.raw<{ running: boolean; exitStatus: number | null }>()
  let link = $state('')

  // Wide enough, the panel goes beside the conversation
  $effect(() => {
    const view = box?.parentElement
    if (!view) return
    const measure = () => {
      beside = view.clientWidth >= 52 * parseFloat(getComputedStyle(document.documentElement).fontSize)
      view.classList.toggle('beside', beside)
      short = view.clientHeight < 24 * parseFloat(getComputedStyle(document.documentElement).fontSize)
    }
    const resized = new ResizeObserver(measure)
    resized.observe(view)
    measure()
    return () => {
      resized.disconnect()
      view.classList.remove('beside')
    }
  })

  $effect(() => {
    const view = box?.parentElement
    view?.style.setProperty('--panel', `${dock.width}%`)
    return () => view?.style.removeProperty('--panel')
  })

  // The sheet has the focus, and nothing behind it takes one
  $effect(() => {
    const view = box?.parentElement
    if (!sheet || !view) return
    const behind = [...view.children].filter((e): e is HTMLElement => e instanceof HTMLElement && e !== box && e !== scrim)
    for (const e of behind) e.inert = true
    box!.focus({ preventScroll: true })
    return () => {
      for (const e of behind) e.inert = false
      tall = false
    }
  })

  // The sheet would hide what the agent has just asked
  let asked = $derived(session?.dialog?.id ?? session?.dialog?.question)
  let known: string | undefined
  $effect(() => {
    if (asked && asked !== known && untrack(() => sheet)) dock.open = undefined
    known = asked
  })

  /** There is more than what is shown: the way back to the list. */
  let more = $derived(dock.list(session).length + tasks.length > 1)

  /** One press away from the panel that is shown. */
  let others = $derived(docked ? dock.list(session).filter((p) => p !== panel) : [])

  let shown = $derived(panel?.paneId ?? `${dock.open} ${dock.task}`)
  $effect(() => {
    void shown
    note = link = ''
    live = undefined
    armed = false
  })

  let running = $derived(panel?.kind === 'log' && (live ?? panel).running)
  let outcome = $derived.by(() => {
    if (!panel || panel.kind !== 'log') return ''
    const { running, exitStatus } = live ?? panel
    return running ? 'Running' : exitStatus === 0 ? 'Done' : exitStatus === null ? 'Ended' : `Exit ${exitStatus}`
  })

  let armed = $state(false)
  $effect(() => {
    if (!armed) return
    const timer = setTimeout(() => (armed = false), 4000)
    return () => clearTimeout(timer)
  })
  /** Stop has just become Remove in the same place: a tap meant for Stop must not throw the output away. */
  let turned = $state(false)
  let pane = $derived(panel?.paneId)
  let was: string | undefined
  $effect(() => {
    if (running) return void (was = pane)
    armed = false
    if (!was || was !== pane) return void (was = undefined)
    was = undefined
    turned = true
    const timer = setTimeout(() => (turned = false), 1000)
    return () => {
      clearTimeout(timer)
      turned = false
    }
  })
  /** Ending what still runs is asked twice. */
  function stop() {
    if (!armed) return void (armed = true)
    armed = false
    void dock.act(session!.id, panel!.paneId, 'stop')
  }

  /** What is left is looked at next. */
  const remove = (pane: string) => dock.act(session!.id, pane, 'close', more ? ACTIVITY : undefined)

  /** The edge to the conversation. */
  function drag(event: PointerEvent) {
    const handle = event.currentTarget as HTMLElement
    const view = box!.parentElement!.getBoundingClientRect()
    handle.setPointerCapture(event.pointerId)
    const move = (e: PointerEvent) => dock.resize(((view.right - e.clientX) / view.width) * 100)
    const up = () => {
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('lostpointercapture', up)
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('lostpointercapture', up)
    event.preventDefault()
  }
  function nudge(event: KeyboardEvent) {
    const by = { ArrowLeft: 4, ArrowRight: -4 }[event.key]
    if (!by) return
    event.preventDefault()
    dock.resize(dock.width + by)
  }

  /** The edge between a docked panel and the conversation. */
  function stretch(event: PointerEvent & { currentTarget: HTMLElement }) {
    if (event.button) return
    const handle = event.currentTarget
    const view = box!.parentElement!.clientHeight
    const { height } = box!.getBoundingClientRect()
    const down = docked === 'top' ? 1 : -1
    let to = 100
    pulled = false
    handle.setPointerCapture(event.pointerId)
    const move = (e: PointerEvent) => {
      const by = (e.clientY - event.clientY) * down
      if (!pulled && Math.abs(by) < 6) return
      pulled = true
      tall = false
      to = ((height + by) / view) * 100
      dock.heighten(to)
    }
    const up = () => {
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('lostpointercapture', up)
      setTimeout(() => (pulled = false))
      // Pushed together
      if (to < 12) dock.dismiss()
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('lostpointercapture', up)
  }

  /** How far down the sheet was when it was let go to close. */
  let left = 0
  /** The press at the bar was a pull and not a tap. */
  let pulled = false
  /** The sheet goes along with a finger at its bar or header. */
  function pull(event: PointerEvent) {
    if (!sheet || event.button) return
    const grip = event.currentTarget as HTMLElement
    const { height } = box!.getBoundingClientRect()
    const view = box!.parentElement!.clientHeight
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
    // As in the style below
    const half = view * 0.55
    const full = view - 3.5 * rem
    let dy = 0
    const press = { y: event.clientY, at: event.timeStamp }
    const trail = [press]
    pulled = false
    const put = (y: number) => {
      box!.style.height = y < 0 ? `${Math.min(full, height - y)}px` : ''
      box!.style.translate = y > 0 ? `0 ${y}px` : ''
      box!.style.clipPath = y > 0 ? `inset(-2rem 0 ${y}px)` : ''
      if (scrim) scrim.style.opacity = y > 0 ? String(1 - y / height) : ''
    }
    const move = (e: PointerEvent) => {
      dy = e.clientY - event.clientY
      trail.push({ y: e.clientY, at: e.timeStamp })
      if (!pulled) {
        if (Math.hypot(dy, e.clientX - event.clientX) < 8) return
        // Sideways is not ours
        if (Math.abs(e.clientX - event.clientX) > Math.abs(dy)) return off()
        pulled = true
        grip.setPointerCapture(event.pointerId)
        box!.style.transition = 'none'
      }
      put(dy)
    }
    const off = () => {
      removeEventListener('pointermove', move)
      removeEventListener('pointerup', up)
      removeEventListener('pointercancel', cancel)
    }
    const settle = () => {
      if (!box) return
      box.style.transition = ''
      put(0)
    }
    const cancel = () => {
      off()
      if (pulled) settle()
    }
    const up = (e: PointerEvent) => {
      off()
      if (!pulled) return
      // After the click that follows
      setTimeout(() => (pulled = false))
      // How fast it is at the end counts, not how long it was held before
      const from = trail.filter((t) => e.timeStamp - t.at >= 100).at(-1) ?? press
      const speed = (e.clientY - from.y) / Math.max(16, e.timeStamp - from.at)
      const to = released({ dy, speed, height, half, full })
      if (to === 'close') {
        left = Math.max(0, dy)
        return dock.dismiss()
      }
      tall = to === 'full'
      settle()
    }
    // A mouse can leave the bar before it is taken
    addEventListener('pointermove', move)
    addEventListener('pointerup', up)
    addEventListener('pointercancel', cancel)
  }
  const still = () => matchMedia('(prefers-reduced-motion: reduce)').matches
  /** Down and out, from where a finger left it. */
  function away(node: HTMLElement) {
    const sheetWas = node.classList.contains('sheet')
    const from = left
    left = 0
    const height = node.offsetHeight
    const y = (u: number) => from + u * (height - from)
    return { duration: !sheetWas || still() ? 0 : 200, css: (_: number, u: number) => `translate: 0 ${y(u)}px; clip-path: inset(-2rem 0 ${y(u)}px)` }
  }
  function onkeydown(event: KeyboardEvent) {
    // The image viewer closes itself
    if (event.key !== 'Escape' || event.defaultPrevented || (event.target as Element).closest('dialog')) return
    event.preventDefault()
    dock.dismiss()
  }
</script>

{#if panel || activity}
  {#if sheet}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="scrim" bind:this={scrim} onclick={() => dock.dismiss()} out:fade={{ duration: still() ? 0 : 200 }}></div>
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <section class={['drawer', docked, { beside, docked, sheet: !beside && !docked, tall, short, several: others.length }]} style:--share={docked && `${tall ? 80 : dock.height}%`} bind:this={box} tabindex="-1" role={sheet ? 'dialog' : undefined} aria-modal={sheet || undefined} out:away|global aria-label={panel ? `Panel: ${panel.title}` : dock.task ? `Background task: ${task?.label ?? 'Subagent'}` : 'Panels and background tasks'} {onkeydown}>
    {#if beside}
      <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
      <div
        class="edge" role="separator" tabindex="0" aria-label="Size of the panel" aria-orientation="vertical"
        aria-valuemin={20} aria-valuemax={75} aria-valuenow={dock.width} onpointerdown={drag} onkeydown={nudge}
      ></div>
    {:else}
      <button class="plain grip" aria-label={tall ? 'Half height' : 'Full height'} onpointerdown={docked ? stretch : pull} onclick={() => { if (!pulled) tall = !tall }}></button>
    {/if}
    {#if panel}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <header onpointerdown={pull} {@attach context(() => panelMenu(panel!, {
      shown: true, running, toggle: () => dock.dismiss(), act: (what) => void dock.act(session!.id, panel!.paneId, what),
    }))}>
      {#if more}<button class="plain icon up" aria-label="All panels and tasks" title="All panels and tasks" onclick={() => dock.show()}><ChevronLeft /></button>{/if}
      <PanelIcon kind={panel.kind} />
      <h3 title={panel.src ?? panel.title}>{panel.title}</h3>
      {#if note}<span class="note">{note}</span>{/if}
      {#if outcome}<span class={['outcome', { running, failed: !running && outcome !== 'Done' }]}>{outcome}</span>{/if}
      {#if link}<span class="note">{link}</span>{/if}
      {#if others.length}
        <span class="others">
          {#each others as other (other.paneId)}
            <button class="plain icon" aria-label="Panel: {other.title}" title={other.title} onclick={() => dock.look(other.paneId)}><PanelIcon kind={other.kind} /></button>
          {/each}
        </span>
      {/if}
      <span class="buttons">
        {#if panel.kind === 'diff'}
          <button class="plain icon wrap" aria-label="Wrap lines" title="Wrap long lines" aria-pressed={wrap} onclick={fold}><WrapText /></button>
        {/if}
        <!-- One button that ends something: the command while it runs, then what is left of it. X only hides; the sheet is swiped away -->
        {#if running}
          <button class={['plain', 'end', 'danger', { armed }]} title="Send Ctrl-C to the command; its output stays" onclick={stop}>
            <Square fill="currentColor" /><span>{armed ? 'Stop it?' : 'Stop'}</span>
          </button>
        {:else}
          <button class="plain end" title="Remove this panel and its pane" disabled={turned} onclick={() => void remove(panel!.paneId)}>
            <Trash2 /><span>Remove</span>
          </button>
        {/if}
        {#if !sheet}<button class="plain icon" title="Hide (Esc)" aria-label="Hide the panel" onclick={() => dock.dismiss()}><X /></button>{/if}
      </span>
    </header>
    {:else}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <header onpointerdown={pull}>
      {#if dock.task}
        <button class="plain icon up" aria-label="All panels and tasks" title="All panels and tasks" onclick={() => dock.show()}><ChevronLeft /></button>
        <TaskIcon kind={task?.kind ?? 'agent'} />
        <h3 title={task?.label}>{task?.label ?? 'Subagent'}</h3>
        {#if task?.detail}<span class="note detail">{task.detail}</span>{/if}
        {#if task}<span class={['outcome', { running: task.status === 'running', failed: task.status === 'failed', stopped: task.status === 'killed' }]}>{endings[task.status]}</span>{/if}
        {#if link}<span class="note">{link}</span>{/if}
      {:else}
        <Layers />
        <h3>Panels and tasks</h3>
      {/if}
      {#if !sheet}<span class="buttons"><button class="plain icon" title="Hide (Esc)" aria-label="Hide the list" onclick={() => dock.dismiss()}><X /></button></span>{/if}
    </header>
    {/if}
    <div class="body">
      {#key shown}
        {#if !panel}
          {#if !dock.task}
            <TaskList panels={dock.list(session)} {tasks} bind:finished onopen={(id) => dock.show(id)} onpanel={(pane) => dock.look(pane)} onact={(pane, what) => void dock.act(session!.id, pane, what)} />
          {:else if talks}
            <TaskItems conversation={session!.id} id={dock.task} {task} onlink={(l) => (link = l)} />
          {:else}
            <PanelLog path={taskPath(session!.id, dock.task, 'stream')} onlink={(l) => (link = l)} />
          {/if}
        {:else if panel.kind === 'log'}
          <PanelLog path={panelPath(session!.id, panel.paneId, 'stream')} onstatus={(s) => (live = s)} onlink={(l) => (link = l)} />
        {:else if panel.kind === 'progress'}
          <PanelProgress {panel} />
        {:else}
          <PanelContent conversation={session!.id} {panel} {wrap} onnote={(n) => (note = n)} />
        {/if}
      {/key}
    </div>
  </section>
{/if}

<style>
  .drawer:focus { outline: none; }
  .drawer { display: flex; flex-direction: column; }
  /* A sheet over the conversation, or a column beside it. The heights are also in pull() */
  .drawer.sheet { position: absolute; z-index: 6; inset: auto 0 0; height: 55%; max-width: 54rem; margin-inline: auto; overflow: hidden; border: 1px solid var(--edge); border-bottom: 0; border-radius: 24px 24px 0 0; background: var(--solid); box-shadow: var(--shadow); transition: height 0.3s var(--spring), translate 0.3s var(--spring), clip-path 0.3s var(--spring); animation: rise 0.3s cubic-bezier(0.2, 0, 0, 1); }
  .drawer.tall:not(.beside) { height: calc(100% - 3.5rem); }
  .drawer.beside { position: relative; min-height: 0; min-width: 0; padding: 0 0.75rem 0.75rem 0; animation: slide 0.42s var(--spring); }
  /* A place of its own: between the header and the messages, or between them and the prompt */
  .drawer.docked { --in: 0.5rem; position: relative; flex: 0 1 var(--share); min-height: 0; background: var(--solid); border-block: 1px solid var(--edge); }
  .drawer.docked.short { display: none; }
  .drawer.docked header { padding: 0 0.6rem 0.4rem 1.1rem; border: 0; border-radius: 0; }
  .drawer.docked .body { border-width: 1px 0 0; border-radius: 0; box-shadow: none; }
  .drawer.docked .grip { justify-content: center; }
  .drawer.top .grip { order: 1; }
  .drawer.top header { padding-top: 0.4rem; }
  .docked.several h3 { min-width: 5rem; }
  .docked.several .note { display: none; }
  .others { display: flex; flex-shrink: 9; gap: 0.15rem; min-width: 2.25rem; overflow-x: auto; scrollbar-width: none; }
  .others button { flex: none; width: 2.25rem; min-height: 2.25rem; padding: 0; }
  .others :global(.kind) { width: 1.7rem; height: 1.7rem; border-radius: 9px; }
  .several .end:not(.armed) span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .scrim { position: absolute; z-index: 5; inset: 0; background: oklch(0.12 0.02 var(--hue) / 0.5); animation: dim 0.3s; }
  @keyframes dim { from { opacity: 0; } }
  @keyframes rise { from { translate: 0 100%; clip-path: inset(-2rem 0 100%); } to { translate: 0 0; clip-path: inset(-2rem 0 0); } }
  @keyframes slide { from { opacity: 0; transform: translateX(1.5rem); } }

  .edge { position: absolute; top: 0; bottom: 0; left: -0.7rem; display: grid; place-items: center; width: 0.7rem; border-radius: 6px; cursor: ew-resize; touch-action: none; }
  .edge::after { content: ''; width: 4px; height: 2.75rem; border-radius: 2px; background: var(--edge); transition: background 0.15s, scale 0.3s var(--spring); }
  .edge:is(:hover, :focus-visible)::after { background: var(--link); scale: 1 1.3; }
  .grip { flex: none; width: 100%; min-height: 1.5rem; height: 1.5rem; padding: 0; border: 0; border-radius: 0; cursor: grab; touch-action: none; }
  .grip:hover:not(:disabled) { background: none; }
  .grip::after { content: ''; width: 2.25rem; height: 4px; border-radius: 2px; background: var(--quiet); }

  header { display: flex; align-items: center; gap: 0.6rem; padding: 0.3rem 0.35rem 0.3rem 0.9rem; border: 1px solid var(--edge); border-bottom: 0; border-radius: 16px 16px 0 0; background: var(--solid); }
  .drawer.sheet { --in: 0.5rem; }
  .drawer.sheet header { padding: 0 0.6rem 0.4rem 1.1rem; border: 0; border-radius: 0; }
  .drawer.sheet header { touch-action: none; }
  .beside header { margin-top: 0.75rem; }
  @media (prefers-reduced-motion: reduce) { .drawer.sheet, .drawer.beside, .scrim { transition: none; animation: none; } }
  header > :global(svg) { color: var(--quiet); }
  header > :global(.kind) { width: 1.8rem; height: 1.8rem; border-radius: 9px; }
  h3 { min-width: 0; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 0.98rem; }
  .note { color: var(--quiet); font-size: 0.86rem; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .outcome { --state: var(--done); padding: 0.05rem 0.6rem; border-radius: 999px; background: color-mix(in oklab, var(--state) 18%, transparent); color: var(--state); font-size: 0.82rem; font-weight: 650; white-space: nowrap; }
  .outcome.running { --state: var(--running); }
  .outcome.failed { --state: var(--failed); }
  .outcome.stopped { --state: var(--quiet); }
  .up { flex: none; width: 2.25rem; min-height: 2.25rem; margin-left: -0.6rem; padding: 0; }
  .note.detail { overflow: hidden; text-overflow: ellipsis; }
  .buttons { display: flex; gap: 0.15rem; margin-left: auto; }
  .buttons button { min-height: 2.25rem; padding: 0 0.6rem; font-size: 0.9rem; white-space: nowrap; }
  .buttons button.icon { width: 2.25rem; padding: 0; }
  .buttons button.armed { border-color: var(--failed); background: color-mix(in oklab, var(--failed) 18%, transparent); color: var(--failed); font-weight: 650; }
  .buttons button.wrap[aria-pressed='true'] { color: var(--link); }
  .body { display: flex; flex-direction: column; flex: 1; min-height: 0; overflow: hidden; border: 1px solid var(--edge); border-radius: 0 0 16px 16px; background: var(--well); box-shadow: var(--shadow); }
  .drawer.sheet .body { border-width: 1px 0 0; border-radius: 0; box-shadow: none; }

  /* The view it sits in: two columns when there is room */
  :global(main article.beside) { display: grid; grid-template-columns: minmax(0, 1fr) var(--panel, 46%); grid-template-rows: auto minmax(0, 1fr) auto; }
  :global(main article.beside > header) { grid-column: 1 / -1; }
  :global(main article.beside > .scroll) { grid-area: 2 / 1; }
  :global(main article.beside > footer) { grid-area: 3 / 1; max-height: 60dvh; min-width: 0; }
  :global(main article.beside > .rail) { display: none; }
  :global(main article.beside > .drawer) { grid-area: 2 / 2 / 4 / 3; }

  :global(main article:has(> .drawer.top) > header) { order: -2; }
  :global(main article > .drawer.top) { order: -1; }

  @media (max-width: 50rem) {
    header { gap: 0.45rem; }
    .note.detail { display: none; }
  }
</style>
