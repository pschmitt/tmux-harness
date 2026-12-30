<!-- In place of the prompt's buttons while it listens: how loud it is, how long, in which language, and what becomes of it. -->
<script lang="ts">
  import { ArrowUp, Check, Languages, X } from '@lucide/svelte'
  import type { Dictation } from './lib/dictation.svelte'
  import { languageBase, languageName, languageShort } from './lib/speech'

  let { voice, held, away, sends, oncancel, ondone, onsend }: {
    voice: Dictation
    /** By a finger on the microphone, which decides; `away`: it left the button, and lets go of it all. */
    held: boolean
    away: boolean
    /** Letting go sends it. */
    sends: boolean
    oncancel: () => void
    ondone: () => void
    /** None while it could not be sent. */
    onsend?: () => void
  } = $props()

  const BARS = 24
  let levels = $state.raw<number[]>(Array(BARS).fill(0))
  let time = $state('0:00')
  $effect(() => {
    // A picture of the last two seconds. The level itself comes when it changes
    const step = setInterval(() => {
      levels = [...levels.slice(1), voice.ready ? voice.level : 0]
      const seconds = Math.floor((performance.now() - voice.since) / 1000)
      time = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`
    }, 80)
    return () => clearInterval(step)
  })
  let hint = $derived(away ? 'Release to cancel' : held ? (sends ? 'Release to send' : 'Release to finish') : '')
  let name = $derived(languageName(voice.language))
</script>

<div class={['voice', { held, away }]} role="group" aria-label="Voice typing">
  {#if !held}<button type="button" class="plain icon" aria-label="Cancel" title="Cancel (Esc)" onclick={oncancel}><X /></button>{/if}
  <span class={['levels', { ready: voice.ready && !voice.ending }]} aria-hidden="true">{#each levels as level, i (i)}<i style:transform="scaleY({(0.12 + 0.88 * level).toFixed(2)})"></i>{/each}</span>
  <time role="timer" aria-label="Recording time">{time}</time>
  {#if hint}<span class="hint">{hint}</span>
  {:else if voice.strange}<span class="hint" role="status">{languageBase(voice.strange)} not downloaded</span>{/if}
  {#if !held}
    {#if voice.languages.length > 1}
      <button type="button" class="plain tongue" aria-label="Language: {name}" title={voice.turns ? `${name}, automatic` : `${name}. Switch language`} disabled={voice.ending} onclick={() => voice.turn()}><Languages />{languageShort(voice.language)}</button>
    {/if}
    <button type="button" class="plain done" aria-label="Done" title="Done" disabled={voice.ending} onclick={ondone}><Check /><span>Done</span></button>
    <button type="button" class="icon send" aria-label="Send" title="Send" disabled={!onsend || voice.ending} onclick={onsend}><ArrowUp /></button>
  {/if}
</div>

<style>
  .voice { display: flex; flex: 1 1 12rem; order: 3; align-items: center; gap: 0.35rem; min-width: 0; min-height: 2.5rem; animation: come 0.16s ease-out; }
  @keyframes come { from { opacity: 0; transform: translateY(0.25rem); } }
  .levels { display: flex; flex: 1 1 0; align-items: center; justify-content: flex-end; gap: 2px; min-width: 0; height: 1.6rem; padding-inline: 0.35rem; overflow: hidden; }
  i { flex: 0 1 3px; min-width: 2px; height: 100%; border-radius: 2px; background: var(--quiet); opacity: 0.45; transition: transform 0.09s linear; }
  .ready i { background: var(--link); opacity: 1; }
  .held { padding-inline: 0.4rem 0.6rem; }
  .away i { background: var(--failed); }
  time { flex: none; min-width: 2.2rem; color: var(--quiet); font-size: 0.88rem; font-variant-numeric: tabular-nums; }
  .hint { overflow: hidden; color: var(--quiet); font-size: 0.88rem; text-overflow: ellipsis; white-space: nowrap; }
  .away .hint { color: var(--failed); }
  button { flex: none; }
  .icon { width: 2.5rem; min-height: 2.5rem; padding: 0; border-radius: 1.25rem; }
  .tongue, .done { display: inline-flex; align-items: center; gap: 0.3rem; min-height: 2.5rem; padding-inline: 0.55rem; border-radius: 1.25rem; font-weight: 600; }
  .done { color: var(--link); }
  .send { --on: var(--agent, var(--link)); border: 0; background: var(--on); color: oklch(from var(--on) clamp(0, (0.72 - l) * 1000, 1) 0 h); }
  .send :global(svg) { width: 1.3rem; height: 1.3rem; }
  .send:disabled { opacity: 0.4; }
  @media (max-width: 24rem) { .done span { display: none; } }
  @media (prefers-reduced-motion: reduce) { .voice { animation: none; } i { transition: none; } }
</style>
