<!-- Over the viewer: draws on an image and crops it. -->
<script lang="ts">
  import { ArrowUpRight, Check, Crop, PenLine, Square, Undo2, X } from '@lucide/svelte'
  import { onMount } from 'svelte'
  import { colours, counts, cropped, gripAt, paint, savedAs, type Box, type Grip, type Mark, type Point } from './lib/annotate'
  import { toast } from './lib/toasts.svelte'
  import type { ImageRef } from './lib/types'

  let { image, onclose, onsave }: { image: ImageRef; onclose: () => void; onsave: (file: File) => Promise<void> | void } = $props()

  const tools = [
    { id: 'draw', label: 'Draw', key: 'd', icon: PenLine }, { id: 'rect', label: 'Rectangle', key: 'r', icon: Square },
    { id: 'arrow', label: 'Arrow', key: 'a', icon: ArrowUpRight }, { id: 'crop', label: 'Crop', key: 'c', icon: Crop },
  ] as const
  let tool = $state<(typeof tools)[number]['id']>('draw')
  let colour = $state(colours.Red)

  let stage: HTMLElement
  let canvas = $state<HTMLCanvasElement>()
  let room = $state.raw<Point>([0, 0])
  let picture = $state.raw<HTMLImageElement>()
  interface Step { marks: Mark[]; crop: Box }
  let now = $state.raw<Step>()
  let before = $state.raw<Step[]>([])
  /** What the finger is at. */
  let drawing = $state.raw<Mark>()
  let saving = $state(false)

  let full = $derived<Box>({ x: 0, y: 0, w: picture?.naturalWidth ?? 1, h: picture?.naturalHeight ?? 1 })
  /** All of it while it is cropped. */
  let part = $derived(tool === 'crop' ? full : (now?.crop ?? full))
  /** Room for the handles of the crop, which stand out. */
  const EDGE = 12
  let scale = $derived(Math.max(0.001, Math.min((room[0] - 2 * EDGE) / part.w, (room[1] - 2 * EDGE) / part.h, 4)))
  let frame = $derived(now && tool === 'crop' ? now.crop : undefined)

  onMount(() => {
    const resized = new ResizeObserver(() => (room = [stage.clientWidth, stage.clientHeight]))
    resized.observe(stage)
    const loaded = new Image()
    loaded.onload = () => {
      picture = loaded
      now = { marks: [], crop: { x: 0, y: 0, w: loaded.naturalWidth, h: loaded.naturalHeight } }
    }
    loaded.onerror = () => { toast('This image cannot be edited.'); onclose() }
    loaded.src = image.url
    return () => resized.disconnect()
  })
  $effect(() => {
    if (!canvas || !picture || !now) return
    const dense = devicePixelRatio || 1
    const [width, height] = [Math.round(part.w * scale * dense), Math.round(part.h * scale * dense)]
    // Setting it clears it, and costs
    if (canvas.width !== width) canvas.width = width
    if (canvas.height !== height) canvas.height = height
    paint(canvas.getContext('2d')!, picture, drawing ? [...now.marks, drawing] : now.marks, part, scale * dense)
  })

  function to(step: Step) {
    before = [...before, now!]
    now = step
  }
  function undo() {
    now = before.at(-1) ?? now
    before = before.slice(0, -1)
  }

  let finger: number | undefined
  let held: { grip: Grip; from: Point; was: Step } | undefined
  const place = (event: PointerEvent): Point => {
    const { left, top } = canvas!.getBoundingClientRect()
    return [part.x + (event.clientX - left) / scale, part.y + (event.clientY - top) / scale]
  }
  function down(event: PointerEvent) {
    if (event.button || finger !== undefined || !now) return
    const at = place(event)
    if (tool === 'crop') {
      const grip = gripAt(now.crop, at, 26 / scale)
      if (!grip) return
      held = { grip, from: at, was: now }
    } else drawing = { kind: tool, colour, width: 4 / scale, points: [at] }
    finger = event.pointerId
    stage.setPointerCapture(event.pointerId)
  }
  function move(event: PointerEvent) {
    if (event.pointerId !== finger || !now) return
    const at = place(event)
    if (held) now = { ...now, crop: cropped(held.was.crop, held.grip, [at[0] - held.from[0], at[1] - held.from[1]], [full.w, full.h], Math.min(24 / scale, full.w, full.h)) }
    else if (drawing) drawing = { ...drawing, points: drawing.kind === 'draw' ? [...drawing.points, ...(event.getCoalescedEvents?.() ?? []).slice(0, -1).map(place), at] : [drawing.points[0]!, at] }
  }
  function up(event: PointerEvent) {
    if (event.pointerId !== finger) return
    finger = undefined
    if (held && now !== held.was) before = [...before, held.was]
    held = undefined
    const mark = drawing
    drawing = undefined
    if (mark && event.type === 'pointerup' && counts(mark)) to({ ...now!, marks: [...now!.marks, mark] })
  }

  async function save() {
    if (!picture || !now || saving) return
    saving = true
    const { x, y, w, h } = now.crop
    const crop = { x: Math.round(x), y: Math.round(y), w: Math.max(1, Math.round(w)), h: Math.max(1, Math.round(h)) }
    const out = document.createElement('canvas')
    out.width = crop.w
    out.height = crop.h
    paint(out.getContext('2d')!, picture, now.marks, crop, 1)
    const { name, type } = savedAs(image.alt ?? 'image', /^data:([^;,]*)/.exec(image.url)?.[1] ?? '')
    const blob = await new Promise<Blob | null>((resolve) => out.toBlob(resolve, type, 0.93))
    if (blob) await onsave(new File([blob], name, { type: blob.type }))
    else toast('This image is too large to edit here.')
    saving = false
  }
  function onkeydown(event: KeyboardEvent) {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'z') {
      event.preventDefault()
      undo()
    } else if (!event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey && finger === undefined) {
      const picked = tools.find((t) => t.key === event.key.toLowerCase())
      if (picked) tool = picked.id
    }
  }
