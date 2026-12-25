<script lang="ts">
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
  let beside = $state(false)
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
      // For what floats above the input
      view.style.setProperty('--drawer', `${box!.offsetHeight}px`)
    }
    const resized = new ResizeObserver(measure)
    resized.observe(view)
    resized.observe(box!)
    measure()
    return () => {
      resized.disconnect()
      view.classList.remove('beside')
      view.style.removeProperty('--drawer')
    }
  })

  $effect(() => {
    const view = box?.parentElement
    view?.style.setProperty('--panel', `${dock.width}%`)
    return () => view?.style.removeProperty('--panel')
  })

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

  let side = $derived(beside ? ('width' as const) : ('height' as const))
  function drag(event: PointerEvent) {
    if (!beside && event.pointerType !== 'mouse') return pull(event, true)
    const handle = event.currentTarget as HTMLElement
    const view = box!.parentElement!.getBoundingClientRect()
    const end = box!.getBoundingClientRect()
    handle.setPointerCapture(event.pointerId)
    const move = (e: PointerEvent) =>
      dock.resize(side, beside ? ((view.right - e.clientX) / view.width) * 100 : ((end.bottom - e.clientY) / view.height) * 100)
    const up = () => {
      handle.removeEventListener('pointermove', move)
      handle.removeEventListener('lostpointercapture', up)
    }
    handle.addEventListener('pointermove', move)
    handle.addEventListener('lostpointercapture', up)
    event.preventDefault()
  }
  /** A finger at the bar or the title takes the drawer along, down and away. */
  function pull(event: PointerEvent, bar: boolean) {
    const grip = event.currentTarget as HTMLElement
    const sheet = box!
    const { height } = sheet.getBoundingClientRect()
    const view = sheet.parentElement!.clientHeight
    // As its min-height, which a browser does not work out
    const least = Math.min(13 * parseFloat(getComputedStyle(document.documentElement).fontSize), view * 0.4)
    let dy = 0
    let taken = false
    let trail: { y: number; at: number }[] = []
    const put = (y: number) => {
      sheet.style.translate = y ? `0 ${y}px` : ''
      // What is below stays free
      sheet.style.clipPath = y ? `inset(-2rem -2rem ${y}px)` : ''
    }
    const move = (e: PointerEvent) => {
      dy = e.clientY - event.clientY
      // How fast it is at the end counts, not how long it was held before
      trail = [...trail.filter((t) => e.timeStamp - t.at < 100), { y: e.clientY, at: e.timeStamp }]
      if (!taken) {
        if (Math.abs(dy) < 8) return
        // Sideways is not ours
        if (Math.abs(e.clientX - event.clientX) > Math.abs(dy)) return off()
        taken = true
        grip.setPointerCapture(event.pointerId)
        sheet.style.transition = 'none'
      }
      if (bar && dy < 0) dock.resize('height', ((height - dy) / view) * 100)
      put(Math.max(0, dy))
    }
    const off = () => {
      grip.removeEventListener('pointermove', move)
      grip.removeEventListener('pointerup', up)
      grip.removeEventListener('pointercancel', cancel)
    }
    const settle = () => {
      sheet.style.transition = ''
      put(0)
    }
    const cancel = () => {
      off()
      if (taken) settle()
    }
    const speed = (e: PointerEvent) => {
      const from = trail.find((t) => e.timeStamp - t.at < 100)
      return from ? (e.clientY - from.y) / Math.max(16, e.timeStamp - from.at) : 0
    }
    const up = (e: PointerEvent) => {
      off()
      if (!taken) return
      const what = dy > 0 ? released({ dy, speed: speed(e), height, least }, bar) : 'back'
      if (what === 'size') dock.resize('height', ((height - dy) / view) * 100)
      if (what !== 'close') return settle()
      sheet.style.transition = ''
      put(height)
      setTimeout(() => dock.dismiss(), matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 180)
    }
    grip.addEventListener('pointermove', move)
    grip.addEventListener('pointerup', up)
    grip.addEventListener('pointercancel', cancel)
  }
  function grab(event: PointerEvent) {
    // A button pressed here must not take the focus: the panel would grow under the finger
    if ((event.target as Element).closest('button')) event.preventDefault()
    else if (!beside && event.pointerType !== 'mouse') pull(event, false)
  }
  function nudge(event: KeyboardEvent) {
    const by = { ArrowUp: beside ? 0 : 4, ArrowDown: beside ? 0 : -4, ArrowLeft: beside ? 4 : 0, ArrowRight: beside ? -4 : 0 }[event.key]
    if (!by) return
    event.preventDefault()
    dock.resize(side, dock[side] + by)
  }
  function onkeydown(event: KeyboardEvent) {
    // The image viewer closes itself
    if (event.key !== 'Escape' || event.defaultPrevented || (event.target as Element).closest('dialog')) return
    event.preventDefault()
    dock.dismiss()
  }
