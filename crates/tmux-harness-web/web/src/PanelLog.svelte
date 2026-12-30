<script lang="ts">
  import { ArrowDown } from '@lucide/svelte'
  import { flushSync, onMount, untrack } from 'svelte'
  import { backoff, listen, pause } from './lib/api'
  import { fonts } from './lib/fonts.svelte'
  import { BOLD, DIM, INVERSE, ITALIC, LogBuffer, STRIKE, UNDERLINE, parseAnsi, setting, type Patch, type Span } from './lib/panels'

  let { path: from, onstatus, onlink }: {
    /** The stream of a panel or of a command in the background. */
    path: string
    onstatus?: (status: { running: boolean; exitStatus: number | null }) => void
    onlink: (problem: string) => void
  } = $props()

  let scroller: HTMLElement
  let lines: HTMLElement
  let atEnd = $state(true)
  let empty = $state('Connecting')
  const log = new LogBuffer()

  const toEnd = () => {
    atEnd = true
    scroller.scrollTop = scroller.scrollHeight
  }
  let top = 0
  function scrolled() {
    // Only going up leaves the end: lines that came in meanwhile may be noticed here first
    const up = scroller.scrollTop < top
    top = scroller.scrollTop
    if (up || !atEnd) atEnd = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 24
  }

  let probe: HTMLElement
  let columns = 0
  let drawn = false
  let look = $state({ size: 0, wrap: true })
  /** How much wider than the probe says: signs of another font are not always as wide. */
  let stretch = 1
  /** The widest line so far counts, so that the size does not change with every line. */
  function measure(rows: Iterable<Element>) {
    for (const row of rows) {
      const text = row.textContent.trimEnd()
      columns = Math.max(columns, [...text].length)
      drawn ||= /[\u2500-\u257f]/.test(text)
    }
  }
  function fit() {
    const rem = parseFloat(getComputedStyle(document.documentElement).fontSize)
    const { paddingLeft, paddingRight, fontSize } = getComputedStyle(scroller)
    const usual = parseFloat(fontSize)
    const least = Math.min(usual, 0.6 * rem)
    const room = scroller.clientWidth - parseFloat(paddingLeft) - parseFloat(paddingRight) - 1
    for (let i = 0; i < 3; i++) {
      // The probe is 100 characters at 10px
      const next = setting(columns, drawn, room, usual, least, (probe.offsetWidth / 1000) * stretch)
      if (next.size !== look.size || next.wrap !== look.wrap) {
        look = next
        flushSync()
      }
      const wide = lines.scrollWidth
      if (next.wrap || wide <= room + 1 || next.size <= least) return
      stretch *= (wide + 1) / room
    }
  }

  // Another font or size was chosen
  $effect(() => {
    void [fonts.panels, fonts.names.panels, fonts.panelSize]
    untrack(() => {
      stretch = 1
      fit()
      if (atEnd) toEnd()
    })
  })

  const ink = (colour: number | string | undefined, set: (value: string) => void, name: string, classes: string[]) => {
    if (typeof colour === 'number') classes.push(`${name}${colour}`)
    else if (colour) set(colour)
  }
  /** Text nodes and spans only: what a command prints is never markup. */
  function node(span: Span): Node {
    if (span.fg === undefined && span.bg === undefined && !span.style) return document.createTextNode(span.text)
    const element = document.createElement('span')
    element.textContent = span.text
    const classes: string[] = []
    const inverse = span.style & INVERSE
    const [fg, bg] = inverse ? [span.bg, span.fg] : [span.fg, span.bg]
    if (inverse) classes.push('inverse')
    ink(fg, (v) => (element.style.color = v), 'f', classes)
    ink(bg, (v) => (element.style.backgroundColor = v), 'b', classes)
    for (const [bit, name] of [[BOLD, 'bold'], [DIM, 'dim'], [ITALIC, 'italic'], [UNDERLINE, 'under'], [STRIKE, 'strike']] as const) {
      if (span.style & bit) classes.push(name)
    }
    element.className = classes.join(' ')
    return element
  }
  function write(row: Element, line: string) {
    row.replaceChildren(...parseAnsi(line).map(node))
  }
  function draw({ drop, changed, length }: Patch) {
    // Lines cut off the top: the browser keeps what one reads in place
    for (let i = 0; i < drop; i++) lines.firstChild?.remove()
    while (lines.childElementCount > length) lines.lastChild!.remove()
    const added = document.createDocumentFragment()
    for (let i = lines.childElementCount; i < length; i++) {
      const row = document.createElement('div')
      write(row, log.lines[i]!)
      added.append(row)
    }
    const old = lines.childElementCount
    for (const i of changed) if (i < old) write(lines.children[i]!, log.lines[i]!)
    const fresh = [...added.children, ...changed.filter((i) => i < old).map((i) => lines.children[i]!)]
    lines.append(added)
    measure(fresh)
    fit()
    empty = length ? '' : 'No output yet'
  }

  onMount(() => {
    const stop = new AbortController()
    const resized = new ResizeObserver(() => {
      fit()
      if (atEnd) toEnd()
    })
    resized.observe(scroller)
    void document.fonts.ready.then(() => {
      if (stop.signal.aborted) return
      stretch = 1
      fit()
      if (atEnd) toEnd()
    })
    const path = untrack(() => from)
    void (async () => {
      for (let failures = 0; !stop.signal.aborted; failures++) {
        let gone = false
        await listen(path, (frame) => {
          if (frame.type === 'gone') return void (gone = true)
          failures = 0
          onlink('')
          const patch = log.apply(frame)
          onstatus?.({ running: log.running, exitStatus: log.exitStatus })
          if (!patch) return
          // The event of a scroll comes a frame later: do not take back what it started
          scrolled()
          draw(patch)
          if (atEnd) toEnd()
        }, stop.signal)
        if (stop.signal.aborted) return
        if (gone) {
          if (!log.lines.length) empty = 'Output no longer available'
          return onlink('')
        }
        onlink('Reconnecting')
        await pause(backoff(failures), stop.signal)
      }
    })()
    return () => {
      stop.abort()
      resized.disconnect()
    }
  })
