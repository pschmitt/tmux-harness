interface Face { url: string; weight: string; style: 'normal' | 'italic' }

const FAMILY = 'Own Terminal Font'
let loading: Promise<{ family: string; rest: () => Promise<void> }> | undefined
let rest: Promise<void> | undefined

/** The family of the font the server gives to terminals, once its regular face is loaded; '' without one. */
export const ownFont = () => (loading ??= load()).then(({ family }) => family)
/** Gets the other faces too. Until they are there the browser makes bold and italic out of the regular one. */
export const allFaces = () => (loading ??= load()).then((font) => (rest ??= font.rest()))

async function load() {
  try {
    const response = await fetch('/fonts')
    if (!response.ok) throw new Error(response.statusText)
    const faces: Face[] = await response.json()
    if (!faces.length) return { family: '', rest: async () => {} }
    const add = async ({ url, weight, style }: Face) => void document.fonts.add(await new FontFace(FAMILY, `url(${url})`, { weight, style }).load())
    // Each may be a megabyte, and nearly all text is in the first
    const first = faces.find((f) => f.weight === '400' && f.style === 'normal') ?? faces[0]!
    await add(first)
    return { family: FAMILY, rest: async () => void (await Promise.allSettled(faces.filter((f) => f !== first).map(add))) }
  } catch {
    // Asked again with the next terminal
    loading = undefined
    return { family: '', rest: async () => (rest = undefined) }
  }
}
