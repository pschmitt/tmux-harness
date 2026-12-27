import { expect, test } from 'vitest'
import { awayText } from './hosts'

test('why a host is away takes a few words', () => {
  const lost = (problem?: string) => awayText({ label: 'nas', link: 'lost', problem: problem && `nas does not answer: ${problem}` })
  expect(awayText({ label: 'nas', link: 'connecting' })).toBe('Connecting to nas')
  expect(lost()).toBe('Lost nas. Trying again.')
  for (const why of ['ssh: connect to host nas.example port 22: No route to host', 'ssh: connect to host nas port 22: Connection timed out', 'ssh took too long', 'ssh: Could not resolve hostname nas: Name or service not known']) expect(lost(why)).toBe('nas is offline')
  expect(lost('me@nas: Permission denied (publickey).')).toBe('nas refused the login')
  expect(lost('Host key verification failed.')).toBe('nas refused the login')
  // The computer is there, its daemon or ssh is not
  expect(lost('ssh: connect to host nas port 22: Connection refused')).toBe('nas is not connected')
})