</script>

<div class="wrap">
  <span class="probe" bind:this={probe} aria-hidden="true">{'0'.repeat(100)}</span>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="log" bind:this={scroller} onscroll={scrolled} tabindex="0" role="log" aria-label="Output" aria-live="off">
    <div class={['lines', { folds: look.wrap }]} style:font-size={look.size ? `${look.size}px` : undefined} bind:this={lines}></div>
    {#if empty}<p>{empty}</p>{/if}
  </div>
  {#if !atEnd}<button class="follow" onclick={toEnd}><ArrowDown />Follow</button>{/if}
</div>

<style>
  .wrap { position: relative; display: flex; flex: 1; min-height: 0; }
  /* Dark in both schemes, as the terminal: programs pick their colours for one */
  .log {
    flex: 1; min-width: 0; overflow: auto; overflow-anchor: auto; padding: 0.65rem 0.9rem; background: var(--paper); color: var(--ink); color-scheme: dark; font: var(--panel-size)/1.45 var(--panel-font);
  }
  .log:focus-visible { outline-offset: -2px; }
  .lines { width: max-content; min-width: 100%; white-space: pre; font-variant-ligatures: none; }
  .lines.folds { width: auto; white-space: pre-wrap; overflow-wrap: anywhere; }
  .probe { position: absolute; visibility: hidden; font: 10px var(--panel-font); white-space: pre; pointer-events: none; }
  .lines > :global(div) { min-height: 1.45em; }
  p { color: var(--c8); }
  .lines :global(.inverse) { color: var(--paper); background: var(--ink); }
  .lines :global(.f0) { color: var(--c0); } .lines :global(.b0) { background: var(--c0); }
  .lines :global(.f1) { color: var(--c1); } .lines :global(.b1) { background: var(--c1); }
  .lines :global(.f2) { color: var(--c2); } .lines :global(.b2) { background: var(--c2); }
  .lines :global(.f3) { color: var(--c3); } .lines :global(.b3) { background: var(--c3); }
  .lines :global(.f4) { color: var(--c4); } .lines :global(.b4) { background: var(--c4); }
  .lines :global(.f5) { color: var(--c5); } .lines :global(.b5) { background: var(--c5); }
  .lines :global(.f6) { color: var(--c6); } .lines :global(.b6) { background: var(--c6); }
  .lines :global(.f7) { color: var(--c7); } .lines :global(.b7) { background: var(--c7); }
  .lines :global(.f8) { color: var(--c8); } .lines :global(.b8) { background: var(--c8); }
  .lines :global(.f9) { color: var(--c9); } .lines :global(.b9) { background: var(--c9); }
  .lines :global(.f10) { color: var(--c10); } .lines :global(.b10) { background: var(--c10); }
  .lines :global(.f11) { color: var(--c11); } .lines :global(.b11) { background: var(--c11); }
  .lines :global(.f12) { color: var(--c12); } .lines :global(.b12) { background: var(--c12); }
  .lines :global(.f13) { color: var(--c13); } .lines :global(.b13) { background: var(--c13); }
  .lines :global(.f14) { color: var(--c14); } .lines :global(.b14) { background: var(--c14); }
  .lines :global(.f15) { color: var(--c15); } .lines :global(.b15) { background: var(--c15); }
  /* A background without a colour of its own keeps the text readable */
  .lines :global(:is(.b1, .b2, .b3, .b4, .b5, .b6, .b7, .b9, .b10, .b11, .b12, .b13, .b14, .b15):not([class*='f'])) { color: var(--paper); }
  .lines :global(.bold) { font-weight: 700; }
  .lines :global(.dim) { opacity: 0.65; }
  .lines :global(.italic) { font-style: italic; }
  .lines :global(.under) { text-decoration: underline; }
  .lines :global(.strike) { text-decoration: line-through; }
  .follow { position: absolute; bottom: 0.6rem; left: 50%; min-height: 2.1rem; border-radius: 999px; box-shadow: var(--shadow); font-size: 0.9rem; translate: -50% 0; }
</style>
