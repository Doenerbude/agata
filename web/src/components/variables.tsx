import { useId, useRef, useState } from 'react'
import type { Pages } from '../lib/queries.ts'
import { draftOf, kinds, type Draft, type DraftError, type Kind, type VariableView } from '../lib/variables.ts'
import { More } from './list.tsx'
import { Button, inputClass, linkClass, Loading, Plain, Problem } from './ui.tsx'

const missing = new Map([
  ['too-large', 'Too large to show here. A program can read it with the API.'],
  ['unreadable', 'The stored value is damaged. The log of the server says more.'],
])

const cut = 300

/** JSON on one line. Its texts have no line breaks of their own: those are written as \n. */
const flat = (json: string) => json.replace(/\n\s*/g, ' ')

/** `compact`: JSON is one line until somebody opens it. */
function Value({ variable: { name, type, text, missing: reason, converted }, compact = false }: { variable: VariableView; compact?: boolean }) {
  const [open, setOpen] = useState(false)
  if (text === undefined) return <span className="text-ink-muted">{missing.get(reason ?? '') ?? 'The server has left out this value.'}</span>
  if (text === '') return <span className="text-ink-muted">Empty text</span>
  const isJson = compact && type === 'json' && text.includes('\n')
  const closed = isJson ? flat(text).slice(0, cut) : text.length > cut ? `${text.slice(0, cut)}…` : text
  const long = isJson || text.length > cut
  return (
    <div className="space-y-1">
      <div className={open ? 'max-h-96 overflow-auto' : ''} tabIndex={open ? 0 : undefined}>
        {isJson && !open ? <bdi className="block truncate font-mono text-code">{closed}</bdi> : <Plain mono={type !== 'string'}>{open ? text : closed}</Plain>}
      </div>
      {converted && <p className="text-ink-muted">Decimals and dates in this value are shown as texts.</p>}
      {long && (
        <button type="button" aria-expanded={open} aria-label={`${open ? 'Show less' : 'Show all'} of ${name}`} className={linkClass} onClick={() => setOpen(!open)}>
          {open ? 'Show less' : isJson ? 'Show all' : `Show all ${text.length.toLocaleString('en')} characters`}
        </button>
      )}
    </div>
  )
}

/** For the details card: name, value and type, one below the other. */
export function VariableList({ pages }: { pages: Pages<VariableView> }) {
  if (!pages.loaded) return pages.error ? <Problem error={pages.error} onRetry={pages.refresh} /> : <p role="status" className="text-ink-muted">Loading variables…</p>
  return (
    <div className="space-y-2">
      <div className="flex items-baseline justify-between gap-2">
        <h2 className="text-body-strong">Variables</h2>
        {!pages.more && pages.items.length > 0 && <span className="text-ink-muted">{pages.items.length} {pages.items.length === 1 ? 'value' : 'values'}</span>}
      </div>
      {pages.items.length > 0 ? (
        <dl className="space-y-3">
          {pages.items.map((variable) => (
            <div key={variable.name} className="grid grid-cols-[minmax(0,8rem)_minmax(0,1fr)_auto] gap-x-2.5">
              <dt className="text-ink-muted"><Plain>{variable.name}</Plain></dt>
              <dd className="min-w-0"><Value compact variable={variable} /></dd>
              <dd className="text-small leading-5 text-ink-muted"><Plain>{variable.type}</Plain></dd>
            </div>
          ))}
        </dl>
      ) : !pages.more && <p className="text-ink-muted">There are no variables.</p>}
      <More pages={pages} />
    </div>
  )
}

export function VariableTable({ pages, onEdit }: { pages: Pages<VariableView>; onEdit?: (variable: VariableView) => void }) {
  if (!pages.loaded) return pages.error ? <Problem error={pages.error} onRetry={pages.refresh} /> : <Loading what="variables" />
  return (
    <div>
      {pages.items.length > 0 ? (
        <table className="w-full table-fixed border-collapse text-left">
          <caption className="sr-only">Variables</caption>
          <thead className="border-b border-line text-label text-ink-muted [&_th]:font-medium">
            <tr>
              <th scope="col" className="w-2/5 px-4 sm:w-1/4 py-1.5">Name</th>
              <th scope="col" className="hidden w-24 px-4 py-1.5 sm:table-cell">Type</th>
              <th scope="col" className="px-4 py-1.5">Value</th>
              {onEdit && <th scope="col" className="w-24 px-4 py-1.5"><span className="sr-only">Actions</span></th>}
            </tr>
          </thead>
          <tbody>
            {pages.items.map((variable) => (
              <tr key={variable.name} className="align-top">
                <th scope="row" className="px-4 py-2 font-semibold"><Plain>{variable.name}</Plain></th>
                <td className="hidden px-4 py-2 text-ink-muted sm:table-cell"><Plain>{variable.type}</Plain></td>
                <td className="px-4 py-2"><Value variable={variable} /></td>
                {onEdit && (
                  <td className="px-2 py-0.5 text-right">
                    <Button variant="ghost" aria-label={`Change ${variable.name}`} disabled={!draftOf(variable, 0)} onClick={() => onEdit(variable)}>Change</Button>
                  </td>
                )}
              </tr>
            ))}
          </tbody>
        </table>
      ) : !pages.more && <p className="p-4 text-ink-muted">There are no variables.</p>}
      <More pages={pages} />
    </div>
  )
}

