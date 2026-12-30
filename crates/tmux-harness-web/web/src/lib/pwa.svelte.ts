/** What the browser offers an installed page: a start without network, notifications, an install button. */

import { terminalCode } from './ahead'

const worker = () => ('serviceWorker' in navigator ? navigator.serviceWorker : undefined)

/** Has the service worker keep what this load of the page needed, and nothing of an older one. */
export async function keepShell() {
  if (!import.meta.env.PROD) return
  if (document.readyState !== 'complete') await new Promise((done) => addEventListener('load', done, { once: true }))
  await document.fonts.ready
  // While the server still has it; and then it is among what is kept
  await terminalCode().catch(() => undefined)
  if (!worker()) return
  try {
    await navigator.serviceWorker.register('/sw.js')
    const { active } = await navigator.serviceWorker.ready
    const loaded = performance.getEntriesByType('resource').map((e) => new URL(e.name))
    const files = loaded.filter((u) => u.origin === location.origin && (u.pathname.startsWith('/assets/') || u.pathname === '/logo.svg'))
    active?.postMessage({ keep: [...new Set(files.map((u) => u.pathname))] })
  } catch {
    // It works without; a private window may forbid it
  }
}

/** A notification that opens its conversation. Android has them from service workers only. */
export async function notify(id: string, title: string, body: string, open: (id: string) => void) {
  const options = { body, icon: '/icon-192.png', tag: id, data: { id } }
  const registration = await worker()?.getRegistration().catch(() => undefined)
  if (registration?.active) return registration.showNotification(title, options)
  try {
    const note = new Notification(title, options)
    note.onclick = () => {
      window.focus()
      open(id)
      note.close()
    }
  } catch {
    // Neither way: the sound has to do
  }
}

/** A click on a notification arrives through the service worker. */
export function watchClicks(open: (id: string) => void) {
  worker()?.addEventListener('message', (event) => {
    if (typeof event.data?.open === 'string') open(event.data.open)
  })
}

interface InstallPrompt extends Event { prompt: () => Promise<unknown> }

/** The browser's offer to install the page, for as long as it stands. */
class Installing {
  prompt = $state.raw<InstallPrompt>()

  constructor() {
    if (typeof window === 'undefined') return
    addEventListener('beforeinstallprompt', (event) => {
      event.preventDefault()
      this.prompt = event as InstallPrompt
    })
    addEventListener('appinstalled', () => (this.prompt = undefined))
  }

  async ask() {
    const offer = this.prompt
    // It can be used once
    this.prompt = undefined
    await offer?.prompt()
  }
}
export const installing = new Installing()
