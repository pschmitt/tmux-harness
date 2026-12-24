/** What another app shared with the installed page. The service worker (public/sw.js) put it aside. */

const CACHE = 'shared'
const LAST = 'last-open'

class Shared {
  files = $state.raw<File[]>([])
  text = $state('')
  waiting = $derived(this.files.length > 0 || !!this.text)

  /** At each start, as a sign-in can come between the share and the page. */
  async look() {
    if (!('caches' in window) || !(await caches.has(CACHE))) return
    const cache = await caches.open(CACHE)
    const files: File[] = []
    let text = ''
    for (const request of await cache.keys()) {
      const kept = (await cache.match(request))!
      if (request.url.endsWith('/text')) text = await kept.text()
      else {
        const type = kept.headers.get('content-type') ?? ''
        files.push(new File([await kept.blob()], decodeURIComponent(kept.headers.get('x-name') ?? 'file'), { type }))
      }
    }
    this.files = files
    this.text = text
    if (!this.waiting) this.drop()
  }
  drop() {
    this.files = []
    this.text = ''
    void caches.delete(CACHE)
  }
}
export const shared = new Shared()

/** The conversation that was open last: most likely the one to share with. */
export const lastOpen = () => localStorage.getItem(LAST) ?? ''
export const remember = (id: string) => localStorage.setItem(LAST, id)
