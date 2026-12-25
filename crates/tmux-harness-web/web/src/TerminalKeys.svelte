<script lang="ts">
  import { onMount, untrack } from 'svelte'
  import Keycap from './Keycap.svelte'
  import { REPEATING, way, type Act, type Button, type Layout } from './lib/extrakeys'
  import { MODIFIERS, type Held } from './lib/keys'

  let { layout, held, locked, onact, onhold }: {
    layout: Layout
    held: Held
    locked: Held
    onact: (act: Act) => void
    onhold: (which: keyof Held, how: 'tap' | 'lock') => void
  } = $props()

  const HOLD = 400
  const AGAIN = 250

  /** A finger on a key. */
  interface Press { button: Button; el: HTMLElement; x: number; y: number; timer: number; spent: boolean }
  const presses = new Map<number, Press>()
  let down = $state.raw<Button[]>([])
  let bar: HTMLElement
  /** A note over the keys would take the taps, and one right above them hide their menus. */
  let high = $state(0)
  $effect(() => {
    const root = document.documentElement
    root.style.setProperty('--below', `${high + 68}px`)
    return () => root.style.removeProperty('--below')
  })
  /** Above the key that was pressed last: what lifting the finger does, or its menu. */
  let bubble = $state.raw<{ act?: Act; menu?: Act[]; picked: number; x: number; y: number }>()

  const modifier = (act: Act) => (act.keys?.length === 1 ? MODIFIERS[act.keys[0]!] : undefined)
  function run(act: Act, lock = false) {
    const which = modifier(act)
    if (which) onhold(which, lock ? 'lock' : 'tap')
    else onact(act)
  }
  const buzz = () => navigator.vibrate?.(8)

  function above(el: HTMLElement) {
    const key = el.getBoundingClientRect()
    const box = bar.getBoundingClientRect()
    return { x: key.x - box.x + key.width / 2, y: box.bottom - key.top }
  }
  function show(press: Press, act: Act) {
    bubble = { act, picked: -1, ...above(press.el) }
  }

  function start(event: PointerEvent, button: Button) {
    if (event.button) return
    const el = event.currentTarget as HTMLElement
    el.setPointerCapture(event.pointerId)
    const press: Press = { button, el, x: event.clientX, y: event.clientY, timer: 0, spent: false }
    presses.set(event.pointerId, press)
    down = [...down, button]
    if (!modifier(button)) show(press, button)
    press.timer = window.setTimeout(() => long(press), HOLD)
  }
  function long(press: Press) {
    const { button } = press
    if (button.menu) {
      bubble = { menu: button.menu, picked: -1, ...above(press.el) }
      buzz()
    } else if (button.hold) {
      press.spent = true
      bubble = undefined
      buzz()
      run(button.hold)
    } else if (modifier(button)) {
      press.spent = true
      buzz()
      run(button, true)
    } else if (button.keys?.length === 1 && REPEATING.has(button.keys[0]!)) {
      press.spent = true
      run(button)
      press.timer = window.setInterval(() => run(button), 60)
    }
  }
  function move(event: PointerEvent) {
    const press = presses.get(event.pointerId)
    if (!press || press.spent) return
    if (bubble?.menu) {
      // Before the finger slides, the item above the key stays
      if (Math.hypot(event.clientX - press.x, event.clientY - press.y) > 8) bubble = { ...bubble, picked: nearest(event.clientX, event.clientY) }
      return
    }
    const to = way(event.clientX - press.x, event.clientY - press.y, press.button, layout)
    if (Math.hypot(event.clientX - press.x, event.clientY - press.y) > 12) clearTimeout(press.timer)
    if (to === 'none') bubble = undefined
    else if (to) show(press, to)
    else if (!modifier(press.button)) show(press, press.button)
  }
  function nearest(x: number, y: number) {
    let best = 0
    let least = Infinity
    bar.querySelectorAll('.menu > span').forEach((item, i) => {
      const box = item.getBoundingClientRect()
      const apart = Math.hypot(box.x + box.width / 2 - x, box.y + box.height / 2 - y)
      if (apart < least) [best, least] = [i, apart]
    })
    return best
  }
  function end(event: PointerEvent) {
    const press = presses.get(event.pointerId)
    if (!press) return
    drop(event)
    if (press.spent || event.type !== 'pointerup') return void (bubble = undefined)
    const chosen = bubble?.menu?.[bubble.picked]
    const open = bubble?.menu
    bubble = undefined
    if (open) {
      if (chosen) run(chosen)
      return
    }
    const to = way(event.clientX - press.x, event.clientY - press.y, press.button, layout)
    if (to === 'none') return
    if (to) run(to)
    else tap(press.button)
  }
  function drop(event: PointerEvent) {
    const press = presses.get(event.pointerId)
    if (!press) return
    clearTimeout(press.timer)
    presses.delete(event.pointerId)
    down = [...presses.values()].map((p) => p.button)
  }

  /** Taps of a key that has something else for two or three. */
  let taps: { button: Button; count: number; timer: number } | undefined
  function settle() {
    if (!taps) return
    const { button, count, timer } = taps
    clearTimeout(timer)
    taps = undefined
    const more = count === 3 ? button.tripleTap : count === 2 ? button.doubleTap : undefined
    if (more) run(more)
    else for (let i = 0; i < count; i++) run(button)
  }
  function tap(button: Button) {
    const most = button.tripleTap ? 3 : button.doubleTap ? 2 : 1
    if (taps && taps.button !== button) settle()
    if (most === 1) return run(button)
    clearTimeout(taps?.timer)
    taps = { button, count: (taps?.count ?? 0) + 1, timer: window.setTimeout(settle, AGAIN) }
    if (taps.count === most) settle()
  }

  /** The menu starts with the item above the key, and stays on the screen. */
  function place(node: HTMLElement) {
    const at = bubble!
    const items = node.querySelectorAll<HTMLElement>('span')
    const first = presses.values().next().value?.button.first ?? -1
    const width = node.offsetWidth
    const wanted = first < 0 ? at.x - width / 2 : at.x - items[first]!.offsetLeft - items[first]!.offsetWidth / 2
    node.style.left = `${Math.max(4, Math.min(bar.clientWidth - width - 4, wanted))}px`
    if (!at.menu) return
    const box = bar.getBoundingClientRect()
    const picked = first < 0 ? nearest(box.x + at.x, box.bottom - at.y) : first
    bubble = { ...at, picked }
  }

  onMount(() => () => {
    clearTimeout(taps?.timer)
    for (const press of presses.values()) clearTimeout(press.timer)
  })
  const tint = (b: Button) => b.keys?.length === 1 && /^(ESC|UP|DOWN|LEFT|RIGHT)$/.test(b.keys[0]!)
