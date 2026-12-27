// What this browser keeps of its own: prompts that are not sent yet, and conversations to read without a network.
// The service worker uses it too, so nothing here needs the page.

/** `outbox`: prompts on their way. `talks`: conversations as last seen. `lists`: the sessions of each host. */
export type Store = 'outbox' | 'talks' | 'lists'
const STORES: Store[] = ['outbox', 'talks', 'lists']

/** In the local storage: the conversations that are yet to be started. */
export const STARTS = 'starts'
/** There, and a cache: prompts that wait in an agent's queue with their files (lib/queued.ts). */
export const QUEUED = 'queued'

/** The cache with the images of the kept conversations. */
export const IMAGES = 'images'

let opened: Promise<IDBDatabase> | undefined
/** What the browser would not store, as a private window may refuse: kept until the page is gone. */
const memory = new Map<Store, Map<string, unknown>>(STORES.map((s) => [s, new Map()]))

function open() {
  return (opened ??= new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open('tmux-harness', 1)
    request.onupgradeneeded = () => STORES.forEach((s) => request.result.createObjectStore(s, { keyPath: 'id' }))
    request.onsuccess = () => {
      // The browser may close it, after a crash of its own say
      request.result.onclose = () => (opened = undefined)
      resolve(request.result)
    }
    request.onerror = () => reject(request.error)
  }).catch((error) => {
    opened = undefined
    throw error
  }))
}

async function run<T>(store: Store, mode: IDBTransactionMode, act: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> {
  const tx = (await open()).transaction(store, mode)
  const request = act(tx.objectStore(store))
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve(request.result)
    tx.onabort = tx.onerror = () => reject(tx.error ?? request.error)
  })
}

/** Throws for a prompt that cannot be read now, which is not one that is gone. */
export async function get<T>(store: Store, id: string): Promise<T | undefined> {
  const held = memory.get(store)!.get(id) as T | undefined
  return held ?? run<T | undefined>(store, 'readonly', (s) => s.get(id)).catch((error) => {
    if (store === 'outbox') throw error
    return undefined
  })
}
export async function all<T>(store: Store): Promise<T[]> {
  const kept = await run<T[]>(store, 'readonly', (s) => s.getAll()).catch((): T[] => [])
  return [...kept, ...(memory.get(store)!.values() as Iterable<T>)]
}
export async function put<T extends { id: string }>(store: Store, value: T) {
  try {
    await run(store, 'readwrite', (s) => s.put(value))
    memory.get(store)!.delete(value.id)
  } catch {
    // Better than losing a prompt; the rest can be asked for again
    if (store === 'outbox') memory.get(store)!.set(value.id, value)
  }
}
export async function del(store: Store, id: string) {
  memory.get(store)!.delete(id)
  await run(store, 'readwrite', (s) => s.delete(id)).catch(() => {})
}

/** Forgets those; without any, everything. */
export async function wipe(stores: Store[] = STORES) {
  for (const store of stores) {
    memory.get(store)!.clear()
    await run(store, 'readwrite', (s) => s.clear()).catch(() => {})
  }
  if (stores.includes('outbox') && 'localStorage' in globalThis) {
    localStorage.removeItem(STARTS)
    localStorage.removeItem(QUEUED)
    // The browser tells only the other tabs
    dispatchEvent(new Event('storage'))
  }
  if (stores.includes('outbox') && 'caches' in globalThis) await caches.delete(QUEUED).catch(() => {})
  if (stores.includes('talks') && 'caches' in globalThis) await caches.delete(IMAGES).catch(() => {})
}
