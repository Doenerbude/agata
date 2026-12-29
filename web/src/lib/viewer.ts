// The only file that loads bpmn-js. It is imported on demand, so it has a chunk of its own.
import OutlineModule from 'bpmn-js/lib/features/outline'
import DrilldownModule from 'bpmn-js/lib/features/drilldown'
import NavigatedViewer from 'bpmn-js/lib/NavigatedViewer'
import 'diagram-js/assets/diagram-js.css'
import '../styles/diagram-theme.css'
import { clean, diagramOf, elementsOf, missingIn, type Definitions, type Mark, type ModelElement } from './diagram.ts'

interface Shape { id: string; labelTarget?: Shape; x?: number; y?: number; width?: number; height?: number; businessObject?: { name?: unknown } }
interface Canvas {
  zoom: (level: number | 'fit-viewport', center?: 'auto') => number
  addMarker: (id: string, marker: string) => void
  removeMarker: (id: string, marker: string) => void
  viewbox: () => { x: number; y: number; width: number; height: number }
  scrollToElement: (element: Shape) => void
  resized: () => void
}
interface Services {
  canvas: Canvas
  elementRegistry: { get: (id: string) => Shape | undefined }
  overlays: { add: (id: string, type: string, overlay: { position: object; html: HTMLElement }) => void; remove: (filter: { type: string }) => void }
  selection: { select: (element: Shape | null) => void }
  moddle: { fromXML: (xml: string, type: string) => Promise<{ rootElement: Definitions }> }
}

export interface Drawing {
  has: (id: string) => boolean
  /** The name of an element in the model, on one line. */
  nameOf: (id: string) => string | undefined
  /** Colors the elements, and gives an empty place for the marker of each. */
  mark: (marks: ReadonlyMap<string, Mark>, onPlaces: (places: Map<string, HTMLElement>) => void) => void
  select: (id: string | undefined) => void
  /** The text for screen readers. */
  describe: (label: string) => void
  zoom: (step: 'in' | 'out' | 'fit') => void
}

export type Drawn =
  /** `missing`: how many elements of the process the diagram does not have. */
  | { kind: 'drawn'; drawing: Drawing; missing: number }
  | { kind: 'no-diagram' | 'not-drawable'; elements: ModelElement[] }

interface Options {
  xml: string
  processKey: string
  onSelect: (id: string | undefined) => void
}

/** Without the way into subprocesses: it builds HTML and links from the model, and its style has a `data:` image. */
const modules = (NavigatedViewer.prototype as unknown as { _modules: unknown[] })._modules.filter((module) => module !== DrilldownModule)

/** Draws into an empty element. The caller calls `destroy`, also if the model cannot be drawn.
 * After that, `draw` stops at its next step and returns nothing. */
export function createViewer(container: HTMLElement): { draw: (options: Options) => Promise<Drawn | undefined>; destroy: () => void } {
  const options = {
    container,
    modules,
    additionalModules: [OutlineModule],
    // The wheel scrolls the page, as everywhere else.
    zoomScroll: { enabled: false },
    textRenderer: { defaultStyle: { fontFamily: 'Archivo', fontSize: 12 }, externalStyle: { fontSize: 12 } },
    bpmnRenderer: { defaultFillColor: 'var(--diagram-fill)', defaultStrokeColor: 'var(--diagram-stroke)', defaultLabelColor: 'var(--ink)' },
  }
  const viewer = new NavigatedViewer(options)
  const get = <K extends keyof Services>(name: K) => viewer.get(name) as Services[K]
  const canvas = get('canvas')
  let isDestroyed = false
  /** The library also reports what the page itself selects. Only people choose. */
  let isOwn = false
  const size = new ResizeObserver(() => canvas.resized())

  const draw = async ({ xml, processKey, onSelect }: Options): Promise<Drawn | undefined> => {
    let elements: ModelElement[] = []
    let missing = 0
    const has = (id: string) => get('elementRegistry').get(id) !== undefined
    try {
      // Labels are measured, so the font has to be there.
      await document.fonts.load('12px Archivo').catch(() => undefined)
      if (isDestroyed) return undefined
      const { rootElement: definitions } = await get('moddle').fromXML(xml, 'bpmn:Definitions')
      if (isDestroyed) return undefined
      elements = elementsOf(definitions, processKey)
      const diagram = diagramOf(definitions, processKey)
      if (!diagram) return { kind: 'no-diagram', elements }
      if (!clean(definitions)) return { kind: 'not-drawable', elements }
      await viewer.importDefinitions(definitions as never, diagram as never)
      if (isDestroyed) return undefined
      missing = missingIn(definitions, processKey, has)
      canvas.zoom('fit-viewport', 'auto')
    } catch {
      if (isDestroyed) return undefined
      return { kind: 'not-drawable', elements }
    }
    size.observe(container)
    viewer.on('selection.changed', ({ newSelection }: { newSelection: Shape[] }) => {
      if (isOwn || isDestroyed) return
      // A name beside its element is a shape of its own.
      const shape = newSelection.length === 1 ? newSelection[0] : undefined
      onSelect(shape?.labelTarget?.id ?? shape?.id)
    })
    return { kind: 'drawn', drawing: drawing(container, get, (element) => {
      isOwn = true
      try {
        get('selection').select(element)
      } finally {
        isOwn = false
      }
    }), missing }
  }
  return {
    draw,
    destroy: () => {
      isDestroyed = true
      size.disconnect()
      viewer.destroy()
    },
  }
}

const classes = { waiting: 'ag-active', unknown: undefined, failed: 'ag-incident', stuck: 'ag-incident' }

function drawing(container: HTMLElement, get: <K extends keyof Services>(name: K) => Services[K], select: (element: Shape | null) => void): Drawing {
  const canvas = get('canvas')
  const shape = (id: string) => get('elementRegistry').get(id)
  let marked: [id: string, name: string][] = []
  return {
    has: (id) => shape(id) !== undefined,
    nameOf: (id) => {
      const name = shape(id)?.businessObject?.name
      return (typeof name === 'string' && name.replace(/\s+/g, ' ').trim()) || undefined
    },
    mark: (marks, onPlaces) => {
      for (const [id, name] of marked) canvas.removeMarker(id, name)
      get('overlays').remove({ type: 'state' })
      marked = []
      const places = new Map<string, HTMLElement>()
      for (const [id, { kind }] of marks) {
        if (!shape(id)) continue
        const place = document.createElement('div')
        get('overlays').add(id, 'state', { position: { bottom: 12, right: 16 }, html: place })
        const name = classes[kind]
        if (name) {
          canvas.addMarker(id, name)
          marked.push([id, name])
        }
        places.set(id, place)
      }
      onPlaces(places)
    },
    select: (id) => {
      const element = id === undefined ? undefined : shape(id)
      select(element ?? null)
      if (!element) return
      // The library also moves the diagram if the element is in view already.
      const { x = 0, y = 0, width = 0, height = 0 } = element
      const view = canvas.viewbox()
      const isInView = x >= view.x && y >= view.y && x + width <= view.x + view.width && y + height <= view.y + view.height
      if (!isInView) canvas.scrollToElement(element)
    },
    describe: (label) => {
      const svg = container.querySelector('.djs-container > svg')
      svg?.setAttribute('role', 'img')
      svg?.setAttribute('aria-label', label)
    },
    zoom: (step) => {
      if (step === 'fit') canvas.zoom('fit-viewport', 'auto')
      else canvas.zoom(Math.min(4, Math.max(0.1, (canvas.zoom as () => number)() * (step === 'in' ? 1.25 : 0.8))))
    },
  }
}