</script>

{#if panel || activity}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
  <section class={['drawer', { beside }]} bind:this={box} tabindex="-1" aria-label={panel ? `Panel: ${panel.title}` : dock.task ? `Background task: ${task?.label ?? 'Subagent'}` : 'Background tasks'} style:--height="{dock.height}%" {onkeydown}>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div
      class="handle" role="separator" tabindex="0" aria-label="Size of the panel" aria-orientation={beside ? 'vertical' : 'horizontal'}
      aria-valuemin={20} aria-valuemax={75} aria-valuenow={dock[side]} onpointerdown={drag} onkeydown={nudge}
    ></div>
    {#if panel}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <header onpointerdown={grab} {@attach context(() => panelMenu(panel!, {
      shown: true, running, toggle: () => dock.dismiss(), act: (what) => void dock.act(session!.id, panel!.paneId, what),
    }))}>
      <PanelIcon kind={panel.kind} />
      <h3 title={panel.src ?? panel.title}>{panel.title}</h3>
      {#if note}<span class="note">{note}</span>{/if}
      {#if outcome}<span class={['outcome', { running, failed: !running && outcome !== 'Done' }]}>{outcome}</span>{/if}
      {#if link}<span class="note">{link}</span>{/if}
      <span class="buttons">
        {#if panel.kind === 'diff'}
          <button class="plain icon wrap" aria-label="Wrap lines" title="Wrap long lines" aria-pressed={wrap} onclick={fold}><WrapText /></button>
        {/if}
        <!-- One button that ends something: the command while it runs, then what is left of it. The other only hides -->
        {#if running}
          <button class={['plain', 'end', 'danger', { armed }]} title="Send Ctrl-C to the command; its output stays" onclick={stop}>
            <Square fill="currentColor" /><span>{armed ? 'Stop it?' : 'Stop'}</span>
          </button>
        {:else}
          <button class="plain end" title="Remove this panel and its pane" disabled={turned} onclick={() => void dock.act(session!.id, panel!.paneId, 'close')}>
            <Trash2 /><span>Remove</span>
          </button>
        {/if}
        <button class="plain icon" title="Hide (Esc)" aria-label="Hide the panel" onclick={() => dock.dismiss()}><X /></button>
      </span>
    </header>
    {:else}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <header onpointerdown={grab}>
      {#if dock.task}
        <button class="plain icon up" aria-label="All background tasks" title="All background tasks" onclick={() => dock.show()}><ChevronLeft /></button>
        <TaskIcon kind={task?.kind ?? 'agent'} />
        <h3 title={task?.label}>{task?.label ?? 'Subagent'}</h3>
        {#if task?.detail}<span class="note detail">{task.detail}</span>{/if}
        {#if task}<span class={['outcome', { running: task.status === 'running', failed: task.status === 'failed', stopped: task.status === 'killed' }]}>{endings[task.status]}</span>{/if}
        {#if link}<span class="note">{link}</span>{/if}
      {:else}
        <Layers />
        <h3>Background tasks</h3>
      {/if}
      <span class="buttons"><button class="plain icon" title="Hide (Esc)" aria-label="Hide the background tasks" onclick={() => dock.dismiss()}><X /></button></span>
    </header>
    {/if}
    <div class="body">
      {#key shown}
        {#if !panel}
          {#if !dock.task}
            <TaskList {tasks} onopen={(id) => dock.show(id)} />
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
  .drawer { position: relative; display: flex; flex-direction: column; flex: 0 1 var(--height); min-height: min(13rem, 40%); width: 100%; max-width: 54rem; margin-inline: auto; padding: 0 1.5rem 0.5rem; transition: translate 0.18s ease-out, clip-path 0.18s ease-out; animation: rise 0.42s var(--spring); }
  .drawer.beside { min-height: 0; min-width: 0; max-width: none; padding: 0 0.75rem 0.75rem 0; animation-name: slide; }
  @keyframes rise { from { opacity: 0; transform: translateY(1.5rem); } }
  @keyframes slide { from { opacity: 0; transform: translateX(1.5rem); } }

  .handle { flex: none; display: grid; place-items: center; height: 0.8rem; border-radius: 6px; cursor: ns-resize; touch-action: none; }
  .handle::after { content: ''; width: 2.75rem; height: 4px; border-radius: 2px; background: var(--edge); transition: background 0.15s, scale 0.3s var(--spring); }
  .handle:is(:hover, :focus-visible)::after { background: var(--link); scale: 1.3 1; }
  .beside .handle { position: absolute; top: 0; bottom: 0; left: -0.7rem; width: 0.7rem; height: auto; cursor: ew-resize; }
  .beside .handle::after { width: 4px; height: 2.75rem; }
  .beside .handle:is(:hover, :focus-visible)::after { scale: 1 1.3; }

  header { display: flex; align-items: center; gap: 0.6rem; padding: 0.3rem 0.35rem 0.3rem 0.9rem; border: 1px solid var(--edge); border-bottom: 0; border-radius: 16px 16px 0 0; background: var(--solid); }
  .drawer:not(.beside) header { touch-action: none; }
  .beside header { margin-top: 0.75rem; }
  @media (prefers-reduced-motion: reduce) { .drawer { transition: none; } }
  header > :global(svg) { color: var(--quiet); }
  h3 { min-width: 0; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 0.98rem; }
  .note { color: var(--quiet); font-size: 0.86rem; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .outcome { --state: var(--done); padding: 0.05rem 0.6rem; border-radius: 999px; background: color-mix(in oklab, var(--state) 18%, transparent); color: var(--state); font-size: 0.82rem; font-weight: 650; white-space: nowrap; }
  .outcome.running { --state: var(--working); }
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

  /* The view it sits in: two columns when there is room */
  :global(main article:not(.beside) > .drawer ~ footer > .latest) { top: calc(-3.2rem - var(--drawer, 0px)); }
  :global(main article.beside) { display: grid; grid-template-columns: minmax(0, 1fr) var(--panel, 46%); grid-template-rows: auto minmax(0, 1fr) auto; }
  :global(main article.beside > header) { grid-column: 1 / -1; }
  :global(main article.beside > .scroll) { grid-area: 2 / 1; }
  :global(main article.beside > footer) { grid-area: 3 / 1; max-height: 60dvh; min-width: 0; }
  :global(main article.beside > .rail) { display: none; }
  :global(main article.beside > .drawer) { grid-area: 2 / 2 / 4 / 3; }

  @media (max-width: 50rem) {
    .drawer { padding-inline: 0.5rem; }
    header { gap: 0.45rem; padding-left: 0.65rem; }
    .note.detail { display: none; }
    .buttons button.end:not(.armed) span { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  }
  /* With the keyboard up, a panel shrinks to its header while one writes, or nothing is left to read */
  @media (max-width: 50rem) and (max-height: 35rem) {
    :global(main article:has(> footer .prompt-field:focus)) > .drawer { flex: none; min-height: 0; padding-bottom: 0.25rem; }
    :global(main article:has(> footer .prompt-field:focus)) .handle { display: none; }
    :global(main article:has(> footer .prompt-field:focus)) header { padding-block: 0; border-bottom: 1px solid var(--edge); border-radius: 12px; }
    :global(main article:has(> footer .prompt-field:focus)) .buttons button { position: relative; min-height: 2.1rem; }
    :global(main article:has(> footer .prompt-field:focus)) .buttons button::after { content: ''; position: absolute; inset: -0.2rem 0; }
    :global(main article:has(> footer .prompt-field:focus)) .body { flex: none; height: 0; visibility: hidden; border: 0; }
  }
</style>
