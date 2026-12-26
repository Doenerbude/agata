import type { ModelDiagnostic } from './api-types.ts'

/** The text of a model file, or nothing if it is not UTF-8. The byte order mark stays, so nothing changes. */
export function decodeModel(bytes: Uint8Array): string | undefined {
  try {
    return new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes)
  } catch {
    return undefined
  }
}

/** Whether the server has reported everything. After its limit, a file without diagnostics can have errors too. */
export const allReported = (diagnostics: ModelDiagnostic[]) => diagnostics.every((d) => d.code !== 'too-many-diagnostics')

export interface FileReport {
  file: string
  items: ModelDiagnostic[]
}

/** Every file with its diagnostics, errors first. A file that nobody asked for is not lost. */
export function byFile(files: string[], diagnostics: ModelDiagnostic[]): FileReport[] {
  const reports = new Map<string, ModelDiagnostic[]>(files.map((file) => [file, []]))
  for (const diagnostic of diagnostics) {
    const items = reports.get(diagnostic.file)
    if (items) items.push(diagnostic)
    else reports.set(diagnostic.file, [diagnostic])
  }
  const rank = (d: ModelDiagnostic) => (d.severity === 'error' ? 0 : 1)
  return [...reports].map(([file, items]) => ({ file, items: items.toSorted((a, b) => rank(a) - rank(b)) }))
}

export function placeOf({ line, column }: Pick<ModelDiagnostic, 'line' | 'column'>): string | undefined {
  if (line == null) return undefined
  return column == null ? `Line ${line}` : `Line ${line}, column ${column}`
}
