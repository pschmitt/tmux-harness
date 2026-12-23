<script lang="ts">
  import { stateLabel } from './lib/sessions.svelte'
  import type { State } from './lib/types'

  /** An empty `label` where the word stands next to it. */
  let { state = 'idle', label = stateLabel[state] }: { state?: State; label?: string } = $props()

  // The symbols of TermuxPP and the tmux status bar (Material Design Icons)
  const shapes: Record<State, string> = {
    working: 'M6,2H18V8L14,12L18,16V22H6V16L10,12L6,8V2M16,16.5L12,12.5L8,16.5V20H16V16.5M12,11.5L16,7.5V4H8V7.5L12,11.5M10,6H14V6.75L12,8.75L10,6.75V6Z',
    waiting: 'M21,19V20H3V19L5,17V11C5,7.9 7.03,5.17 10,4.29C10,4.19 10,4.1 10,4A2,2 0 0,1 12,2A2,2 0 0,1 14,4C14,4.1 14,4.19 14,4.29C16.97,5.17 19,7.9 19,11V17L21,19M14,21A2,2 0 0,1 12,23A2,2 0 0,1 10,21Z',
    done: 'M21,7L9,19L3.5,13.5L4.91,12.09L9,16.17L19.59,5.59L21,7Z',
    error: 'M12,2C17.53,2 22,6.47 22,12C22,17.53 17.53,22 12,22C6.47,22 2,17.53 2,12C2,6.47 6.47,2 12,2M15.59,7L12,10.59L8.41,7L7,8.41L10.59,12L7,15.59L8.41,17L12,13.41L15.59,17L17,15.59L13.41,12L17,8.41L15.59,7Z',
    idle: 'M12,8a4,4 0 1,0 0,8a4,4 0 1,0 0,-8z',
  }
</script>

<svg class={state} viewBox="0 0 24 24" role={label ? 'img' : undefined} aria-label={label || undefined} aria-hidden={!label}>
  {#if label}<title>{label}</title>{/if}
  <path d={shapes[state]} />
</svg>

<style>
  svg { display: block; flex: none; width: 1.3rem; height: 1.3rem; }
  path { fill: var(--state); stroke: none; }
  .working { animation: turn 5s ease-in-out infinite; }
  .waiting { transform-origin: 50% 10%; animation: ring 4s ease-in-out infinite; }
  @keyframes turn { 0%, 82% { rotate: 0deg; } 100% { rotate: 180deg; } }
  @keyframes ring { 0%, 76%, 100% { rotate: 0deg; } 80%, 88% { rotate: 16deg; } 84%, 92% { rotate: -16deg; } }
</style>
