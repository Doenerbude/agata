import { BpmnModdle } from './moddle.ts'
import { expect, test } from 'vitest'
import { clean, diagramOf, elementsOf, isLarge, marksOf, missingIn, type Definitions } from '../src/lib/diagram.ts'

const parse = async (body: string) => {
  const xml = `<d:definitions xmlns:d="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:di="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC" xmlns:dd="http://www.omg.org/spec/DD/20100524/DI" xmlns:bioc="http://bpmn.io/schema/bpmn/biocolor/1.0" xmlns:color="http://www.omg.org/spec/BPMN/non-normative/color/1.0" xmlns:other="http://bpmn.io/schema/bpmn/biocolor/1.0" id="D" targetNamespace="t">${body}</d:definitions>`
  return (await new BpmnModdle().fromXML(xml, 'bpmn:Definitions')).rootElement as unknown as Definitions
}
const bounds = (x = '1', width = '100') => `<dc:Bounds x="${x}" y="2" width="${width}" height="80"/>`
const drawn = (shape: string, plane = 'P') => `<di:BPMNDiagram id="G_${plane}"><di:BPMNPlane id="L_${plane}" bpmnElement="${plane}">${shape}</di:BPMNPlane></di:BPMNDiagram>`
const task = (name = 'A') => `<d:process id="P"><d:task id="T" name="${name}"/></d:process>`

const waiting = (elementId: string, more: object = {}) => ({ id: elementId, elementId, elementType: 'task', waitsFor: 'user', ...more })

test('marks: failed before waiting, with a count, and joins only if the instance is stuck', () => {
  const list = [waiting('A'), waiting('A', { waitsFor: 'job', job: { retries: 0 } }), waiting('W', { id: 'w', waitsFor: 'worker' }), waiting('J', { waitsFor: 'paths' })]
  const none = new Map()
  expect([...marksOf(list, none, false)]).toEqual([['A', { kind: 'failed', count: 2 }], ['W', { kind: 'unknown', count: 1 }], ['J', { kind: 'waiting', count: 1 }]])
  expect(marksOf(list, new Map([['w', { retries: 0 }]]), false).get('W')?.kind).toBe('failed')
  expect(marksOf(list, new Map([['w', { retries: null }]]), false).get('W')?.kind).toBe('waiting')
  expect(marksOf(list, none, true).get('J')?.kind).toBe('stuck')
  expect(marksOf([waiting('constructor')], none, false).get('constructor')?.count).toBe(1)
})

test('the diagram of the process, also as a pool, or none', async () => {
  const two = await parse(`${task()}<d:process id="Q"/>${drawn('', 'Q')}${drawn('')}`)
  expect(diagramOf(two, 'P')?.id).toBe('G_P')
  const pool = await parse(`<d:collaboration id="C"><d:participant id="R" processRef="P"/></d:collaboration>${task()}${drawn('', 'C')}`)
  expect(diagramOf(pool, 'P')?.id).toBe('G_C')
  expect(diagramOf(pool, 'Q')).toBeUndefined()
  expect(diagramOf(await parse(task()), 'P')).toBeUndefined()
  expect(diagramOf(await parse(`${task()}<di:BPMNDiagram id="G"/>`), 'P')).toBeUndefined()
  expect(diagramOf(await parse(`${task()}${drawn('', 'missing')}`), 'P')).toBeUndefined()
})

test('colors of the file are gone, whatever their prefix is', async () => {
  const definitions = await parse(`${task()}${drawn(`<di:BPMNShape id="S" bpmnElement="T" bioc:fill="url(http://example.com/a)" color:border-color="red" other:stroke="javascript:1">${bounds()}<di:BPMNLabel color:color="red">${bounds()}</di:BPMNLabel></di:BPMNShape>`)}`)
  const shape = definitions.diagrams![0]!.plane!.planeElement![0]!
  expect(shape.get('bioc:fill')).toBe('url(http://example.com/a)')
  expect(clean(definitions)).toBe(true)
  for (const name of ['bioc:fill', 'bioc:stroke', 'color:background-color', 'color:border-color']) expect(shape.get(name), name).toBeUndefined()
  expect(shape.label!.get('color:color')).toBeUndefined()
  expect(shape.bounds).toMatchObject({ x: 1, width: 100 })
})

