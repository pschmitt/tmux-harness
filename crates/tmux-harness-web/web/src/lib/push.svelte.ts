import { ApiError, call, reason } from './api'
import { prefs } from './prefs.svelte'

/** Notifications that arrive while the page is closed: the gateway sends them through the browser's push service. */
class Push {
  /** This browser is told. */
  on = $state(false)
  /** Why not, if it should be. */
  problem = $state('')
  #endpoint = ''

  /** Undefined where the browser has no push, or keeps it to an installed page. */
  async #manager() {
    if (!('serviceWorker' in navigator) || !('PushManager' in window)) return undefined
    // On the first visit it is still being registered
    const late = new Promise<undefined>((done) => setTimeout(done, 10_000))
    return (await Promise.race([navigator.serviceWorker.ready, late]))?.pushManager
  }

  /** Subscribes, or tells the gateway that it still wants to be told: a new sign-in needs that. Does not ask for permission. */
  async join() {
    this.problem = ''
    try {
      if (!('Notification' in window) || Notification.permission !== 'granted') return
      const { key } = await call<{ key: string | null }>('GET', '/push')
      if (!key) return
      const manager = await this.#manager()
      if (!manager) return void (this.problem = 'This browser cannot get them while the page is closed. An iPhone or iPad can once the page is on its home screen.')
      let subscription = await manager.getSubscription()
      // The gateway has another key now, which the push service would refuse
      if (subscription && encoded(subscription.options.applicationServerKey) !== key) {
        await subscription.unsubscribe()
        subscription = null
      }
      subscription ??= await manager.subscribe({ userVisibleOnly: true, applicationServerKey: key })
      await call('POST', '/push/subscribe', subscription.toJSON())
      this.#endpoint = subscription.endpoint
      this.on = true
      // The bell was turned off meanwhile
      if (!prefs.bell) await this.leave()
    } catch (error) {
      this.on = false
      this.problem = error instanceof ApiError ? error.message : `The browser's push service does not answer: ${reason(error)}`
    }
  }

  async leave() {
    this.on = false
    this.problem = ''
    try {
      const subscription = await (await this.#manager())?.getSubscription()
      if (!subscription) return
      // Both: either end alone makes it stop
      await Promise.allSettled([call('POST', '/push/unsubscribe', { endpoint: subscription.endpoint }), subscription.unsubscribe()])
    } catch {
      // There was none
    }
  }

  /** What came of it, to show. */
  async test() {
    try {
      await call('POST', '/push/test', { endpoint: this.#endpoint })
      return 'Sent. It should show in a moment.'
    } catch (error) {
      return reason(error)
    }
  }
}
export const push = new Push()

export const encoded = (key: ArrayBuffer | null) =>
  btoa(String.fromCharCode(...new Uint8Array(key ?? []))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
