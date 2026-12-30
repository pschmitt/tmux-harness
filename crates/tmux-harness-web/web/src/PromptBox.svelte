<script lang="ts">
  import type { Snippet } from 'svelte'
  import { prefs } from './lib/prefs.svelte'
  import { program } from './lib/programs'
  import type { Session } from './lib/types'

  /** The frame of the prompt: for the one that is written in, and for its picture beside it while a swipe pulls that in. */
  let { session, listening = false, held = false, children, row, onsubmit, onmousedown }: {
    session: Session
    /** What is said takes the place of the text, and its bar that of the buttons; `held`: except for the microphone. */
    listening?: boolean
    held?: boolean
    /** The files, the text and the buttons. */
    children: Snippet
    /** What the traditional one has between its buttons. */
    row: Snippet
    onsubmit?: () => void
    onmousedown?: (event: MouseEvent) => void
  } = $props()
  let tall = $derived(prefs.promptBox === 'traditional')
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class={['pill', { tall, listening, held }]} {onmousedown}>
  <form style:--agent={session.color ?? program(session.agent)?.color} onsubmit={(event) => { event.preventDefault(); onsubmit?.() }}>{@render children()}</form>
  <!-- Not in the form: its buttons are none of the form's, and the pickers have forms of their own -->
  {#if tall && !listening}{@render row()}{/if}
</div>

<style>
  /* TermuxPP's prompt, with its measures: a flat pill, a tone above the page */
  .pill {
    --fill: light-dark(color-mix(in srgb, var(--text) 5%, var(--page)), color-mix(in srgb, var(--text) 7%, var(--page)));
    --knob: light-dark(color-mix(in srgb, var(--text) 12%, var(--page)), color-mix(in srgb, var(--text) 16%, var(--page)));
    --tone: light-dark(color-mix(in srgb, var(--link) 14%, var(--page)), color-mix(in srgb, var(--link) 24%, var(--page)));
    position: relative; display: grid; grid-template-columns: minmax(0, 1fr); min-width: 0;
  }
  form { position: relative; display: flex; flex-wrap: wrap; align-items: flex-end; padding: 4px 4px 4px 6px; border-radius: 1.5rem; background: var(--fill); }
  form > :global(button.icon) { position: relative; width: 2.5rem; min-height: 2.5rem; padding: 0; border: 0; border-radius: 1.25rem; }
  form > :global(button.icon)::after { content: ''; position: absolute; inset: -0.25rem 0; }
  /* Smaller than the others, as it is there all the time */
  form > :global(button.attach) { width: 2.25rem; min-height: 2.25rem; margin: 0.125rem 0.375rem 0.125rem 0.125rem; }
  form > :global(.mic) { background: none; color: var(--quiet); }
  form > :global(.mic:hover:not(:disabled)) { color: var(--text); }
  form > :global(.mic.hearing) { background: var(--tone); color: var(--link); animation: hear 1.4s ease-in-out infinite alternate; }
  @keyframes hear { to { box-shadow: 0 0 0 0.3rem color-mix(in oklab, var(--link) 22%, transparent); } }
  form > :global(:is(.send, .stop)) { margin-left: 2px; }
  form > :global(.send) { --on: var(--agent, var(--link)); background: var(--on); color: oklch(from var(--on) clamp(0, (0.72 - l) * 1000, 1) 0 h); }
  form > :global(:is(.send, .mic)) :global(svg) { width: 1.3rem; height: 1.3rem; }
  form > :global(.send:disabled) { opacity: 0.4; }
  form > :global(.stop) { display: inline-flex; align-items: center; justify-content: center; gap: 0.4rem; background: #d9534f; color: #fff; font-weight: 650; transition: width 0.16s ease-out; }
  form > :global(.stop) :global(svg) { width: 0.95rem; height: 0.95rem; }
  form > :global(.stop.armed) { width: 6.5rem; }
  form > :global(.stop.stopping) { width: 7.5rem; opacity: 0.6; }
  @media (pointer: coarse) {
    form > :global(button.icon) { margin-bottom: 2px; }
    form > :global(button.attach) { margin: 0.25rem 0.375rem 0.25rem 0.125rem; }
  }
  @media (forced-colors: active) { .pill:not(.tall) form { border: 1px solid; } }

  .listening form > :global(:is(button.attach, .stop, .send)), .listening:not(.held) form > :global(.mic) { display: none; }
  .listening form > :global(.prompt-field) { flex-basis: 100%; padding-inline: 0.4rem; }
  .listening form > :global(.mic) { order: 4; }

  /* The text on top and a row of buttons below it, as in the box of the start page */
  .tall { display: flex; flex-wrap: wrap; align-items: center; padding: 0.45rem; border: 1px solid var(--prompt-edge); border-radius: var(--prompt-round); background: var(--prompt); box-shadow: var(--prompt-shadow); transition: border-color 0.15s; }
  .tall:focus-within { border-color: var(--prompt-focus); }
  .tall form { display: contents; }
  .tall form > :global(.prompt-field) { order: 1; flex: 1 0 100%; padding-inline: 0.5rem; }
  .tall form > :global(.prompt-field)::before { right: 0.5rem; left: 0.5rem; }
  .tall form > :global(button.icon) { order: 4; flex: none; margin-block: 0; }
  .tall form > :global(button.attach) { order: 2; width: 2.5rem; min-height: 2.5rem; margin: 0; background: var(--prompt-knob); }
  .tall form > :global(button.attach:hover) { background: color-mix(in oklab, var(--text) 12%, var(--prompt-knob)); }
  .tall > :global(.controls) { order: 3; margin-left: 0.25rem; }
</style>
