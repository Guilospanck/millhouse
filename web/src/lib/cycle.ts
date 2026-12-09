/** The value after (dir 1) or before (dir -1) `current`, wrapping at both ends.
 *  A `current` not in `values` (an empty choice) gives the first value going forward and the last going back. */
export function cycleStep<T>(values: readonly T[], current: T, dir: 1 | -1): T {
  const i = values.indexOf(current)
  if (i < 0) return dir === 1 ? values[0] : values[values.length - 1]
  return values[(i + dir + values.length) % values.length]
}
