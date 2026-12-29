import { useQuery } from '@tanstack/react-query'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { getText, pathOf } from '../lib/api.ts'
import { isLarge, type Mark, type ModelElement } from '../lib/diagram.ts'
import type { Drawing, Drawn } from '../lib/viewer.ts'
import { StateIcon } from './state-icons.tsx'
import { Button, cardClass, IconButton, Loading, Plain, Problem } from './ui.tsx'

const kinds = {
  waiting: { state: 'active', label: 'Waiting' },
  unknown: { state: 'unknown', label: 'Unknown' },
  failed: { state: 'incident', label: 'Failed' },
  stuck: { state: 'incident', label: 'Stuck' },
} as const

const noMarks: ReadonlyMap<string, Mark> = new Map()

interface Props {
  definition: { id: string; key: string }
  marks?: ReadonlyMap<string, Mark>
  selected?: string
  onSelect?: (id: string | undefined) => void
  /** Whether an element is in the diagram, once it is drawn. */
  onDrawn?: (has: ((id: string) => boolean) | undefined) => void
  /** Where to find the elements if there is no diagram. Without it, they are listed here. */
  list?: string
  /** The diagram is the main thing on the page. */
  tall?: boolean
}

/** The diagram of one version of a process. What it shows is also in a list. */
export function Diagram({ definition, marks = noMarks, selected, onSelect, onDrawn, list, tall = false }: Props) {
  const [wanted, setWanted] = useState(false)
  const [drawn, setDrawn] = useState<Drawn | { kind: 'no-viewer' }>()
  const [places, setPlaces] = useState<ReadonlyMap<string, HTMLElement>>(new Map())
  const box = useRef<HTMLDivElement>(null)
  // A version never changes.
  const xml = useQuery({ queryKey: ['xml', definition.id], queryFn: ({ signal }) => getText(pathOf('process-definitions', definition.id, '/xml'), signal), staleTime: Infinity })
  const ask = xml.data !== undefined && !wanted && isLarge(xml.data)
  const text = ask ? undefined : xml.data
  const events = useRef({ onSelect, onDrawn })
  useEffect(() => {
    events.current = { onSelect, onDrawn }
  })

  useEffect(() => {
    const element = box.current
    if (text === undefined || !element) return
    let ended = false
    let destroy: (() => void) | undefined
    const show = (result: Drawn | { kind: 'no-viewer' }) => {
      if (ended) return
      setDrawn(result)
      if (result.kind === 'drawn') events.current.onDrawn?.(result.drawing.has)
    }
    void (async () => {
      const { createViewer } = await import('../lib/viewer.ts')
      if (ended) return
      const viewer = createViewer(element)
      destroy = viewer.destroy
      const result = await viewer.draw({ xml: text, processKey: definition.key, onSelect: (id) => events.current.onSelect?.(id) })
      if (result) show(result)
    })().catch(() => show({ kind: 'no-viewer' }))
    return () => {
      ended = true
      destroy?.()
      setDrawn(undefined)
      setPlaces(new Map())
      events.current.onDrawn?.(undefined)
    }
  }, [text, definition.key])

  const drawing: Drawing | undefined = drawn?.kind === 'drawn' ? drawn.drawing : undefined
  useEffect(() => {
    drawing?.mark(marks, setPlaces)
  }, [drawing, marks])
  const label = `Diagram of the process ${definition.key}. ${list ?? 'The page has its details.'}`
  useEffect(() => {
    drawing?.describe(label)
  }, [drawing, label])
  useEffect(() => {
    drawing?.select(selected)
  }, [drawing, selected])

  const failed = drawn !== undefined && drawn.kind !== 'drawn'
  const present = [...new Set([...marks].filter(([id]) => places.has(id)).map(([, mark]) => mark.kind))]
  return (
    <section aria-label="Diagram" className="relative">
      {xml.error && !xml.data && <Problem error={xml.error} onRetry={() => void xml.refetch()} />}
      {!drawn && !ask && !xml.error && <div className="absolute inset-x-0 top-0"><Loading what="the diagram" /></div>}
      {ask && (
        <div className="space-y-2 px-2 py-4">
          <p>This model is large. The page can stand still while the diagram is drawn.</p>
          <Button onClick={() => setWanted(true)}>Show the diagram</Button>
        </div>
      )}
      {drawn?.kind === 'no-viewer' && <Sentence>The diagram could not be loaded. Reload the page.</Sentence>}
      {drawn?.kind === 'no-diagram' && <Sentence>This model has no diagram of the process. {list}</Sentence>}
      {drawn?.kind === 'not-drawable' && <Sentence>The diagram of this model cannot be drawn. {list}</Sentence>}
      {drawn && 'elements' in drawn && drawn.elements.length > 0 && list === undefined && <Elements elements={drawn.elements} />}
      {drawn?.kind === 'drawn' && drawn.missing > 0 && <Sentence>The diagram does not have all elements of the process: {drawn.missing} {drawn.missing === 1 ? 'is' : 'are'} missing.</Sentence>}
      <div className="relative">
        {/* It has its size before the drawing begins, because labels and zoom need it. */}
        <div ref={box} data-diagram className={text === undefined || failed ? 'hidden' : `overflow-hidden px-2 max-md:h-64 ${tall ? 'md:h-[clamp(20rem,46vh,34rem)]' : 'md:h-[clamp(17rem,34vh,24rem)]'} ${drawing ? '' : 'invisible'}`} />
        {/* Below the drawing, beside the logo, which nothing may cover. */}
        {drawing && (
          <div className="pointer-events-none absolute right-0 bottom-0 left-24 flex min-h-11 flex-wrap items-center justify-end gap-x-4 gap-y-1">
            {present.length > 0 && (
              <ul aria-label="Legend" className="flex flex-wrap gap-x-4 gap-y-1 text-label">
                {present.map((kind) => <li key={kind} className="flex items-center gap-1.5"><span className="ag-marker" data-alone data-state={kinds[kind].state}><MarkIcon kind={kind} /></span>{kinds[kind].label}</li>)}
              </ul>
            )}
            <div className="pointer-events-auto flex">
              <IconButton label="Zoom out" icon="minus" onClick={() => drawing.zoom('out')} />
              <IconButton label="Zoom in" icon="plus" onClick={() => drawing.zoom('in')} />
              <IconButton label="Show all" icon="fit" onClick={() => drawing.zoom('fit')} />
            </div>
          </div>
        )}
      </div>
      {[...marks].map(([id, { kind, count }]) => {
        const place = places.get(id)
        return place && createPortal(
          <span className="ag-marker" data-alone={count === 1 || undefined} data-state={kinds[kind].state} title={count > 1 ? `${kinds[kind].label}: ${count}` : kinds[kind].label}><MarkIcon kind={kind} />{count > 1 && count}</span>, place, id)
      })}
    </section>
  )
}

const MarkIcon = ({ kind }: { kind: Mark['kind'] }) => (kind === 'unknown' ? <span aria-hidden="true">?</span> : <StateIcon state={kinds[kind].state} size={12} />)

const Sentence = ({ children }: { children: ReactNode }) => <p className="px-2 py-2">{children}</p>

const most = 200

function Elements({ elements }: { elements: ModelElement[] }) {
  return (
    <div className={`${cardClass} py-2`}>
      <ul aria-label="Elements">
        {elements.slice(0, most).map((e, index) => (
          <li key={index} className="grid gap-x-4 px-5 py-1.5 sm:grid-cols-[14rem_minmax(0,1fr)]">
            <span className="text-ink-muted"><Plain>{e.type}</Plain></span>
            <span className="min-w-0"><Plain>{e.name ?? e.id}</Plain></span>
          </li>
        ))}
      </ul>
      {elements.length > most && <p className="px-5 py-2 text-ink-muted">And {elements.length - most} more. The BPMN file has all of them.</p>}
    </div>
  )
}
