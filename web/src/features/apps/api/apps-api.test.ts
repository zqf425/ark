import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiError, stream } from '../../../shared/api/client'
import { watchAction } from './apps-api'

vi.mock('../../../shared/api/client', async (importOriginal) => ({
  ...await importOriginal<typeof import('../../../shared/api/client')>(),
  stream: vi.fn()
}))

const task = { task_id: 'run', phase: 'started', sources: [] }
const complete = { ...task, phase: 'completed', text: 'ok' }

afterEach(() => {
  vi.useRealTimers()
  vi.resetAllMocks()
})

describe('app action progress', () => {
  it('recovers a terminal snapshot after an interrupted stream with the same session', async () => {
    vi.useFakeTimers()
    const signal = new AbortController().signal
    const progress = vi.fn()
    vi.mocked(stream).mockImplementationOnce(async function* () {
      yield { event: null, id: null, data: JSON.stringify({ ...task, phase: 'searching' }) }
    }).mockImplementationOnce(async function* () {
      yield { event: null, id: null, data: JSON.stringify(complete) }
    })
    const result = watchAction('demo page', 'private', task, signal, progress)
    await vi.advanceTimersByTimeAsync(500)
    expect(await result).toEqual(complete)
    expect(progress.mock.calls.flat()).toEqual(['started', 'searching', 'completed'])
    expect(stream).toHaveBeenCalledTimes(2)
    expect(stream).toHaveBeenLastCalledWith('/v1/runtime/apps/demo%20page/tasks/run/events', {
      query: { instance: 'private' }, signal
    })
  })

  it('stops on authoritative session revocation and skips streams for completed starts', async () => {
    const error = new ApiError({ code: 'not_found', status: 404, message: 'inactive', detail: 'app_inactive' })
    vi.mocked(stream).mockImplementation(() => { throw error })
    const signal = new AbortController().signal
    await expect(watchAction('home', 'id', complete, signal, vi.fn())).resolves.toEqual(complete)
    await expect(watchAction('home', 'id', task, signal, vi.fn())).rejects.toBe(error)
    expect(stream).toHaveBeenCalledOnce()
  })
})