</script>

<svelte:window {onkeydown} />

<section aria-label="Edit image" data-pinch>
  <header>
    <button class="plain" onclick={onclose}><X />Cancel</button>
    <button class="plain icon" aria-label="Undo" title="Undo (Ctrl Z)" disabled={!before.length} onclick={undo}><Undo2 /></button>
    <button class="primary" disabled={!before.length || saving} onclick={save}><Check />Save</button>
  </header>
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class={['stage', tool]} bind:this={stage} onpointerdown={down} onpointermove={move} onpointerup={up} onpointercancel={up}>
    <div class="paper" style:width="{part.w * scale}px" style:height="{part.h * scale}px">
      <canvas bind:this={canvas}></canvas>
      {#if frame}
        <div class="dim"><i style:left="{frame.x * scale}px" style:top="{frame.y * scale}px" style:width="{frame.w * scale}px" style:height="{frame.h * scale}px"></i></div>
        <div class="frame" style:left="{frame.x * scale}px" style:top="{frame.y * scale}px" style:width="{frame.w * scale}px" style:height="{frame.h * scale}px"><i></i><i></i><i></i><i></i></div>
      {/if}
    </div>
  </div>
  <footer>
    <div class="colours" role="radiogroup" aria-label="Colour" inert={tool === 'crop'}>
      {#each Object.entries(colours) as [name, value] (name)}
        <button class="plain" role="radio" aria-checked={colour === value} aria-label={name} title={name} style:--ink={value} onclick={() => (colour = value)}><i></i></button>
      {/each}
    </div>
    <div class="tools" role="radiogroup" aria-label="Tool">
      {#each tools as t (t.id)}
        <button class="plain" role="radio" aria-checked={tool === t.id} aria-keyshortcuts={t.key} title="{t.label} ({t.key.toUpperCase()})" onclick={() => (tool = t.id)}><t.icon />{t.label}</button>
      {/each}
    </div>
  </footer>
</section>

<style>
  section { position: absolute; inset: 0; z-index: 2; display: grid; grid-template-rows: auto minmax(0, 1fr) auto; background: var(--ground); }
  header { display: flex; align-items: center; gap: 0.5rem; padding: calc(0.6rem + env(safe-area-inset-top)) 0.75rem 0.6rem; }
  header button:first-child { margin-right: auto; }
  .stage { display: grid; place-items: center; min-width: 0; overflow: hidden; touch-action: none; user-select: none; cursor: crosshair; }
  .stage.crop { cursor: move; }
  .paper { position: relative; }
  canvas { display: block; width: 100%; height: 100%; }
  .dim { position: absolute; inset: 0; overflow: hidden; }
  .dim i { position: absolute; box-shadow: 0 0 0 100vmax #000a; }
  .frame { position: absolute; outline: 1px solid #fff; box-shadow: 0 0 0 2px #0006; }
  .frame i { position: absolute; width: 1.4rem; height: 1.4rem; border: 0 solid #fff; }
  .frame i:nth-child(1) { top: -4px; left: -4px; border-width: 4px 0 0 4px; }
  .frame i:nth-child(2) { top: -4px; right: -4px; border-width: 4px 4px 0 0; }
  .frame i:nth-child(3) { bottom: -4px; left: -4px; border-width: 0 0 4px 4px; }
  .frame i:nth-child(4) { right: -4px; bottom: -4px; border-width: 0 4px 4px 0; }
  footer { display: grid; justify-items: center; gap: 0.35rem; padding: 0.5rem 0.5rem max(0.6rem, env(safe-area-inset-bottom)); }
  .colours, .tools { display: flex; gap: 0.15rem; }
  .colours { transition: opacity 0.15s; }
  .colours[inert] { opacity: 0.3; }
  .colours button { width: 2.75rem; min-height: 2.75rem; padding: 0; }
  .colours i { width: 1.6rem; height: 1.6rem; border: 1px solid var(--edge); border-radius: 50%; background: var(--ink); }
  .colours [aria-checked='true'] i { outline: 2px solid var(--text); outline-offset: 3px; }
  .tools button { flex-direction: column; gap: 0.15rem; min-width: 4.9rem; min-height: 3.25rem; padding: 0.3rem 0.5rem; color: var(--quiet); font-size: 0.8rem; }
  .tools button :global(svg) { width: 1.35rem; height: 1.35rem; }
  .tools [aria-checked='true'] { background: color-mix(in oklab, var(--link) 18%, transparent); color: var(--link); }
</style>
