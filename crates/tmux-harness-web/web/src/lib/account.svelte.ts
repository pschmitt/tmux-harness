import { STARTS, all, wipe } from './store'

/** Who is signed in. Kept out of `api.ts`'s way: that one only reports a 401 here. */
class Account {
  /** Unset where the gateway has no sign-in of its own. */
  user = $state('')
  out = $state(false)
  /** There is a network, but the server behind it does not answer. */
  down = $state(false)

  /** A refused WebSocket does not say why; this does. */
  async check() {
    try {
      const response = await fetch('/auth/session')
      this.down = response.status >= 500
      if (response.status === 401) this.out = true
      else if (response.ok) {
        this.out = false
        this.user = response.status === 204 ? '' : (await response.json()).user
        // What is kept here is one's own
        const before = localStorage.getItem('owner')
        if (this.user && before && before !== this.user) await wipe()
        if (this.user) localStorage.setItem('owner', this.user)
      }
    } catch {
      // Offline is no answer
      this.down = false
    }
  }

  signIn() {
    // The way through the provider loses what is behind the #
    sessionStorage.setItem('return', location.hash)
    location.assign('/auth/login')
  }

  async signOut() {
    const unsent = (await all('outbox')).length + JSON.parse(localStorage.getItem(STARTS) ?? '[]').length
    if (unsent && !confirm(`${unsent === 1 ? 'A prompt is' : `${unsent} prompts are`} not sent yet. Sign out and delete ${unsent === 1 ? 'it' : 'them'}?`)) return
    const { ok } = await fetch('/auth/logout', { method: 'POST' })
    if (ok) await wipe()
    if (ok) location.assign('/auth/signed-out')
  }
}

export const account = new Account()

/** Back to where one was before the sign-in. */
export function restorePlace() {
  const place = sessionStorage.getItem('return')
  sessionStorage.removeItem('return')
  if (place && !location.hash) history.replaceState(null, '', place)
}
