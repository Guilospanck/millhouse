import { describe, expect, it } from 'vitest'
import { accepts, chooseComputerRow, goOff, loadedBoard, showBoard, type Follow } from './board-follow'

const start: Follow = { computer: 'mini', project: 'api', cursor: 'api/T-1', drawer: 'api/T-1', agentSel: 'api/T-1', inSession: true, gen: 3, loaded: true, pending: null }

describe('the board follows a computer', () => {
  it('going off clears the agent selection and the session, and keeps the project and cursor', () => {
    const f = goOff(start)
    expect(f.agentSel).toBeNull()
    expect(f.inSession).toBe(false)
    expect([f.computer, f.project, f.cursor]).toEqual(['mini', 'api', 'api/T-1'])
    expect(f.loaded).toBe(false)
  })

  it('a late result for an old generation is dropped', () => {
    const asked = start.gen
    const off = goOff(start)
    expect(accepts(off.gen, asked)).toBe(false)
    expect(loadedBoard(off, asked).loaded).toBe(false)
    const other = showBoard(start, 'box', 'web', null)
    expect(accepts(other.gen, asked)).toBe(false)
  })

  it('choosing the computer shown keeps its project; another one shows its first project', () => {
    expect(chooseComputerRow(start, 'mini', 'zzz')).toBe(start)
    expect(chooseComputerRow({ ...start, project: null }, 'mini', 'api').project).toBe('api')
    const f = chooseComputerRow(start, 'box', 'web')
    expect([f.computer, f.project, f.cursor, f.agentSel, f.inSession]).toEqual(['box', 'web', null, null, false])
  })

  it('coming back fills the board again', () => {
    const off = goOff(start)
    expect(off.loaded).toBe(false)
    const back = loadedBoard(off, off.gen)
    expect(back.loaded).toBe(true)
    expect(back.inSession).toBe(false)
  })
})
