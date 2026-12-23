/** Who is signed in. Kept out of `api.ts`'s way: that one only reports a 401 here. */
class Account {
  /** Unset where the gateway has no sign-in of its own. */
  user = $state('')
  out = $state(false)

  /** A refused WebSocket does not say why; this does. */
  async check() {
    try {
      const response = await fetch('/auth/session')
      if (response.status === 401) this.out = true
      else if (response.ok) {
        this.out = false
        this.user = response.status === 204 ? '' : (await response.json()).user
      }
    } catch {
      // Offline is no answer
    }
  }

  signIn() {
    // The way through the provider loses what is behind the #
    sessionStorage.setItem('return', location.hash)
    location.assign('/auth/login')
  }

  async signOut() {
    const { ok } = await fetch('/auth/logout', { method: 'POST' })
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
