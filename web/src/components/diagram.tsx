import { useQuery } from '@tanstack/react-query'
import { useEffect, useRef, useState, type ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { getText, pathOf } from '../lib/api.ts'
import { isLarge, type Mark, type ModelElement } from '../lib/diagram.ts'
import type { Drawing, Drawn } from '../lib/viewer.ts'
import { StateIcon } from './state-icons.tsx'
import { Button, Loading, Plain, Problem, Section } from './ui.tsx'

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
}

/** The diagram of one version of a process. What it shows is also in a list. */
export function Diagram({ definition, marks = noMarks, selected, onSelect, onDrawn, list }: Props) {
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
    <Section title="Diagram" actions={drawing && (
      <div className="flex flex-wrap gap-2">
        <Button onClick={() => drawing.zoom('in')}>Zoom in</Button>
        <Button onClick={() => drawing.zoom('out')}>Zoom out</Button>
        <Button onClick={() => drawing.zoom('fit')}>Show all</Button>
      </div>
    )}>
      {xml.error && !xml.data && <Problem error={xml.error} onRetry={() => void xml.refetch()} />}
      {!drawn && !ask && !xml.error && <Loading what="the diagram" />}
      {ask && (
        <div className="space-y-2 p-4">
          <p>This model is large. The page can stand still while the diagram is drawn.</p>
          <Button onClick={() => setWanted(true)}>Show the diagram</Button>
        </div>
      )}
      {drawn?.kind === 'no-viewer' && <Sentence>The diagram could not be loaded. Reload the page.</Sentence>}
      {drawn?.kind === 'no-diagram' && <Sentence>This model has no diagram of the process. {list}</Sentence>}
      {drawn?.kind === 'not-drawable' && <Sentence>The diagram of this model cannot be drawn. {list}</Sentence>}
      {drawn && 'elements' in drawn && drawn.elements.length > 0 && list === undefined && <Elements elements={drawn.elements} />}
      {drawn?.kind === 'drawn' && drawn.missing > 0 && <Sentence>The diagram does not have all elements of the process: {drawn.missing} {drawn.missing === 1 ? 'is' : 'are'} missing.</Sentence>}
      {/* It has its size before the drawing begins, because labels and zoom need it. */}
      <div ref={box} data-diagram className={text === undefined || failed ? 'hidden' : `h-[min(28rem,60vh)] overflow-hidden ${drawing ? '' : 'invisible'}`} />
      {present.length > 0 && (
        <ul aria-label="Legend" className="flex flex-wrap gap-4 border-t border-line px-4 py-2 text-label">
          {present.map((kind) => <li key={kind} className="flex items-center gap-1.5"><span className="ag-marker" data-state={kinds[kind].state}><MarkIcon kind={kind} /></span>{kinds[kind].label}</li>)}
        </ul>
      )}
      {[...marks].map(([id, { kind, count }]) => {
        const place = places.get(id)
        return place && createPortal(
          <span className="ag-marker" data-state={kinds[kind].state} title={`${kinds[kind].label}: ${count}`}><MarkIcon kind={kind} />{count}</span>, place, id)
      })}
    </Section>
  )
}

const MarkIcon = ({ kind }: { kind: Mark['kind'] }) => (kind === 'unknown' ? <span aria-hidden="true">?</span> : <StateIcon state={kinds[kind].state} size={12} />)

const Sentence = ({ children }: { children: ReactNode }) => <p className="p-4">{children}</p>

const most = 200

function Elements({ elements }: { elements: ModelElement[] }) {
  return (
    <>
      <ul aria-label="Elements">
        {elements.slice(0, most).map((e, index) => (
          <li key={index} className="grid gap-x-4 border-t border-line px-4 py-1 sm:grid-cols-[14rem_1fr]">
            <span className="text-ink-muted"><Plain>{e.type}</Plain></span>
            <span className="min-w-0"><Plain>{e.name ?? e.id}</Plain></span>
          </li>
        ))}
      </ul>
      {elements.length > most && <p className="border-t border-line px-4 py-2 text-ink-muted">And {elements.length - most} more. The BPMN file has all of them.</p>}
    </>
  )
}