test('coordinates that no screen can show are refused', async () => {
  const shape = (b: string) => `${task()}${drawn(`<di:BPMNShape id="S" bpmnElement="T">${b}</di:BPMNShape>`)}`
  const edge = (x: string) => `${task()}${drawn(`<di:BPMNEdge id="E" bpmnElement="T"><dd:waypoint x="${x}" y="0"/><dd:waypoint x="1" y="1"/></di:BPMNEdge>`)}`
  expect(clean(await parse(shape(bounds('-5000'))))).toBe(true)
  for (const x of ['1e308', '-1e308', 'NaN', 'INF', 'abc', '1e7']) {
    expect(clean(await parse(shape(bounds(x)))), x).toBe(false)
    expect(clean(await parse(edge(x))), x).toBe(false)
  }
  expect(clean(await parse(shape(bounds('1', '-10'))))).toBe(false)
  expect(clean(await parse(shape('')))).toBe(false)
  expect(clean(await parse(shape(bounds())))).toBe(true)
})

test('long texts are cut before they are drawn', async () => {
  const definitions = await parse(`<d:process id="P"><d:task id="T" name="${'x'.repeat(100_000)}"/><d:textAnnotation id="N"><d:text>${'y'.repeat(100_000)}</d:text></d:textAnnotation></d:process>
    ${drawn(`<di:BPMNShape id="S" bpmnElement="T">${bounds()}</di:BPMNShape><di:BPMNShape id="S2" bpmnElement="N">${bounds()}</di:BPMNShape><di:BPMNShape id="S3" bpmnElement="missing">${bounds()}</di:BPMNShape>`)}`)
  expect(clean(definitions)).toBe(true)
  const [a, b] = definitions.diagrams![0]!.plane!.planeElement!
  expect(a!.bpmnElement!.name).toMatch(/^x{120}…$/)
  expect(b!.bpmnElement!.text).toMatch(/^y{300}…$/)
})

test('elements of the process that the diagram does not have are counted', async () => {
  const definitions = await parse('<d:process id="P"><d:startEvent id="S"/><d:sequenceFlow id="f" sourceRef="S" targetRef="T"/><d:task id="T"/><d:dataObject id="O"/></d:process>')
  expect(missingIn(definitions, 'P', () => true)).toBe(0)
  expect(missingIn(definitions, 'P', (id) => id === 'S')).toBe(2)
})

test('a model without a diagram has a list of its elements, but not of its flows', async () => {
  const definitions = await parse('<d:process id="P"><d:startEvent id="S"/><d:sequenceFlow id="f" sourceRef="S" targetRef="B"/><d:subProcess id="B" name="Sub"><d:userTask id="U"/></d:subProcess></d:process><d:process id="Q"><d:task id="X"/></d:process>')
  expect(elementsOf(definitions, 'P')).toEqual([{ id: 'S', type: 'startEvent' }, { id: 'B', type: 'subProcess', name: 'Sub' }, { id: 'U', type: 'userTask' }])
  expect(elementsOf(definitions, 'missing')).toEqual([])
})

test('a large model asks first', () => {
  const shapes = (count: number, prefix = 'bpmndi:') => `<${prefix}BPMNShape id="a"/>`.repeat(count)
  expect(isLarge(shapes(1_000))).toBe(false)
  expect(isLarge(shapes(1_001))).toBe(true)
  expect(isLarge(shapes(1_001, ''))).toBe(true)
  expect(isLarge('x'.repeat(2_000_000))).toBe(false)
  expect(isLarge('x'.repeat(2_000_001))).toBe(true)
})

test('asks before it draws a model with very many elements', () => {
  const elements = (count: number) => '<bpmn:incoming>f</bpmn:incoming>\n'.repeat(count)
  expect(isLarge(elements(15_000))).toBe(false)
  expect(isLarge(elements(15_001))).toBe(true)
  // A usual model, with everything that a modeler writes for 1,000 shapes and flows
  const usual = '<bpmn:task id="a"><bpmn:incoming>f</bpmn:incoming><bpmn:outgoing>g</bpmn:outgoing></bpmn:task><bpmn:sequenceFlow id="f"/><bpmndi:BPMNShape><dc:Bounds/><bpmndi:BPMNLabel/></bpmndi:BPMNShape><bpmndi:BPMNEdge><di:waypoint/><di:waypoint/><bpmndi:BPMNLabel><dc:Bounds/></bpmndi:BPMNLabel></bpmndi:BPMNEdge>'
  expect(isLarge(usual.repeat(500))).toBe(false)
})
