import { describe, expect, it } from 'vitest'
import { crumbs, nameOf, recentFolders, wanted } from './folders'

describe('folders', () => {
  it('names them', () => {
    expect(['/home/me', '/home/me/src/app', '/srv/www', '/'].map(nameOf)).toEqual(['~', 'app', 'www', '/'])
  })
  it('offers those last used first, after those just chosen', () => {
    const at = (cwd: string, since?: number) => ({ cwd, since })
    expect(recentFolders(['/new', '/b'], [at('/a', 1), at('/z', 9), at('/never'), at('/b', 5), at('/a', 7), at('', 8)])).toEqual(['/new', '/b', '/z', '/a', '/never'])
    expect(recentFolders([], Array.from({ length: 14 }, (_, i) => at(`/${i}`, i)))).toHaveLength(10)
  })
  it('knows the way to them', () => {
    expect(crumbs('/home/me/src/app')).toEqual([{ name: '~', path: '/home/me' }, { name: 'src', path: '/home/me/src' }, { name: 'app', path: '/home/me/src/app' }])
    expect(crumbs('/home/me')).toEqual([{ name: '~', path: '/home/me' }])
    expect(crumbs('/srv/www').map((c) => c.path)).toEqual(['/', '/srv', '/srv/www'])
    expect(crumbs('/')).toEqual([{ name: '/', path: '/' }])
    expect(crumbs('~')).toEqual([{ name: '~', path: '~' }])
  })
  it('takes a path for one', () => {
    expect(wanted('/srv', 'ww')).toEqual({ path: '/srv', filter: 'ww' })
    expect(wanted('/srv', '~/src/ap')).toEqual({ path: '~/src', filter: 'ap' })
    expect(wanted('/srv', '/et')).toEqual({ path: '/', filter: 'et' })
    expect(wanted('/srv', '~')).toEqual({ path: '~', filter: '' })
  })
})
