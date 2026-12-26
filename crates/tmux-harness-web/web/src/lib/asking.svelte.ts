// Answering a question where the conversation is only listed.

import { call, reason } from './api'
import { daemon, split } from './hosts'
import { grouped, sessions, type Answer } from './sessions.svelte'
import { toast } from './toasts.svelte'
import type { Session } from './types'

/** What a conversation asks, to tell one question from the next. */
const asked = (s: Session) => `${s.id} ${s.dialog?.id ?? s.since}`

/** Create it while a component is set up. */
export class Asking {
  /** Just after the questions moved or changed, a click may be meant for what was there before. */
  #moving = $state(false)
  #answered = $state('')
  #questions = $derived(grouped(sessions.all).flatMap((g) => (g.state === 'waiting' ? g.sessions.map(asked) : [])).join())

  constructor() {
    $effect.pre(() => {
      void this.#questions
      this.#moving = true
      const timer = setTimeout(() => (this.#moving = false), 600)
      return () => clearTimeout(timer)
    })
  }

  sending(s: Session) { return this.#answered === asked(s) }
  held(s: Session) { return this.#moving || this.sending(s) }

  async answer(s: Session, { action, answers }: Pick<Answer, 'action' | 'answers'>) {
    if (this.held(s)) return
    const question = (this.#answered = asked(s))
    try {
      const [host, id] = split(s.id)
      await call('POST', daemon(host, `sessions/${encodeURIComponent(id)}/respond`), { action, answers, dialogId: s.dialog?.id })
      // Asked again if the agent did not take it
      setTimeout(() => { if (this.#answered === question) this.#answered = '' }, 4000)
    } catch (error) {
      this.#answered = ''
      toast(reason(error))
    }
  }
}
