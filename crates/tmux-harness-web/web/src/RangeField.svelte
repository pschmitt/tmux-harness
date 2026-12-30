<!-- A size to slide, with a button for one step at either end, as Android has for its text. It counts once it is let go:
     what it changes would move it away from under the finger. -->
<script lang="ts">
  import { Minus, Plus, type Type } from '@lucide/svelte'

  let { icon: Icon, label, hint, less, more, value, min, max, step, says, onslide, onchange, onreset }: {
    icon: typeof Type
    label: string
    hint: string
    /** What the two buttons do. */
    less: string
    more: string
    value: number
    min: number
    max: number
    step: number
    says: (value: number) => string
    /** Where it is while it is moved, for a preview; undefined once it is let go. */
    onslide?: (value: number | undefined) => void
    onchange: (value: number) => void
    onreset: () => void
  } = $props()

  const id = $props.id()
  let slid = $state<number>()
  let now = $derived(slid ?? value)
  const by = (steps: number) => onchange(Math.min(max, Math.max(min, value + steps * step)))
</script>

<div class="range" role="group" aria-labelledby={id}>
  <p><Icon /><span><b {id}>{label}</b><small>{hint}</small></span><button class="plain" title="Reset to default" onclick={onreset}>{says(now)}</button></p>
  <div>
    <button class="plain icon" aria-label={less} title="Smaller" disabled={value <= min} onclick={() => by(-1)}><Minus /></button>
    <input
      type="range" aria-label={label} aria-valuetext={says(now)} {min} {max} {step} value={now} style:--at={(now - min) / (max - min)}
      oninput={(e) => onslide?.((slid = e.currentTarget.valueAsNumber))} onchange={(e) => { onslide?.((slid = undefined)); onchange(e.currentTarget.valueAsNumber) }}
    />
    <button class="plain icon" aria-label={more} title="Larger" disabled={value >= max} onclick={() => by(1)}><Plus /></button>
  </div>
</div>

<style>
  .range { padding: 0.8rem 1.1rem 0.7rem; }
  p { display: flex; align-items: center; gap: 1rem; }
  p > :global(svg) { width: 1.35rem; height: 1.35rem; color: var(--quiet); }
  p span { display: grid; flex: 1; gap: 0.1rem; line-height: 1.35; }
  b { font-weight: 550; }
  small { color: var(--quiet); font-size: 0.9rem; }
  p button { flex: none; margin-right: -0.6rem; padding-inline: 0.6rem; border-radius: 999px; color: var(--link); font-variant-numeric: tabular-nums; }
  div > div { display: flex; align-items: center; gap: 0.5rem; margin: 0.3rem -0.6rem 0; }
  div > .icon { flex: none; border-radius: 50%; }
  /* A thick track, a thin handle, and a gap between them */
  input[type='range'] { --track: linear-gradient(to right, var(--link) calc(var(--at) * 100%), color-mix(in oklab, var(--link) 26%, var(--tile)) 0); flex: 1; min-width: 0; height: 2.75rem; min-height: 0; margin: 0; padding: 0; border: 0; background: none; appearance: none; cursor: pointer; }
  input::-webkit-slider-runnable-track { height: 1rem; border-radius: 0.5rem; background: var(--track); }
  input::-moz-range-track { height: 1rem; border-radius: 0.5rem; background: var(--track); }
  input::-webkit-slider-thumb { width: 4px; height: 2.6rem; margin-top: -0.8rem; border: 0; border-radius: 2px; background: var(--link); box-shadow: 0 0 0 5px var(--tile); appearance: none; }
  input::-moz-range-thumb { width: 4px; height: 2.6rem; border: 0; border-radius: 2px; background: var(--link); box-shadow: 0 0 0 5px var(--tile); }
  input:focus-visible { outline: none; }
  input:focus-visible::-webkit-slider-thumb { outline: 2px solid var(--text); outline-offset: 3px; }
</style>
