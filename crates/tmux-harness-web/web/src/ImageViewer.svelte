<script module lang="ts">
  import { createContext } from 'svelte'
  import CloseButton from './CloseButton.svelte'
  import type { ImageRef } from './lib/types'

  /** Opens the viewer of the conversation at an image. */
  export const [getViewer, setViewer] = createContext<(image: ImageRef) => void>()

  /** For links to an image: a plain click opens the viewer, others do what they do. */
  export function viewing(view: (image: ImageRef) => void, image: ImageRef) {
    return (event: MouseEvent) => {
      if (event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return
      event.preventDefault()
      view(image)
    }
  }
</script>

<script lang="ts">
  import { ChevronLeft, ChevronRight, Copy, Download, ExternalLink, Maximize, Pencil, ZoomIn, ZoomOut } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import Annotate from './Annotate.svelte'
  import { closer, fit, held, paired, strays, zoomed, type Tap, type View } from './lib/zoom'
  import { copyImage } from './lib/copy'
  import { context } from './lib/menu.svelte'
  import { composer, imageMenu } from './lib/menus'
  import { native } from './lib/native.svelte'

  let { images, first, onclose }: { images: ImageRef[]; first: string; onclose: () => void } = $props()

  let box: HTMLDialogElement
  let stage: HTMLElement
  let strip = $state.raw<HTMLElement>()
  let picked = $state((() => first)())
  let view = $state.raw<View>(fit)
  /** The image as it is, and the room for it. */
  let own = $state.raw([0, 0])
  let room = $state.raw([0, 0])
  let failed = $state(false)
  let moving = $state(false)
  let editing = $state(false)

  let at = $derived(Math.max(0, images.findIndex((i) => i.url === picked)))
  let image = $derived(images[at])
  /** Fitted to the room, but never larger than it is. */
  let base = $derived(own[0] ? Math.min(1, room[0]! / own[0]!, room[1]! / own[1]!) : 1)
  let shown = $derived([own[0]! * base, own[1]! * base])
  let percent = $derived(Math.round(view.scale * base * 100))

  onMount(() => {
    box.showModal()
    const resized = new ResizeObserver(() => { room = [stage.clientWidth, stage.clientHeight]; view = fit })
    resized.observe(stage)
    return () => resized.disconnect()
  })
  $effect(() => { strip?.children[at]?.scrollIntoView({ block: 'nearest', inline: 'center' }) })

  function go(by: number) {
    const next = images[at + by]
    if (next) pick(next)
  }
  function pick(next: ImageRef) {
    if (next.url === picked) return
    picked = next.url
    view = fit
    own = [0, 0]
    failed = false
  }
  /** Keeps the point of the image under x, y where it is; without one, the middle. */
  function zoom(by: number, x = room[0]! / 2, y = room[1]! / 2) {
    // Small ones may get larger than large ones: up to 8 times their own size
    view = held(zoomed(view, by, x - room[0]! / 2, y - room[1]! / 2, Math.max(8 / base, 1)), shown, room)
  }
  function loaded(event: Event) {
    const { naturalWidth, naturalHeight } = event.currentTarget as HTMLImageElement
    own = [naturalWidth, naturalHeight]
  }
  const whole = () => (view = fit)
  function toggle(x: number, y: number, touch: boolean) {
    if (view.scale > 1) whole()
    else zoom(closer(base, touch), x, y)
  }
  const inStage = (event: { clientX: number; clientY: number }) => {
    const { left, top } = stage.getBoundingClientRect()
    return [event.clientX - left, event.clientY - top] as const
  }

  // One finger or the mouse moves the image, or turns the page when all of it
  // is in view; two fingers zoom
  const fingers = new Map<number, readonly [number, number]>()
  let from: Tap = { at: 0, x: 0, y: 0 }
  let moved = false
  let tapped: Tap | undefined
  const tap = (event: PointerEvent): Tap => ({ at: event.timeStamp, x: event.clientX, y: event.clientY })
  function down(event: PointerEvent) {
    if (event.button) return
    stage.setPointerCapture(event.pointerId)
    fingers.set(event.pointerId, inStage(event))
    if (fingers.size === 1) {
      from = tap(event)
      moved = false
    }
    moving = true
  }
  function move(event: PointerEvent) {
    const was = fingers.get(event.pointerId)
    if (!was) return
    // A finger never lies quite still: a tap is no drag, also where a drag would move the image
    if (fingers.size > 1 || strays(from, tap(event), event.pointerType !== 'mouse')) moved = true
    const now = inStage(event)
    fingers.set(event.pointerId, now)
    if (!moved) return
    if (fingers.size === 2) {
      const [other] = [...fingers].filter(([id]) => id !== event.pointerId).map(([, p]) => p)
      const apart = (p: readonly [number, number]) => Math.hypot(p[0] - other![0], p[1] - other![1])
      zoom(apart(now) / Math.max(1, apart(was)), (now[0] + other![0]) / 2, (now[1] + other![1]) / 2)
    } else if (view.scale > 1) {
      view = held({ ...view, x: view.x + now[0] - was[0], y: view.y + now[1] - was[1] }, shown, room)
    }
  }
  function up(event: PointerEvent) {
    if (!fingers.delete(event.pointerId) || fingers.size) return
    moving = false
    const now = tap(event)
    const far = now.x - from.x
    const before = tapped
    tapped = undefined
    if (event.type !== 'pointerup') return
    if (view.scale <= 1 && event.pointerType !== 'mouse' && Math.abs(far) > 60) return go(far < 0 ? 1 : -1)
    // Nor is a long press a tap
    if (moved || now.at - from.at > 350) return
    // Counted here for mouse and finger alike, and nothing listens to the browser's own double click
    if (paired(before, now)) toggle(...inStage(event), event.pointerType !== 'mouse')
    else tapped = now
  }
  function wheel(event: WheelEvent) {
    event.preventDefault()
    // A touchpad pinch comes as a wheel with Ctrl, in small steps
    const step = event.deltaMode ? event.deltaY * 30 : event.deltaY
    zoom(Math.exp(-Math.max(-150, Math.min(150, step)) * (event.ctrlKey ? 0.01 : 0.0025)), ...inStage(event))
  }

  async function save(file: File) {
    // One that was sent stays as it is: what is made of it goes along with the next prompt
    await (image!.replace ?? composer.attach)?.(file)
    box.close()
  }
  function onkeydown(event: KeyboardEvent) {
    if (editing) return
    if (event.ctrlKey || event.metaKey || event.altKey) return
    const run = {
      e: () => { if (own[0] && (image?.replace || composer.attach)) editing = true },
      ArrowLeft: () => go(-1), ArrowRight: () => go(1), Home: () => pick(images[0]!), End: () => pick(images.at(-1)!),
      '+': () => zoom(1.4), '=': () => zoom(1.4), '-': () => zoom(1 / 1.4), '0': whole,
    }[event.key]
    if (!run) return
    event.preventDefault()
    run()
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={box} {onclose} {onkeydown} oncancel={(e) => { if (editing) { e.preventDefault(); editing = false } }} aria-label="Images">
  <div class="viewer" inert={editing}>
  <header>
    <p>{#if images.length > 1}<b>{at + 1} of {images.length}</b>{/if}<span>{image?.alt ?? ''}</span>{#if own[0]}<span class="wide">{own[0]} × {own[1]}</span>{/if}</p>
    {#if own[0] && (image?.replace || composer.attach)}<button title={image?.replace ? 'Edit (E)' : 'Edit a copy for your next message (E)'} onclick={() => (editing = true)}><Pencil />Edit</button>{/if}
    <button class="plain icon wide" aria-label="Zoom out" title="Zoom out" disabled={view.scale <= 1} onclick={() => zoom(1 / 1.4)}><ZoomOut /></button>
    <span class="percent">{percent} %</span>
    <button class="plain icon wide" aria-label="Zoom in" title="Zoom in" onclick={() => zoom(1.4)}><ZoomIn /></button>
    <button class="plain icon wide" aria-label="Show all of it" title="Show all of it" disabled={view.scale <= 1} onclick={whole}><Maximize /></button>
    <button class="plain icon" aria-label="Copy image" title="Copy image" onclick={() => copyImage(image!.url)}><Copy /></button>
    {#if image}
      <a class="icon" href={image.url} download={image.url.startsWith('data:') ? image.alt : ''} aria-label="Download" title="Download"><Download /></a>
      {#if !image.url.startsWith('data:') && !native.on}<a class="icon wide" href={image.url} target="_blank" rel="noopener" aria-label="Open in a new tab" title="Open in a new tab"><ExternalLink /></a>{/if}
    {/if}
    <CloseButton label="Close images" />
  </header>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div data-pinch class={["stage", { moving, zoomed: view.scale > 1 }]} bind:this={stage} onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up} onlostpointercapture={up} onwheel={wheel} {@attach context(() => image && imageMenu(image.url))}>
    {#if failed}<p class="problem">This image did not load.</p>
    {:else if image}
      {#key image.url}
        <img
          src={image.url} alt={image.alt ?? 'Image'} draggable="false" class={{ ready: own[0], sharp: percent >= 300 }}
          style:width="{shown[0]}px" style:height="{shown[1]}px" style:transform="translate({view.x}px, {view.y}px) scale({view.scale})"
          onload={loaded} onerror={() => (failed = true)}
        />
      {/key}
    {/if}
  </div>
  {#if images.length > 1}
    <button class="turn before icon" aria-label="Previous image" disabled={!at} onclick={() => go(-1)}><ChevronLeft /></button>
    <button class="turn after icon" aria-label="Next image" disabled={at === images.length - 1} onclick={() => go(1)}><ChevronRight /></button>
    <div class="strip" bind:this={strip}>
      {#each images as i, n (i.url)}
        <button class="plain" aria-label="Image {n + 1}" aria-current={n === at ? 'true' : undefined} onclick={() => pick(i)} {@attach context(() => imageMenu(i.url, () => pick(i)))}><img src={i.url} alt="" loading="lazy" draggable="false" /></button>
      {/each}
    </div>
  {/if}
  </div>
  {#if editing && image}<Annotate {image} onclose={() => (editing = false)} onsave={save} />{/if}
</dialog>

<style>
  dialog { width: 100vw; max-width: none; height: 100dvh; max-height: none; margin: 0; padding: 0; overflow: hidden; border: 0; border-radius: 0; background: color-mix(in oklab, var(--ground) 93%, transparent); }
  /* A long name must not make it wider than the screen */
  .viewer { position: relative; display: grid; height: 100%; padding: env(safe-area-inset-top) env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left); grid-template-columns: minmax(0, 1fr); grid-template-rows: auto minmax(0, 1fr) auto; }
  header { display: flex; align-items: center; gap: 0.25rem; padding: 0.6rem 0.75rem 0.6rem 1.25rem; }
  header p { display: flex; flex: 1; gap: 1rem; min-width: 0; color: var(--quiet); white-space: nowrap; }
  header p b { color: var(--text); }
  header p span { overflow: hidden; text-overflow: ellipsis; }
  header button { flex: none; }
  header :global(.leave) { position: relative; inset: auto; flex: none; margin-left: 0.35rem; }
  a.icon { display: grid; place-items: center; width: 2.75rem; height: 2.75rem; border-radius: 12px; color: inherit; }
  a.icon:hover { background: color-mix(in oklab, var(--quiet) 14%, transparent); }
  .percent { min-width: 3.6rem; text-align: center; color: var(--quiet); font-variant-numeric: tabular-nums; }
  .stage { display: grid; place-items: center; min-width: 0; margin: 0 1rem 0.75rem; overflow: hidden; touch-action: none; user-select: none; cursor: zoom-in; }
  .stage.zoomed { cursor: grab; }
  .stage.zoomed.moving { cursor: grabbing; }
  .stage img { grid-area: 1 / 1; max-width: none; border-radius: 6px; opacity: 0; transition: opacity 0.15s, transform 0.18s ease-out; }
  .stage img.ready { opacity: 1; }
  .stage img.sharp { image-rendering: pixelated; }
  .stage.moving img { transition: none; }
  .turn { position: absolute; top: 50%; translate: 0 -50%; width: 3rem; height: 3rem; border-radius: 50%; background: var(--solid); box-shadow: var(--shadow); }
  .turn:disabled { visibility: hidden; }
  .before { left: 1rem; }
  .after { right: 1rem; }
  .strip { display: flex; gap: 0.4rem; padding: 0.25rem 1rem 0.75rem; overflow-x: auto; }
  .strip button { flex: none; width: 4rem; height: 3.2rem; padding: 0; overflow: hidden; border: 2px solid transparent; border-radius: 10px; opacity: 0.6; }
  .strip button:first-child { margin-left: auto; }
  .strip button:last-child { margin-right: auto; }
  .strip [aria-current] { border-color: var(--link); opacity: 1; }
  .strip img { width: 100%; height: 100%; object-fit: cover; }
  @media (prefers-reduced-motion: reduce) { .stage img { transition: none; } }
  @media (max-width: 50rem) { header .wide, .percent, .turn { display: none; } header p { gap: 0.5rem; } .stage { margin: 0 0 0.5rem; } }
</style>
