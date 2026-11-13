import { describe, expect, it } from 'vitest'
import { latestWins } from './latest'

function deferred<T>() {
  let resolve!: (v: T) => void
  let reject!: (e: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

describe('latestWins', () => {
  it('drops a response that a later request overtook', async () => {
    const pending = [deferred<string>(), deferred<string>()]
    let call = 0
    const got: string[] = []
    const errors: unknown[] = []
    const load = latestWins(
      () => pending[call++].promise,
      (v) => got.push(v),
      (e) => errors.push(e),
    )
    const first = load()
    const second = load()
    pending[1].resolve('new')
    await second
    pending[0].resolve('old')
    await first
    expect(got).toEqual(['new'])
    expect(errors).toEqual([])
  })

  it('drops a stale error too, and delivers the latest error', async () => {
    const pending = [deferred<string>(), deferred<string>()]
    let call = 0
    const got: string[] = []
    const errors: string[] = []
    const load = latestWins(
      () => pending[call++].promise,
      (v) => got.push(v),
      (e) => errors.push(String(e)),
    )
    const first = load()
    const second = load()
    pending[0].reject(new Error('old failure'))
    await first
    pending[1].reject(new Error('new failure'))
    await second
    expect(got).toEqual([])
    expect(errors).toEqual(['Error: new failure'])
  })

  it('delivers every response when calls do not overlap', async () => {
    let n = 0
    const got: number[] = []
    const load = latestWins(
      async () => ++n,
      (v) => got.push(v),
      () => {},
    )
    await load()
    await load()
    expect(got).toEqual([1, 2])
  })
})
