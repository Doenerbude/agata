import { BpmnModdle } from './moddle.ts'
import { afterEach, expect, test, vi } from 'vitest'
import DrilldownModule from 'bpmn-js/lib/features/drilldown'

// Node has no DOM, so a viewer stands in that keeps what it gets. The parser and the modules are the real ones.
const seen = vi.hoisted(() => ({ options: undefined as { modules: unknown[] } | undefined, original: [] as unknown[], imported: undefined as unknown, handlers: new Map<string, (event: object) => void>() }))
vi.mock('bpmn-js/lib/NavigatedViewer', async (load) => {
  const { default: Real } = await load<{ default: { prototype: { _modules: unknown[] } } }>()
  seen.original = Real.prototype._modules
  class Viewer {
    constructor(options: { modules: unknown[] }) {
      seen.options = options
    }
    get = (name: string) => ({
      moddle: new BpmnModdle(),
      canvas: { zoom: () => 1, resized: () => undefined },
      elementRegistry: { get: (id: string) => (id === 'T' ? { id } : undefined) },
    })[name]
    importDefinitions = async (definitions: { diagrams: { plane: { planeElement: { get: (name: string) => unknown }[] } }[] }) => {
      seen.imported = definitions.diagrams[0]!.plane.planeElement[0]!.get('bioc:fill')
      return { warnings: [] }
    }
    on = (name: string, handler: (event: object) => void) => seen.handlers.set(name, handler)
    destroy = () => undefined
  }
  ;(Viewer.prototype as unknown as { _modules: unknown[] })._modules = seen.original
  return { default: Viewer }
})
const { createViewer } = await import('../src/lib/viewer.ts')

const xml = `<d:definitions xmlns:d="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:di="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC" xmlns:bioc="http://bpmn.io/schema/bpmn/biocolor/1.0" id="D">
  <d:process id="P"><d:task id="T"/><d:task id="Gone"/></d:process>
  <di:BPMNDiagram id="G"><di:BPMNPlane id="L" bpmnElement="P"><di:BPMNShape id="S" bpmnElement="T" bioc:fill="red"><dc:Bounds x="1" y="1" width="100" height="80"/></di:BPMNShape></di:BPMNPlane></di:BPMNDiagram></d:definitions>`

function viewer(onSelect: (id: string | undefined) => void = () => {}) {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.stubGlobal('document', { fonts: { load: async () => [] } })
  seen.imported = 'nothing imported'
  const created = createViewer({ querySelector: () => null } as unknown as HTMLElement)
  return { ...created, drawn: created.draw({ xml, processKey: 'P', onSelect }) }
}
afterEach(() => vi.unstubAllGlobals())

test('the viewer has all modules but the one for subprocesses', () => {
  viewer()
  const { modules } = seen.options!
  expect(seen.original).toContain(DrilldownModule)
  expect(modules).not.toContain(DrilldownModule)
  expect(modules).toHaveLength(seen.original.length - 1)
})

test('colors are gone before the import, and missing elements are counted', async () => {
  const drawn = await viewer().drawn
  expect(seen.imported).toBeUndefined()
  expect(drawn).toMatchObject({ kind: 'drawn', missing: 1 })
})

test('a click on a label selects its element', async () => {
  const selected: (string | undefined)[] = []
  await viewer((id) => selected.push(id)).drawn
  const click = (...newSelection: object[]) => seen.handlers.get('selection.changed')!({ newSelection })
  click({ id: 'T_label', labelTarget: { id: 'T' } })
  click({ id: 'T' })
  click()
  expect(selected).toEqual(['T', 'T', undefined])
})

test('nothing is imported after the page is gone', async () => {
  const { drawn, destroy } = viewer()
  destroy()
  expect(await drawn).toBeUndefined()
  expect(seen.imported).toBe('nothing imported')
})
