<script lang="ts">
  import HostIcon from './HostIcon.svelte'
  import { sessions } from './lib/sessions.svelte'

  let { host = $bindable(), onchange }: { host: string; onchange: () => void } = $props()
</script>

{#if sessions.several}
  <fieldset>
    <legend>Host</legend>
    {#each sessions.hosts as h (h.name)}
      <label title={h.problem}>
        <input type="radio" name="host" value={h.name} bind:group={host} {onchange} disabled={h.link !== 'live' && sessions.link === 'live'} /><HostIcon host={h.name} />{h.label}
      </label>
    {/each}
  </fieldset>
{/if}

<style>
  fieldset { display: flex; flex-wrap: wrap; gap: 0.3rem; margin: 0; padding: 0; border: 0; }
  legend { margin-bottom: 0.25rem; padding: 0; }
  label { display: flex; align-items: center; gap: 0.5rem; min-height: 2.4rem; padding: 0 0.9rem; border: 1px solid var(--edge); border-radius: 12px; background: var(--well); cursor: pointer; }
  label:has(:checked) { border-color: var(--link); background: color-mix(in oklab, var(--link) 18%, var(--solid)); }
  label:has(:disabled) { opacity: 0.5; cursor: default; }
  label:focus-within { outline: 2px solid var(--link); outline-offset: 2px; }
  input { position: absolute; width: 1px; height: 1px; min-height: 0; margin: 0; opacity: 0; }
</style>
