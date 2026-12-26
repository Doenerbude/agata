// The only file that loads bpmn-js. It is imported on demand, so it has a chunk of its own.
import OutlineModule from 'bpmn-js/lib/features/outline'
import DrilldownModule from 'bpmn-js/lib/features/drilldown'
import NavigatedViewer from 'bpmn-js/lib/NavigatedViewer'
import 'diagram-js/assets/diagram-js.css'
import '../styles/diagram-theme.css'
import { clean, diagramOf, elementsOf, type Definitions, type Mark, type ModelElement } from './diagram.ts'

interface Shape { id: string; x?: number; y?: number; width?: number; height?: number }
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
  /** Colors the elements, and gives an empty place for the marker of each. */
  mark: (marks: ReadonlyMap<string, Mark>, onPlaces: (places: Map<string, HTMLElement>) => void) => void
  select: (id: string | undefined) => void
  zoom: (step: 'in' | 'out' | 'fit') => void
}

export type Drawn =
  | { kind: 'drawn'; drawing: Drawing }
  | { kind: 'no-diagram' | 'not-drawable'; elements: ModelElement[] }

interface Options {
  xml: string
  processKey: string
  label: string
  onSelect: (id: string | undefined) => void
}

/** Without the way into subprocesses: it builds HTML and links from the model, and its style has a `data:` image. */
const modules = (NavigatedViewer.prototype as unknown as { _modules: unknown[] })._modules.filter((module) => module !== DrilldownModule)

/** Draws into an empty element. The caller calls `destroy`, also if the model cannot be drawn. */
export function createViewer(container: HTMLElement): { draw: (options: Options) => Promise<Drawn>; destroy: () => void } {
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
  const size = new ResizeObserver(() => canvas.resized())

  const draw = async ({ xml, processKey, label, onSelect }: Options): Promise<Drawn> => {
    let elements: ModelElement[] = []
    try {
      // Labels are measured, so the font has to be there.
      await document.fonts.load('12px Archivo').catch(() => undefined)
      const { rootElement: definitions } = await get('moddle').fromXML(xml, 'bpmn:Definitions')
      elements = elementsOf(definitions, processKey)
      const diagram = diagramOf(definitions, processKey)
      if (!diagram) return { kind: 'no-diagram', elements }
      if (!clean(definitions)) return { kind: 'not-drawable', elements }
      await viewer.importDefinitions(definitions as never, diagram as never)
      canvas.zoom('fit-viewport', 'auto')
    } catch {
      return { kind: 'not-drawable', elements }
    }
    const svg = container.querySelector('svg[data-element-id], .djs-container > svg')
    svg?.setAttribute('role', 'img')
    svg?.setAttribute('aria-label', label)
    size.observe(container)
    viewer.on('selection.changed', ({ newSelection }: { newSelection: Shape[] }) => onSelect(newSelection.length === 1 ? newSelection[0]!.id : undefined))
    return { kind: 'drawn', drawing: drawing(get) }
  }
  return {
    draw,
    destroy: () => {
      size.disconnect()
      viewer.destroy()
    },
  }
}

const classes = { waiting: 'ag-active', failed: 'ag-incident', stuck: 'ag-incident' }

function drawing(get: <K extends keyof Services>(name: K) => Services[K]): Drawing {
  const canvas = get('canvas')
  const shape = (id: string) => get('elementRegistry').get(id)
  let marked: [id: string, name: string][] = []
  return {
    has: (id) => shape(id) !== undefined,
    mark: (marks, onPlaces) => {
      for (const [id, name] of marked) canvas.removeMarker(id, name)
      get('overlays').remove({ type: 'state' })
      marked = []
      const places = new Map<string, HTMLElement>()
      for (const [id, { kind }] of marks) {
        if (!shape(id)) continue
        const place = document.createElement('div')
        canvas.addMarker(id, classes[kind])
        get('overlays').add(id, 'state', { position: { top: -12, left: 6 }, html: place })
        marked.push([id, classes[kind]])
        places.set(id, place)
      }
      onPlaces(places)
    },
    select: (id) => {
      const element = id === undefined ? undefined : shape(id)
      get('selection').select(element ?? null)
      if (!element) return
      // The library also moves the diagram if the element is in view already.
      const { x = 0, y = 0, width = 0, height = 0 } = element
      const view = canvas.viewbox()
      const isInView = x >= view.x && y >= view.y && x + width <= view.x + view.width && y + height <= view.y + view.height
      if (!isInView) canvas.scrollToElement(element)
    },
    zoom: (step) => {
      if (step === 'fit') canvas.zoom('fit-viewport', 'auto')
      else canvas.zoom(Math.min(4, Math.max(0.1, (canvas.zoom as () => number)() * (step === 'in' ? 1.25 : 0.8))))
    },
  }
}
