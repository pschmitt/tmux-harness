<script lang="ts">
  import { ArrowDown } from '@lucide/svelte'
  import { onMount, untrack } from 'svelte'
  import { backoff, listen, pause } from './lib/api'
  import { BOLD, DIM, INVERSE, ITALIC, LogBuffer, STRIKE, UNDERLINE, parseAnsi, type Patch, type Span } from './lib/panels'
  import { panelPath } from './lib/panels.svelte'

  let { conversation, pane, onstatus, onlink }: {
    conversation: string
    pane: string
    onstatus: (status: { running: boolean; exitStatus: number | null }) => void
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
    lines.append(added)
    empty = length ? '' : 'No output yet'
  }

  onMount(() => {
    const stop = new AbortController()
    const resized = new ResizeObserver(() => { if (atEnd) toEnd() })
    resized.observe(scroller)
    const path = untrack(() => panelPath(conversation, pane, 'stream'))
    void (async () => {
      for (let failures = 0; !stop.signal.aborted; failures++) {
        await listen(path, (frame) => {
          failures = 0
          onlink('')
          const patch = log.apply(frame)
          onstatus({ running: log.running, exitStatus: log.exitStatus })
          if (!patch) return
          draw(patch)
          if (atEnd) toEnd()
        }, stop.signal)
        if (stop.signal.aborted) return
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
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div class="log" bind:this={scroller} onscroll={scrolled} tabindex="0" role="log" aria-label="Output" aria-live="off">
    <div class="lines" bind:this={lines}></div>
    {#if empty}<p>{empty}</p>{/if}
  </div>
  {#if !atEnd}<button class="follow" onclick={toEnd}><ArrowDown />Follow</button>{/if}
</div>

<style>
  .wrap { position: relative; display: flex; flex: 1; min-height: 0; }
  /* Dark in both schemes, as the terminal: programs pick their colours for one */
  .log {
    --c0: #2b3242; --c1: #f08a93; --c2: #a5d492; --c3: #f0cf85; --c4: #8bb4f5; --c5: #cfa3ee; --c6: #86d2d8; --c7: #cfd6e3;
    --c8: #6b768c; --c9: #ffa6ad; --c10: #bfe8ae; --c11: #ffe1a3; --c12: #adcbff; --c13: #e2c0fb; --c14: #a9e8ec; --c15: #f5f8fd;
    --ink: #dde3ee; --paper: #12161f;
    flex: 1; min-width: 0; overflow: auto; overflow-anchor: auto; padding: 0.65rem 0.9rem; background: var(--paper); color: var(--ink); color-scheme: dark; font: 0.82rem/1.45 var(--mono);
  }
  .log:focus-visible { outline-offset: -2px; }
  .lines { white-space: pre-wrap; overflow-wrap: anywhere; font-variant-ligatures: none; }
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
