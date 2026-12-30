// The page as the service worker keeps it (sw.js).

/** The files that this HTML names itself. Their names change with their content. */
export const assetsOf = (html: string) => [...new Set(html.match(/\/assets\/[\w.~-]+/g) ?? [])]

/** What it resolves to if that is within `ms`, else undefined. */
export const firstOf = <T>(what: Promise<T>, ms: number) => Promise.race([what, new Promise<undefined>((done) => setTimeout(done, ms))])
