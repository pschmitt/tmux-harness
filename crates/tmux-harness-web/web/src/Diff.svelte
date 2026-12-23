<script lang="ts">
  /** The lines of a unified diff. */
  let { lines, wrap = false }: { lines: string[]; wrap?: boolean } = $props()
  const kind = (line: string) => (line.startsWith('+') ? 'plus' : line.startsWith('-') ? 'minus' : line.startsWith('@@') ? 'place' : '')
</script>

<pre class={['diff', { wrap }]}>{#each lines as line}<span class={kind(line)}>{line}{'\n'}</span>{/each}</pre>

<style>
  /* The box around it comes from where it is used */
  pre.diff.diff { padding-inline: 0; }
  .diff span { display: block; width: max-content; min-width: 100%; padding-inline: 1rem; }
  /* A folded line stays clear of the column of its + and - */
  .wrap span { width: auto; padding-left: calc(1rem + 1ch); white-space: pre-wrap; overflow-wrap: anywhere; text-indent: -1ch; }
  .plus { background: color-mix(in oklab, var(--done) 16%, transparent); color: var(--done); }
  .minus { background: color-mix(in oklab, var(--failed) 16%, transparent); color: var(--failed); }
  .place { color: var(--blue); }
</style>
