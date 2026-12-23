<script lang="ts">
  import { ArrowUp, ListPlus, Square } from '@lucide/svelte'
  import { untrack } from 'svelte'
  import type { Conversation } from './lib/conversation.svelte'
  import type { QuickOption, Session } from './lib/types'

  let { talk, session, working, blocked, answered, onrespond, onsend }: {
    talk: Conversation
    session: Session
    working: boolean
    blocked: boolean
    answered: boolean
    onsend: () => void
    onrespond: (action: string) => Promise<void>
  } = $props()

  const key = untrack(() => `draft:${session.id}`)
  let text = $state(localStorage.getItem(key) ?? '')
  let problem = $state('')
  /** The terminal's draft that the text here was taken from. */
  let taken = $state<string>()

  $effect(() => {
    if (text) localStorage.setItem(key, text)
    else localStorage.removeItem(key)
  })
  // With a keyboard Enter sends; on a touch screen it is the only way to a new line
  const enterSends = matchMedia('(pointer: fine)').matches

  let ready = $derived(!blocked && !!text.trim())
  let quick = $derived(!working && !blocked && !answered && !text ? (session.options ?? []) : [])

  async function send(prompt = text) {
    if (!prompt.trim() || blocked) return
    const replaces = taken
    text = problem = ''
    taken = undefined
    onsend()
    const failed = await talk.send(prompt.trim(), replaces)
    if (!failed) return
    problem = failed
    // Not over what was typed since
    if (text) text = `${prompt}\n${text}`
    else text = prompt
    taken = replaces
  }
  function onkeydown(event: KeyboardEvent) {
    if (event.key !== 'Enter' || event.isComposing || event.shiftKey) return
    if (!enterSends && !event.ctrlKey && !event.metaKey) return
    event.preventDefault()
    if (ready) void send()
  }
  function choose(option: QuickOption) {
    if (option.action === 'send') void send(option.value)
    else void onrespond(option.value)
  }
  function edit() {
    taken = text = talk.terminalDraft
  }
</script>

{#if talk.terminalDraft && !text && taken === undefined}
  <div class="draft">
    <span>Unsent in the terminal: {talk.terminalDraft}</span>
    <button class="plain" onclick={edit}>Edit here</button>
  </div>
{/if}
{#if quick.length}
  <div class="quick">
    {#each quick as option (option.value)}<button onclick={() => choose(option)}>{option.label}</button>{/each}
  </div>
{/if}
{#if problem}<p class="problem" role="alert">{problem}</p>{/if}
<form class={{ live: working }} onsubmit={(event) => { event.preventDefault(); void send() }}>
  <textarea bind:value={text} {onkeydown} rows="1" aria-label="Prompt" placeholder={blocked ? 'Answer the question first' : `Write to ${session.label ?? session.agent}`}></textarea>
  {#if working}<button type="button" class="icon" aria-label="Stop" title="Stop the agent" onclick={() => onrespond('interrupt')}><Square /></button>{/if}
  <button class="primary icon" aria-label={working ? 'Queue' : 'Send'} title={working ? 'Send once this turn is over' : 'Send'} disabled={!ready}>{#if working}<ListPlus />{:else}<ArrowUp />{/if}</button>
</form>

<style>
  @property --angle { syntax: '<angle>'; inherits: false; initial-value: 0deg; }
  form { display: flex; align-items: flex-end; gap: 0.4rem; padding: 0.45rem; border: 1.5px solid transparent; border-radius: 22px; background: linear-gradient(var(--solid), var(--solid)) padding-box, linear-gradient(var(--edge), var(--edge)) border-box; box-shadow: var(--shadow); }
  form:focus-within { background: linear-gradient(var(--solid), var(--solid)) padding-box, linear-gradient(120deg, var(--link), var(--working)) border-box; }
  form.live { background: linear-gradient(var(--solid), var(--solid)) padding-box, conic-gradient(from var(--angle), var(--edge) 55%, var(--link), var(--working), var(--edge)) border-box; animation: orbit 3.5s linear infinite; }
  @keyframes orbit { to { --angle: 360deg; } }
  textarea { flex: 1; min-width: 0; max-height: 14rem; min-height: 2.75rem; padding: 0.6rem 0.8rem; border: 0; background: none; outline: none; resize: none; field-sizing: content; }
  form button.icon { width: 2.75rem; min-height: 2.75rem; border-radius: 15px; }
  .quick { display: flex; flex-wrap: wrap; gap: 0.45rem; }
  .quick button { border-radius: 999px; }
  .draft { display: flex; align-items: center; gap: 0.5rem; color: var(--quiet); font-size: 0.92rem; }
  .draft span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .draft button { color: var(--link); white-space: nowrap; }
</style>
