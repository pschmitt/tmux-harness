<script lang="ts">
  /** The lines of a unified diff. */
  let { lines }: { lines: string[] } = $props()
  const kind = (line: string) => (line.startsWith('+') ? 'plus' : line.startsWith('-') ? 'minus' : line.startsWith('@@') ? 'place' : '')
</script>

<pre class="diff">{#each lines as line}<span class={kind(line)}>{line}{'\n'}</span>{/each}</pre>

<style>
  /* The box around it comes from where it is used */
  pre.diff.diff { padding-inline: 0; }
  .diff span { display: block; width: max-content; min-width: 100%; padding-inline: 1rem; }
  .plus { background: color-mix(in oklab, var(--done) 16%, transparent); color: var(--done); }
  .minus { background: color-mix(in oklab, var(--failed) 16%, transparent); color: var(--failed); }
  .place { color: var(--working); }
</style>
