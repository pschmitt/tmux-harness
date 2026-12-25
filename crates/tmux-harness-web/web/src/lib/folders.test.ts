import { describe, expect, it } from 'vitest'
import { crumbs, nameOf, wanted } from './folders'

describe('folders', () => {
  it('names them', () => {
    expect(['/home/me', '/home/me/src/app', '/srv/www', '/'].map(nameOf)).toEqual(['~', 'app', 'www', '/'])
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
