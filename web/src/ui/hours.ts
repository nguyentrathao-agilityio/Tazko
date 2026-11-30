export function localHourInUtc(hour: number): number {
  const d = new Date()
  d.setHours(hour, 0, 0, 0)
  return d.getUTCHours()
}

export function utcHourInLocal(hour: number): number {
  const d = new Date()
  d.setUTCHours(hour, 0, 0, 0)
  return d.getHours()
}
