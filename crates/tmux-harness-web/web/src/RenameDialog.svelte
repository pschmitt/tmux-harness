<script lang="ts">
  import { hostOf } from './lib/hosts'
  import { label, renaming } from './lib/label.svelte'

  let box: HTMLDialogElement
  let title = $state('')
  let busy = $state(false)
  $effect(() => {
    if (!renaming.asked || box.open) return
    title = renaming.asked.title
    box.showModal()
  })

  async function save(to: string) {
    const { id } = renaming.asked!
    busy = true
    const saved = await label({ id, host: hostOf(id) }, { title: to })
    busy = false
    if (saved) box.close()
  }
  function submit(event: SubmitEvent) {
    event.preventDefault()
    void save(title)
  }
</script>

<dialog bind:this={box} onclose={() => (renaming.asked = undefined)} aria-labelledby="rename-title">
  <form onsubmit={submit}>
    <h2 id="rename-title">Rename conversation</h2>
    <input type="text" aria-label="Name" maxlength="200" bind:value={title} />
    <div class="actions">
      {#if renaming.asked?.renamed}<button type="button" disabled={busy} onclick={() => save('')}>Use the agent's title</button>{/if}
      <button type="button" onclick={() => box.close()}>Cancel</button>
      <button class="primary" disabled={busy || !title.trim()}>Rename</button>
    </div>
  </form>
</dialog>

<style>
  input { width: 100%; margin: 0.6rem 0 1rem; }
</style>
