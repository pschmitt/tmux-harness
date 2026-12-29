<script lang="ts">
  import { RefreshCw, TimerReset, TriangleAlert, Undo2 } from '@lucide/svelte'
  import CloseButton from './CloseButton.svelte'
  import ProgramIcon from './ProgramIcon.svelte'
  import { newId } from './lib/api'
  import { touch } from './lib/layout'
  import { canUse, changedText, facts, kinds, outcomeText, room } from './lib/resets'
  import { resetting, useReset } from './lib/resets.svelte'
  import { sessions } from './lib/sessions.svelte'
  import { toast } from './lib/toasts.svelte'
  import { resetText } from './lib/usage'
  import { usage } from './lib/usage.svelte'

  let box: HTMLDialogElement
  let busy = $state.raw(false)
  /** Stands for this one use, also when it is asked again. */
  let operation = newId()
  /** What was agreed to: after an answer that got lost, the same is asked again. */
  let sent = $state.raw<{ available: number; id?: string }>()
  let problem = $state.raw('')
  let picked = $state.raw<string>()

  let asked = $derived(resetting.asked)
  let account = $derived(asked && usage.of(asked.host, asked.agentId))
  let saved = $derived(account?.resets)
  let choices = $derived(saved ? kinds(saved) : [])
  let kind = $derived(choices.find((k) => k.id === picked) ?? choices.find(canUse) ?? choices[0])
  let label = $derived((asked && usage.agent(asked.host, asked.agentId)?.label) ?? ({ codex: 'Codex', agy: 'Antigravity' } as Record<string, string>)[asked?.agentId ?? ''] ?? asked?.agentId ?? '')
  let early = $derived(account && room(account))
  let blocked = $derived(!saved?.available || (!!kind && !canUse(kind)))

  $effect(() => {
    if (!asked || box.open) return
    operation = newId()
    sent = picked = undefined
    problem = ''
    box.showModal()
    if (touch()) box.focus()
  })

  async function use() {
    if (!asked) return
    const { host, agentId } = asked
    const name = label
    const again = !!sent
    sent ??= { available: saved!.available, id: kind?.id }
    busy = true
    problem = ''
    const answer = await useReset(host, agentId, operation, sent.available, sent.id)
    busy = false
    if ('outcome' in answer) {
      toast(outcomeText(answer.outcome, name, answer.left))
      return box.close()
    }
    const lost = again || !!answer.lost
    problem = answer.changed ? changedText(lost) : `${answer.problem[0]?.toUpperCase() ?? ''}${answer.problem.slice(1)}`
    if (answer.changed || (!answer.unknown && !lost)) {
      // The next press is a new use. While a try before is open, it stays the same one
      sent = undefined
      operation = newId()
    }
  }
</script>

<dialog class="window sure" tabindex="-1" bind:this={box} onclose={() => (resetting.asked = undefined)} aria-labelledby="sure-reset">
  {#if asked}
    <header>
      <span class="mark"><ProgramIcon of={asked.agentId} /></span>
      <div><h2 id="sure-reset">Use a saved reset?</h2><p>{label}{sessions.several ? ` on ${sessions.on(asked.host)?.label ?? asked.host}` : ''}</p></div>
    </header>
    {#if choices.length > 1}
      <div class="kinds" role="radiogroup" aria-label="Which one">
        {#each choices as k (k.id)}
          <label class={{ off: !canUse(k) }}>
            <input type="radio" name="reset" value={k.id} checked={k.id === kind?.id} disabled={busy || !!sent || !canUse(k)} onchange={() => (picked = k.id)} />
            <span><b>{k.title ?? 'Reset'}</b><small>{canUse(k) ? `${k.left} left` : k.whyNot}</small></span>
          </label>
        {/each}
      </div>
    {/if}
    {#if saved}
      <dl>
        {#each facts(saved, kind) as f (f.what)}<div><dt>{f.what}</dt><dd>{f.value}</dd></div>{/each}
        {#if account?.reset}<div><dt>Without it</dt><dd>5 hours reset {resetText(account.reset)}</dd></div>{/if}
      </dl>
    {/if}
    {#if problem}<p class="note bad" role="alert"><TriangleAlert />{problem}</p>
    {:else if choices.length === 1 && kind && !canUse(kind)}<p class="note"><TriangleAlert />{kind.whyNot}</p>
    {:else if early}<p class="note"><TriangleAlert />{early}</p>{/if}
    <div class="ways two">
      <!-- svelte-ignore a11y_autofocus -->
      <button autofocus onclick={() => box.close()}><Undo2 />{sent && !busy ? 'Close' : 'Keep it'}</button>
      <button class="primary" disabled={busy || (blocked && !sent)} onclick={use}>
        {#if sent && !busy}<RefreshCw />Ask again{:else}<TimerReset />{busy ? 'Using it…' : 'Use reset'}{/if}
      </button>
    </div>
    {#if sent && !busy}<p class="quiet">Asking again never uses a second one.</p>{/if}
  {/if}
  <CloseButton />
</dialog>

<style>
  .mark { display: grid; place-items: center; flex: none; width: 2.4rem; height: 2.4rem; border-radius: 13px; background: var(--well); }
  .mark :global(svg) { width: 1.3rem; height: 1.3rem; }
  .kinds { display: grid; gap: 0.5rem; margin-top: 1rem; }
  label { display: flex; align-items: center; gap: 0.75rem; min-height: 2.9rem; padding: 0.5rem 0.85rem; border: 1px solid var(--edge); border-radius: 14px; line-height: 1.35; cursor: pointer; }
  label:has(:checked) { border-color: var(--link); background: color-mix(in oklab, var(--link) 10%, transparent); }
  label.off { cursor: default; }
  label.off b { color: var(--quiet); }
  b, small { display: block; }
  small { color: var(--quiet); font-size: 0.875rem; }
  dl { display: grid; gap: 0.45rem; margin: 1rem 0 0; font-size: 0.93rem; }
  dl div { display: grid; grid-template-columns: 7.5rem 1fr; gap: 0.75rem; }
  dt { color: var(--quiet); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .note { display: flex; align-items: center; gap: 0.6rem; padding: 0.55rem 0.8rem; border-radius: 12px; background: color-mix(in oklab, var(--yellow) 14%, transparent); font-size: 0.93rem; }
  .note :global(svg) { flex: none; width: 1.1rem; height: 1.1rem; color: var(--yellow); }
  .bad { background: color-mix(in oklab, var(--failed) 14%, transparent); }
  .bad :global(svg) { color: var(--failed); }
  .quiet { margin: 0.7rem 0 0; font-size: 0.875rem; text-align: center; }
</style>
