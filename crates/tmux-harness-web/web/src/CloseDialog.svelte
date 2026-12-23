<script lang="ts">
  import { call, reason, session as path } from './lib/api'
  import { closing } from './lib/closing.svelte'
  import { daemon, hostOf } from './lib/hosts'
  import { sessions } from './lib/sessions.svelte'
  import { toast } from './lib/toasts.svelte'
  import type { Session } from './lib/types'

  let { onclosed, onopen }: { onclosed: (id: string) => void; onopen: (id: string) => void } = $props()

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  $effect(() => { if (closing.asked && !box.open) box.showModal() })

  async function close() {
    const { id } = closing.asked!
    busy = true
    try {
      const closed = await call<{ resume?: string; label: string }>('POST', `${path(id)}/close`)
      sessions.remove(id)
      const { resume } = closed
      toast(`Closed ${closed.label}`, resume ? { label: 'Reopen', run: () => void reopen(hostOf(id), resume) } : undefined)
      onclosed(id)
    } catch (error) {
      toast(`Not closed: ${reason(error)}`)
    } finally {
      busy = false
      box.close()
    }
  }

  async function reopen(host: string, token: string) {
    try {
      const back = sessions.put(host, await call<Session>('POST', daemon(host, 'sessions/resume'), { token }))
      onopen(back.id)
    } catch (error) {
      toast(`Not reopened: ${reason(error)}`)
    }
  }
</script>

<dialog bind:this={box} onclose={() => (closing.asked = undefined)}>
  <h2>Close this conversation?</h2>
  <p>The agent ends and its tmux pane closes{closing.asked?.phase === 'working' ? ', although it is still working' : ''}. You can reopen it later from History.</p>
  <div class="actions">
    <button onclick={() => box.close()}>Keep open</button>
    <button class="danger" disabled={busy} onclick={close}>Close conversation</button>
  </div>
</dialog>