</script>

<!-- A press must not take the focus from the terminal, or a phone's keyboard would go -->
<div class="keys" bind:this={bar} bind:offsetHeight={high} role="toolbar" tabindex="-1" aria-label="Keys" onpointerdown={(e) => e.preventDefault()} oncontextmenu={(e) => e.preventDefault()}>
  {#each layout.rows as row, y (y)}
    <div class="row">
      {#each row as button, x (x)}
        {#if button}
          {const which = $derived(modifier(button))}
          <button
            class={['cap', { tint: tint(button), down: down.includes(button), locked: which && locked[which] }]}
            style:--cap={button.background} style:--cap-text={button.text}
            aria-label={button.label} aria-pressed={which ? held[which] : undefined}
            onpointerdown={(e) => start(e, button)} onpointermove={move} onpointerup={end} onpointercancel={end}
            onclick={(e) => { if (!e.detail) run(button) }}
          ><Keycap act={button} />{#if button.hint}<small>{button.hint}</small>{/if}</button>
        {:else}<span class="gap"></span>{/if}
      {/each}
    </div>
  {/each}
  {#if bubble?.menu}
    <div class="menu" style:bottom="{bubble.y + 6}px" {@attach (node) => untrack(() => place(node))}>
      {#each bubble.menu as item, i (i)}<span class={{ picked: i === bubble.picked }}><Keycap act={item} /></span>{/each}
    </div>
  {:else if bubble?.act}
    {#key bubble.x}<div class="preview" style:left="{bubble.x}px" style:bottom="{bubble.y + 4}px"><Keycap act={bubble.act} /></div>{/key}
  {/if}
</div>

<style>
  .keys {
    position: relative; z-index: 6; display: flex; flex-direction: column; gap: 6px; outline: none;
    padding: 6px 4px max(6px, env(safe-area-inset-bottom)); background: var(--side);
    -webkit-user-select: none; user-select: none; -webkit-touch-callout: none;
  }
  .row { display: flex; gap: 5px; }
  .cap, .gap { flex: 1 1 0; min-width: 0; }
  .cap {
    --face: var(--cap, var(--raised));
    position: relative; min-height: 2.6rem; padding: 0; border: 0; border-radius: 9px;
    background: var(--face); color: var(--cap-text, var(--text)); box-shadow: 0 1px 0 light-dark(#0003, #0006);
    font-size: 0.95rem; font-weight: 500; white-space: nowrap; touch-action: none; transition: background 0.12s, color 0.12s;
  }
  /* The touch area has no gaps */
  .cap::after { content: ''; position: absolute; inset: -3px; }
  .cap :global(svg.lucide) { width: 1.25rem; height: 1.25rem; }
  .cap:active:not(:disabled) { scale: none; }
  .tint { --face: var(--cap, color-mix(in oklab, var(--link) 24%, var(--raised))); }
  .down { background: color-mix(in oklab, var(--link) 45%, var(--raised)); }
  .cap[aria-pressed='true'] { background: var(--link); color: var(--on-link); }
  .locked::before { content: ''; position: absolute; bottom: 5px; left: 50%; width: 1.1rem; height: 3px; border-radius: 3px; background: currentColor; translate: -50%; }
  small { position: absolute; top: 2px; right: 5px; color: var(--quiet); font-size: 0.62rem; line-height: 1.2; }
  .preview, .menu { position: absolute; z-index: 1; pointer-events: none; border-radius: 14px; background: var(--raised); box-shadow: var(--shadow), 0 0 0 1px var(--edge); font-weight: 500; }
  .preview { display: grid; place-items: center; min-width: 3.2rem; height: 3.2rem; padding: 0 0.8rem; font-size: 1.35rem; white-space: nowrap; translate: -50%; animation: up 0.12s ease-out; }
  .preview :global(svg.lucide) { width: 1.5rem; height: 1.5rem; }
  .menu { display: grid; grid-template-columns: repeat(7, auto); gap: 2px; width: max-content; padding: 5px; border-radius: 26px; animation: up 0.14s ease-out; }
  .menu span { display: grid; place-items: center; min-width: 2.6rem; height: 2.6rem; padding: 0 0.5rem; border-radius: 2rem; font-size: 1.15rem; }
  .menu .picked { background: var(--link); color: var(--on-link); }
  @keyframes up { from { opacity: 0; transform: translateY(0.6rem) scale(0.9); } }
</style>
