import { expect, test } from 'vitest'
import type { Ask, Engine, Hearing } from './dictation.svelte'
import { Either } from './server'

class Fake implements Engine {
  patience?: number
  hearing?: Hearing
  did: string[] = []
  constructor(patience?: number) { this.patience = patience }
  start(_: Ask, hearing: Hearing) { this.hearing = hearing; this.did.push('start') }
  finish() { this.did.push('finish') }
  drop() { this.did.push('drop') }
}
const ask: Ask = { languages: ['de', 'en'], local: true, names: [], anywhere: false }

function both() {
  const ours = new Fake(12_000)
  const theirs = new Fake()
  const heard: unknown[] = []
  const say = (what: string) => (...rest: unknown[]) => void heard.push([what, ...rest])
  const either = new Either(() => theirs, ours)
  either.start(ask, { ready: say('ready'), words: say('words'), language: say('language'), level: say('level'), ended: say('ended') })
  return { ours, theirs, heard, either }
}

test('the device listens where the server does not', () => {
  const { ours, theirs, heard, either } = both()
  expect(either.patience).toBe(12_000)
  ours.hearing!.ended('unavailable')
  expect(theirs.did).toEqual(['start'])
  expect(either.patience).toBeUndefined()
  theirs.hearing!.words('hello', 5)
  either.finish()
  theirs.hearing!.ended()
  expect(theirs.did).toEqual(['start', 'finish'])
  expect(ours.did).toEqual(['start'])
  expect(heard).toEqual([['level', 0], ['words', 'hello', 5], ['ended']])
})

test('what the server has heard is not begun anew', () => {
  const { ours, theirs, heard } = both()
  ours.hearing!.words('hello', 0)
  ours.hearing!.ended('gone')
  expect(theirs.did).toEqual([])
  expect(heard.at(-1)).toEqual(['ended', 'gone'])
})

test('silence and an end that was asked for are no reason to go on', () => {
  const quiet = both()
  quiet.ours.hearing!.ended('no-speech')
  expect(quiet.theirs.did).toEqual([])
  const done = both()
  done.either.finish()
  done.ours.hearing!.ended('unavailable')
  expect(done.theirs.did).toEqual([])
  expect(done.heard).toEqual([['ended', 'unavailable']])
})
