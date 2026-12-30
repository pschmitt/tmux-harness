<!-- Stands in for what is still loading, in its shape. How much is to come nobody knows, so the bar only says that
     something moves; `step` says what. -->
<script lang="ts">
  type Kind = 'talk' | 'rows' | 'text'
  let { label, step = 'Loading', kind = 'talk' }: { label: string; step?: string; kind?: Kind } = $props()

  /** When to admit that it takes long, in ms. */
  const LONG = 5000
  let long = $state(false)
  $effect(() => {
    const timer = setTimeout(() => (long = true), LONG)
    return () => clearTimeout(timer)
  })

  /** The widths of the lines, in percent; a step of the agent's work is one line with an icon. */
  const shapes: Record<Kind, { icon?: boolean; lines: number[] }[]> = {
    talk: [{ lines: [94, 88, 62] }, { icon: true, lines: [46] }, { lines: [90, 54] }, { icon: true, lines: [38] }, { icon: true, lines: [57] }, { lines: [92, 84, 40] }],
    rows: [52, 38, 64, 45, 57, 33].map((width) => ({ icon: true, lines: [width] })),
    text: [{ lines: [70, 92, 84, 48, 88, 63, 78, 35] }],
  }
</script>

<div class={['skeleton', kind]} role="status">
  <span class="sr">{label}</span>
  <div class="now"><span class="bar"><i></i></span><small>{long ? `${step}. The connection is slow` : step}</small></div>
  {#each shapes[kind] as { icon, lines }, n (n)}
    <div class="part" style:--n={n} aria-hidden="true">
      {#if icon}<i></i>{/if}
      <span>{#each lines as width, l (l)}<b style:width="{width}%"></b>{/each}</span>
    </div>
  {/each}
</div>

<style>
  /* What comes at once shows no trace of it */
  .skeleton { display: flex; flex: 1; flex-direction: column; gap: 1.15rem; width: 100%; padding: 0.25rem 0; animation: come 0.25s ease-out 0.15s backwards; }
  /* A conversation is read from its end */
  .talk .now { position: sticky; bottom: 0; order: 1; padding: 0.5rem 0; }
  .rows { gap: 1.45rem; padding: 0.8rem 0.7rem; }
  .now { display: flex; align-items: center; gap: 0.75rem; }
  .now small { flex: none; color: var(--quiet); font-size: 0.875rem; }
  .bar { flex: 1; height: 3px; overflow: hidden; border-radius: 999px; background: color-mix(in oklab, var(--link) 18%, transparent); }
  .bar i { display: block; width: 35%; height: 100%; border-radius: inherit; background: var(--link); animation: pass 1.3s ease-in-out infinite; }
  .part { display: flex; align-items: center; gap: 0.75rem; animation: breathe 1.1s ease-in-out calc(var(--n) * 0.12s) infinite alternate; }
  .part span { display: grid; flex: 1; gap: 0.7rem; min-width: 0; }
  .part i, b { display: block; background: color-mix(in oklab, var(--quiet) 26%, transparent); }
  .part i { flex: none; width: 1.2rem; height: 1.2rem; border-radius: 6px; }
  b { height: 0.75rem; border-radius: 999px; }
  @keyframes come { from { opacity: 0; } }
  @keyframes pass { from { transform: translateX(-100%); } to { transform: translateX(286%); } }
  @keyframes breathe { to { opacity: 0.4; } }
</style>
