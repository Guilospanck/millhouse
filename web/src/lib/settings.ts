/** localStorage key of the single-letter keys setting (WCAG 2.1.4: a way to turn them off). */
export const SINGLE_KEYS = 'millhouse.single-keys'

/** On unless the stored value is `off`; a storage that throws counts as on. */
export function readSingleKeys(store: Pick<Storage, 'getItem'> | null): boolean {
  try {
    return store?.getItem(SINGLE_KEYS) !== 'off'
  } catch {
    return true
  }
}

export function writeSingleKeys(on: boolean, store: Pick<Storage, 'setItem'> | null): void {
  try {
    store?.setItem(SINGLE_KEYS, on ? 'on' : 'off')
  } catch {
    // storage is unavailable: the setting just does not persist
  }
}
