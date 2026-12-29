<script lang="ts">
  import { Check } from '@lucide/svelte'
  import HostIcon from './HostIcon.svelte'
  import { onMount, untrack } from 'svelte'
  import Picker from './Picker.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { program } from './lib/programs'
  import { controls } from './lib/controls.svelte'
  import { phone } from './lib/layout'
  import { dropdown, isAction, place, step, typeahead, type Action } from './lib/menu'
  import { itemsFor, menu } from './lib/menu.svelte'
  import { sessions } from './lib/sessions.svelte'

  let { current }: { current: string } = $props()

  const HOLD = 500
  let box = $state<HTMLDialogElement>()
  let list = $state<HTMLElement>()
  let sheet = $state(false)
  /** The item that asks again. */
  let armed = $state(-1)
  let origin: HTMLElement | null = null

  // The model or mode of a conversation that is not open has no composer to show its sheet
  let elsewhere = $derived(controls.picking && controls.picking.id !== current ? sessions.find(controls.picking.id) : undefined)

  $effect(() => {
    const shown = menu.shown
    if (!shown || !box || !list) return
    untrack(() => {
      armed = -1
      sheet = phone.current
      if (!box!.open) {
        origin = document.activeElement as HTMLElement | null
        box!.showModal()
      }
      const { style } = box!
      const view = { width: innerWidth, height: innerHeight }
      style.maxHeight = ''
      style.minWidth = sheet || !shown.width ? '' : `${Math.max(shown.width, 160)}px`
      if (sheet) style.left = style.top = ''
      else if (shown.above === undefined) {
        const [left, top] = place(shown.x, shown.y, box!.offsetWidth, box!.offsetHeight, view)
        style.left = `${left}px`
        style.top = `${top}px`
      } else {
        const { left, top, room } = dropdown(shown.x, shown.y, shown.above, box!.offsetWidth, box!.offsetHeight, view)
        style.left = `${left}px`
        style.top = `${top}px`
        style.maxHeight = `min(${room}px, 24rem)`
      }
      // The value of a field, else what keys start with; by pointer, none is picked yet
      const chosen = shown.above === undefined ? -1 : shown.items.findIndex((i) => isAction(i) && i.checked)
      if (chosen >= 0) focus(chosen)
      else if (shown.keyboard) focus(step(shown.items, -1, 1))
      else list!.focus()
    })
  })

  const nodes = () => list?.querySelectorAll<HTMLElement>('[data-at]') ?? []
  const focused = () => Number((document.activeElement as HTMLElement | null)?.dataset.at ?? -1)
  const focus = (at: number) => [...nodes()].find((n) => Number(n.dataset.at) === at)?.focus()

  function close() {
    if (!menu.shown) return
    box?.close()
    menu.close()
    if (origin?.isConnected) origin.focus({ preventScroll: true })
    origin = null
  }
  function choose(item: Action, at: number) {
    if (item.confirm && armed !== at) return void (armed = at)
    // First gone, so that what it runs may take the focus or open a sheet
    close()
    item.run()
  }

  let typed = ''
  let forget = 0
  function onkeydown(event: KeyboardEvent) {
    const items = menu.shown!.items
    const at = focused()
    const to = {
      ArrowDown: () => step(items, at, 1), ArrowUp: () => step(items, at, -1),
      Home: () => step(items, -1, 1), End: () => step(items, -1, -1),
    }[event.key]
    if (to) focus(to())
    else if (event.key === 'Tab') close()
    // A space alone chooses; within a word it is part of it
    else if (event.key.length === 1 && (event.key !== ' ' || typed) && !event.ctrlKey && !event.metaKey && !event.altKey) {
      clearTimeout(forget)
      forget = setTimeout(() => (typed = ''), 600)
      typed += event.key
      focus(typeahead(items, at, typed))
    } else return
    event.preventDefault()
  }

  function open(target: Element, x: number, y: number, touch: boolean, keyboard = false) {
    const items = itemsFor(target, touch)
    if (items) menu.open({ x, y, keyboard }, items)
    return !!items
  }

  onMount(() => {
    let timer = 0
    let held: { x: number; y: number; target: Element } | undefined
    /** The click that ends a long press is not one. */
    let swallow = false
    const stop = new AbortController()
    const on = <K extends keyof DocumentEventMap>(type: K, run: (e: DocumentEventMap[K]) => void, capture = true) =>
      document.addEventListener(type, run, { capture, signal: stop.signal })
    const drop = () => {
      clearTimeout(timer)
      held = undefined
    }
    const hold = () => {
      const at = held
      drop()
      if (at && at.target.isConnected && open(at.target, at.x, at.y, true)) swallow = true
    }

    on('pointerdown', (e) => {
      swallow = false
      drop()
      // What a finger drags tells itself when it was only held
      if (e.pointerType !== 'touch' || !e.isPrimary || box?.contains(e.target as Node) || (e.target as Element).closest('[data-drags]')) return
      held = { x: e.clientX, y: e.clientY, target: e.target as Element }
      timer = setTimeout(hold, HOLD)
    })
    on('pointermove', (e) => { if (held && Math.hypot(e.clientX - held.x, e.clientY - held.y) > 10) drop() })
    on('pointerup', drop)
    on('pointercancel', drop)
    on('scroll', drop)
    on('click', (e) => {
      if (!swallow) return
      swallow = false
      e.preventDefault()
      e.stopPropagation()
    })
    // After the elements' own, so that xterm has done what it does on it
    on('contextmenu', (e) => {
      const target = e.target as Element
      // Holding Shift always gives the browser's menu
      if (e.shiftKey) return
      if (box?.contains(target)) return e.preventDefault()
      // Android says so itself on a long press
      if (held) {
        e.preventDefault()
        return hold()
      }
      if (swallow) return e.preventDefault()
      if (open(target, e.clientX, e.clientY, (e as PointerEvent).pointerType === 'touch')) e.preventDefault()
    }, false)
    on('keydown', (e) => {
      if (e.key !== 'ContextMenu' && !(e.key === 'F10' && e.shiftKey)) return
      const target = document.activeElement
      if (!target || target === document.body || target.closest('.xterm') || box?.contains(target)) return
      const at = target.getBoundingClientRect()
      if (open(target, at.left + Math.min(24, at.width / 2), Math.min(at.bottom, innerHeight - 8), false, true)) e.preventDefault()
    })
    on('selectionchange', () => {
      if (getSelection()?.isCollapsed) for (const node of document.querySelectorAll('[data-selectable]')) node.removeAttribute('data-selectable')
    })
    for (const type of ['resize', 'blur', 'hashchange']) addEventListener(type, close, { signal: stop.signal })
    return () => {
      drop()
      stop.abort()
    }
  })

  /** Outside of it: closed, and a right click there opens the menu of what is under it. */
  function outside(event: MouseEvent) {
    if (event.target !== box) return
    event.preventDefault()
    event.stopPropagation()
    close()
    if (event.type !== 'contextmenu' || event.shiftKey) return
    const under = document.elementFromPoint(event.clientX, event.clientY)
    const { clientX, clientY } = event
    // Once the first one is gone
    if (under) queueMicrotask(() => open(under, clientX, clientY, false))
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
<dialog
  bind:this={box} class={['context', { sheet, field: menu.shown?.above !== undefined }]} aria-label="Menu" onclick={outside} oncontextmenu={outside}
  oncancel={(e) => { e.preventDefault(); close() }} onwheel={(e) => { if (e.target === box) close() }}
  ontouchmove={(e) => { if (e.target === box) close() }}
>
  <!-- svelte-ignore a11y_interactive_supports_focus -->
  <div class="items" role="menu" tabindex="-1" bind:this={list} {onkeydown}>
    {#each menu.shown?.items ?? [] as item, at (at)}
      {#if 'separator' in item}
        <div class="line" role="separator"></div>
      {:else if !isAction(item)}
        <div class={['heading', { first: !at }]} role="presentation">{item.heading}{#if item.detail}<code>{item.detail}</code>{/if}</div>
      {:else}
        <!-- What a field offers keeps its icon, with the check mark behind it -->
        {const behind = $derived(menu.shown?.above !== undefined && !!(item.icon || item.mark || item.host !== undefined))}
        {const Icon = $derived(item.checked === undefined || behind ? item.icon : item.checked ? Check : undefined)}
        <button
          class={['plain', { danger: item.danger || armed === at, armed: armed === at }]} data-at={at} tabindex="-1"
          role={item.checked === undefined ? 'menuitem' : 'menuitemradio'} aria-checked={item.checked} aria-keyshortcuts={item.keys?.replaceAll(' ', '+')} disabled={item.disabled}
          onclick={() => choose(item, at)} onpointermove={(e) => { if (e.pointerType === 'mouse') e.currentTarget.focus({ preventScroll: true }) }}
        >
          <span class={['icon', { mark: item.mark }]} style:--agent={item.mark && (item.mark.color ?? program(item.mark.kind).color)} aria-hidden="true">{#if item.mark}<ProgramIcon of={item.mark.kind} />{:else if item.host !== undefined}<HostIcon host={item.host} />{:else if Icon}<Icon />{/if}</span>
          <span class="label">{armed === at ? item.confirm : item.label}</span>
          {#if item.hint}<small>{item.hint}</small>{/if}
          {#if behind && item.checked}<span class="icon" aria-hidden="true"><Check /></span>{/if}
          {#if item.keys}<kbd aria-hidden="true">{item.keys}</kbd>{/if}
        </button>
      {/if}
    {/each}
  </div>
</dialog>

{#if elsewhere && controls.picking}
  {#key controls.picking.what}<Picker session={elsewhere} phase={elsewhere.state} what={controls.picking.what} />{/key}
{/if}

<style>
  .context { position: fixed; inset: auto; width: max-content; min-width: 15rem; max-width: min(23rem, calc(100vw - 1rem)); max-height: calc(100dvh - 1rem); margin: 0; padding: 0; overflow: hidden; border-radius: 16px; transform-origin: top left; }
  .context[open] { display: flex; flex-direction: column; transition: opacity 0.12s, transform 0.25s var(--spring); }
  .context::backdrop { background: none; backdrop-filter: none; }
  @starting-style { .context[open] { opacity: 0; transform: scale(0.95); } }
  .items { display: flex; flex-direction: column; min-height: 0; padding: 0.35rem; overflow-y: auto; outline: none; overscroll-behavior: contain; }
  .items > :global(*) { flex: none; }
  button { justify-content: flex-start; gap: 0.65rem; min-height: 2.25rem; padding: 0.2rem 0.7rem 0.2rem 0.6rem; border-radius: 10px; text-align: left; font-size: 0.93rem; }
  button:active:not(:disabled) { scale: 0.98; }
  button:focus, button.plain:hover:not(:disabled) { background: color-mix(in oklab, var(--link) 18%, transparent); outline: none; }
  button.danger:focus, button.danger:hover:not(:disabled) { background: color-mix(in oklab, var(--failed) 18%, transparent); }
  button.armed { font-weight: 650; }
  .icon { display: grid; flex: none; place-items: center; width: 1.2rem; color: var(--quiet); }
  .mark { --agent-ink: color-mix(in oklab, var(--agent, var(--link)) 70%, var(--text)); }
  .danger .icon { color: inherit; }
  [aria-checked='true'] .icon:not(.mark) { color: var(--link); }
  .label { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  /* It gives way before the label does */
  small { flex: 0 100 auto; min-width: 0; overflow: hidden; color: var(--quiet); font-size: 0.8rem; text-overflow: ellipsis; white-space: nowrap; }
  kbd { font-size: 0.72rem; }
  .line { height: 1px; margin: 0.3rem 0.5rem; background: var(--edge); }
  .heading { padding: 0.35rem 0.7rem 0.3rem; overflow: hidden; color: var(--quiet); font-size: 0.82rem; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
  .first { color: var(--text); font-size: 0.9rem; }
  code { display: block; margin-top: 0.25rem; padding: 0.3rem 0.6rem; border-radius: 9px; background: var(--well); color: var(--text); font-weight: 400; white-space: pre-wrap; overflow-wrap: anywhere; }

  /* The field says what it is about */
  .field:not(.sheet) .first { display: none; }
  .field:not(.sheet) { max-height: 24rem; }

  .context.sheet { inset: auto 0 0; width: 100%; max-width: 100%; max-height: 85dvh; border-width: 1px 0 0; border-radius: 22px 22px 0 0; }
  .context.sheet::backdrop { background: oklch(0.12 0.02 var(--hue) / 0.5); }
  @starting-style { .context.sheet[open] { opacity: 0; transform: translateY(2rem); } }
  .sheet .items { padding: 0.6rem 0.6rem max(0.75rem, env(safe-area-inset-bottom)); }
  .sheet:has(.first) .items { scroll-padding-top: 3rem; }
  .sheet button { min-height: 44px; font-size: 1rem; }
  /* What the menu is about stays in sight */
  .sheet .first { position: sticky; top: -0.6rem; z-index: 1; margin-top: -0.6rem; padding-top: 0.9rem; background: var(--solid); }
  @media (pointer: coarse) { button { min-height: 44px; } }
  .sheet kbd { display: none; }
</style>
