// What a diagram shows, and what a model may bring into it. The XML is not trusted
// (docs/04-design-system.md, "Diagrams"). Nothing here needs bpmn-js, so tests can run it.
import type { ExternalTaskItem, Waiting } from './api-types.ts'
import { waitingStatus } from './states.ts'

/** The parts of the parsed model that are read here. */
export interface Node {
  $type: string
  id?: string
  name?: string
  text?: string
  get: (name: string) => unknown
  set: (name: string, value: unknown) => void
  flowElements?: Node[]
  participants?: { processRef?: Node }[]
  categoryValueRef?: { value?: string }
  messageRef?: Node
}
interface Bounds { x: number; y: number; width: number; height: number }
export interface DiagramElement extends Node {
  bpmnElement?: Node
  bounds?: Bounds
  waypoint?: { x: number; y: number }[]
  label?: Node & { bounds?: Bounds }
}
export interface Plane extends DiagramElement { planeElement?: DiagramElement[] }
export interface ModelDiagram { id?: string; plane?: Plane }
export interface Definitions extends Node { rootElements?: Node[]; diagrams?: ModelDiagram[] }

export interface Mark {
  kind: 'waiting' | 'failed' | 'stuck'
  /** How many tasks, jobs or paths wait at the element. */
  count: number
}

/** One mark for each element, with its most urgent state. */
export function marksOf(waiting: Waiting[], tasks: ReadonlyMap<string, Pick<ExternalTaskItem, 'retries'>>, stuck: boolean): Map<string, Mark> {
  const marks = new Map<string, Mark>()
  for (const item of waiting) {
    const { icon } = waitingStatus(item, tasks.get(item.id), stuck)
    const kind = icon === 'job-failed' ? 'failed' : icon === 'incident' ? 'stuck' : 'waiting'
    const mark = marks.get(item.elementId)
    if (!mark) marks.set(item.elementId, { kind, count: 1 })
    else marks.set(item.elementId, { kind: mark.kind === 'waiting' ? kind : mark.kind, count: mark.count + 1 })
  }
  return marks
}

/** The first diagram in the file that shows the process, alone or as a pool. */
export function diagramOf(definitions: Definitions, processKey: string): ModelDiagram | undefined {
  return definitions.diagrams?.find(({ plane }) => {
    const element = plane?.bpmnElement
    return element?.id === processKey || element?.participants?.some((p) => p.processRef?.id === processKey)
  })
}

const colors = ['bioc:fill', 'bioc:stroke', 'color:background-color', 'color:border-color', 'color:color']
const maxName = 120
const maxText = 300
const maxCoordinate = 1_000_000

const isPlace = (value: unknown) => typeof value === 'number' && Math.abs(value) <= maxCoordinate
const isBox = (b: Bounds) => [b.x, b.y, b.width, b.height].every(isPlace) && b.width >= 0 && b.height >= 0
const cut = (text: string, most: number) => (text.length > most ? `${text.slice(0, most)}…` : text)

/** Removes colors, and cuts texts that would take long to lay out. Returns `false` if a place in
 * the diagram cannot be drawn. The file itself stays as it is. */
export function clean(definitions: Definitions): boolean {
  for (const { plane } of definitions.diagrams ?? []) {
    for (const di of plane ? [plane, ...(plane.planeElement ?? [])] : []) {
      for (const part of [di, di.label]) for (const color of colors) part?.set(color, undefined)
      if (di.$type === 'bpmndi:BPMNShape' && !di.bounds) return false
      if (di.bounds && !isBox(di.bounds)) return false
      if (di.label?.bounds && !isBox(di.label.bounds)) return false
      if (di.waypoint?.some((p) => !isPlace(p.x) || !isPlace(p.y))) return false
      const element = di.bpmnElement
      for (const named of [element, element?.messageRef]) if (named?.name) named.name = cut(named.name, maxName)
      if (element?.text) element.text = cut(element.text, maxText)
      if (element?.categoryValueRef?.value) element.categoryValueRef.value = cut(element.categoryValueRef.value, maxName)
    }
  }
  return true
}

export interface ModelElement { id: string; type: string; name?: string }

/** The elements of a process, for a model without a diagram. */
export function elementsOf(definitions: Definitions, processKey: string): ModelElement[] {
  const result: ModelElement[] = []
  const open = definitions.rootElements?.filter((e) => e.$type === 'bpmn:Process' && e.id === processKey) ?? []
  for (let node = open.pop(); node; node = open.pop()) {
    if (node.$type !== 'bpmn:Process' && node.$type !== 'bpmn:SequenceFlow' && node.id !== undefined) {
      const type = node.$type.replace(/^bpmn:/, '')
      result.push({ id: node.id, type: type.charAt(0).toLowerCase() + type.slice(1), ...(node.name && { name: node.name }) })
    }
    for (const child of (node.flowElements ?? []).toReversed()) open.push(child)
  }
  return result
}

const largeText = 2_000_000
const largeCount = 1_000

/** Whether drawing can take so long that somebody has to ask for it. Looks only at the text. */
export function isLarge(xml: string): boolean {
  if (xml.length > largeText) return true
  let count = 0
  for (const _ of xml.matchAll(/<(?:[\w.-]+:)?BPMN(?:Shape|Edge)\b/g)) if (++count > largeCount) return true
  return false
}
