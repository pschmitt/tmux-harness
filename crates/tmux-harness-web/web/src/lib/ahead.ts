// The terminal is a file of its own, as it is large. Its name changes with every version, and a server has only
// those of its own one: a page that stayed open over an update would ask in vain when it first shows a terminal.

export const terminalCode = () => import('./terminal')

/** Whether the server has another version of the page by now. */
async function outdated(): Promise<boolean> {
  const mine = document.querySelector<HTMLScriptElement>('script[type=module][src]')?.getAttribute('src')
  const page = await fetch('/', { cache: 'no-store', redirect: 'manual' })
  return !!mine && page.ok && !(await page.text()).includes(mine)
}

const RENEWED = 'renewed'
const minute = 60_000

/** Loads the page anew when it is an old one. Not twice in a row: the servers of a mesh may differ for a while. */
export async function renew(): Promise<boolean> {
  if (Date.now() - Number(sessionStorage.getItem(RENEWED) ?? 0) < minute || !(await outdated().catch(() => false))) return false
  sessionStorage.setItem(RENEWED, String(Date.now()))
  location.reload()
  return true
}