interface EditorProps {
  drafts: Draft[]
  onChange: (drafts: Draft[]) => void
  errors: Map<number, DraftError>
  empty: string
}

let lastId = 0
// oxlint-disable-next-line react/only-export-components
export const newDraft = (): Draft => ({ id: ++lastId, name: '', kind: 'string', text: '' })

/** Fields for variables: name, type and value. */
export function VariableEditor({ drafts, onChange, errors, empty }: EditorProps) {
  const add = useRef<HTMLButtonElement>(null)
  const [added, setAdded] = useState<number>()
  return (
    <div className="@container space-y-3">
      {drafts.length === 0 && <p className="text-ink-muted">{empty}</p>}
      {drafts.map((draft, index) => (
        <Row
          key={draft.id}
          number={index + 1}
          draft={draft}
          error={errors.get(draft.id)}
          focus={draft.id === added}
          onChange={(next) => onChange(drafts.map((d) => (d.id === draft.id ? next : d)))}
          onRemove={() => {
            onChange(drafts.filter((d) => d.id !== draft.id))
            add.current?.focus()
          }}
        />
      ))}
      <button
        ref={add}
        type="button"
        className={`${linkClass} min-h-control`}
        onClick={() => {
          const draft = newDraft()
          setAdded(draft.id)
          onChange([...drafts, draft])
        }}
      >
        Add variable
      </button>
    </div>
  )
}

const examples = new Map<Kind, string>([['number', '249.90'], ['decimal', '249.90'], ['date', '2026-12-24'], ['datetime', '2026-12-24T18:00:00+01:00']])

interface RowProps {
  number: number
  draft: Draft
  error?: DraftError
  focus: boolean
  onChange: (draft: Draft) => void
  onRemove: () => void
}

function Row({ number, draft, error, focus, onChange, onRemove }: RowProps) {
  const errorId = useId()
  const label = draft.name === '' ? `variable ${number}` : draft.name
  const invalid = (field: DraftError['field']) => (error?.field === field ? { 'aria-invalid': true, 'aria-describedby': errorId } : {})
  const value = {
    'aria-label': `Value of ${label}`,
    'className': inputClass,
    'value': draft.text,
    ...invalid('text'),
  }
  const long = draft.kind === 'string' || draft.kind === 'json'
  return (
    <div className="grid gap-2 border-b border-line pb-3 @lg:grid-cols-[minmax(0,1fr)_9rem_minmax(0,2fr)_auto]">
      <input aria-label={`Name of variable ${number}`} placeholder="Name" autoFocus={focus} dir="auto" spellCheck={false} className={inputClass} value={draft.name}
        onChange={(e) => onChange({ ...draft, name: e.target.value })} {...invalid('name')} />
      <select aria-label={`Type of ${label}`} className={inputClass} value={draft.kind}
        onChange={(e) => {
          const kind = e.target.value as Kind
          onChange({ ...draft, kind, text: kind === 'bool' ? String(draft.text === 'true') : kind === 'null' ? '' : draft.text })
        }}>
        {Object.entries(kinds).map(([kind, title]) => <option key={kind} value={kind}>{title}</option>)}
      </select>
      {draft.kind === 'bool' && (
        <select {...value} onChange={(e) => onChange({ ...draft, text: e.target.value })}>
          <option value="true">Yes</option>
          <option value="false">No</option>
        </select>
      )}
      {draft.kind === 'null' && <span className="self-center text-ink-muted">Sets the variable to null</span>}
      {long && (
        <textarea {...value} placeholder="Value" rows={draft.kind === 'json' ? 3 : 1} dir={draft.kind === 'json' ? 'ltr' : 'auto'} spellCheck={false}
          className={`${inputClass} max-h-80 field-sizing-content py-1 ${draft.kind === 'json' ? 'font-mono text-code' : ''}`}
          onChange={(e) => onChange({ ...draft, text: e.target.value })} />
      )}
      {!long && draft.kind !== 'bool' && draft.kind !== 'null' && (
        <input {...value} inputMode={draft.kind === 'number' || draft.kind === 'decimal' ? 'decimal' : undefined}
          placeholder={examples.get(draft.kind)}
          onChange={(e) => onChange({ ...draft, text: e.target.value })} />
      )}
      <Button aria-label={`Remove ${label}`} onClick={onRemove}>Remove</Button>
      {error && <p id={errorId} className="text-danger @lg:col-span-full"><Plain>{error.message}</Plain></p>}
    </div>
  )
}
