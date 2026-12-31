export function record(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw new Error('Expected a skill-issue JSON object.')
  }
  return Object.fromEntries(Object.entries(value))
}

export function nonempty(value: unknown): string | null {
  return typeof value === 'string' && value.trim().length > 0 ? value : null
}

export function integer(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) ? value : null
}

export function arrayField(data: Record<string, unknown>, key: string): unknown[] {
  const values = data[key]
  if (!Array.isArray(values)) throw new Error(`Missing skill-issue JSON list: ${key}.`)
  return values.map((entry: unknown) => entry)
}
