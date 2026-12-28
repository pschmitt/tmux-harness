import { expect, test } from 'vitest'
import { awayRows } from './hosts'

test('why a host is away takes a few words', () => {
  const awayText = (host: Parameters<typeof awayRows>[0][0]) => awayRows([host])[0]!.text
  const lost = (problem?: string) => awayText({ label: 'nas', link: 'lost', problem: problem && `nas does not answer: ${problem}` })
  expect(awayText({ label: 'nas', link: 'connecting' })).toBe('Connecting to nas')
  expect(lost()).toBe('Lost nas. Trying again.')
  for (const why of ['ssh: connect to host nas.example port 22: No route to host', 'ssh: connect to host nas port 22: Connection timed out', 'ssh took too long', 'ssh: Could not resolve hostname nas: Name or service not known']) expect(lost(why)).toBe('nas is offline')
  expect(lost('me@nas: Permission denied (publickey).')).toBe('nas refused the login')
  expect(lost('Host key verification failed.')).toBe('nas refused the login')
  // The computer is there, its daemon or ssh is not
  expect(lost('ssh: connect to host nas port 22: Connection refused')).toBe('nas is not connected')
})

test('hosts that are away for the same reason share a line', () => {
  const host = (label: string, why: string) => ({ label, link: 'lost', problem: `${label}: ${why}` })
  const rows = awayRows([host('nas', 'No route to host'), host('build', 'Permission denied'), host('old', 'Connection timed out'), host('lab', 'ssh took too long')])
  expect(rows).toEqual([
    { text: 'nas, old, and lab are offline', problems: ['nas: No route to host', 'old: Connection timed out', 'lab: ssh took too long'] },
    { text: 'build refused the login', problems: ['build: Permission denied'] },
  ])
  expect(awayRows([host('a', 'timed out'), host('b', 'timed out')])[0]!.text).toBe('a and b are offline')
  expect(awayRows([])).toEqual([])
})
