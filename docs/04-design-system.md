# Agata: design system "Agate"

Decision: [ADR-0032](adr/0032-agate-design-system.md). Covers UI-1 to UI-5, UI-10 and UI-11.

Agata is an open-source BPMN 2.0 and DMN workflow engine. Its interface is a working tool: calm, precise and dense. The diagram and the data come first.

The name of the style is also its idea. **Agate** is the small type newspapers use for tables, and a mineral known by its bands. So Agata has very legible small type and one recurring shape, the **band**, which shows the mix of states behind a count.

## Principles

- **Data first.** The interface is neutral. Whatever is colored is either a state, a selection or an action.
- **Say what is wrong and how to fix it.** Every incident, error and empty list ends with a next step.
- **Never surprise.** Actions name their object and count. Rows do not move under the pointer.
- **Same state, same look.** A state looks the same in a table, a badge, a timeline and a diagram.

## Color

- Use semantic tokens in components. The raw palette (`mist-*`, `moss-*` and so on) exists only to define them.
- `ground` is the page, `surface` holds content, `sunk` is for the diagram canvas, table headers and code, `raised` is for anything that floats.
- `ink` and `ink-muted` are the only text colors for content.
- `action` means "you can do this": one primary button per region, links, checked controls. `selection` means "you picked this".
- `danger` is for destructive buttons and field errors. `state-incident` is for incidents. They share a red but not a meaning.
- Completed is neutral, not green. Finished work needs no attention, and no pair of states relies on telling red from green.
- Dark mode has its own values: states become lighter and lose saturation, and layers separate by lightness and a thin ring, not by shadow.

## Typography

- `Archivo` for everything, `Spline Sans Mono` for IDs, expressions, JSON and stack traces. Both use the SIL Open Font License and cover English and German.
- `body` (13 px) is the default. `reading` (14 px) is for forms and tasks. Nothing is smaller than 12 px.
- Figures are tabular in tables, counts and times. Right-align durations and amounts.
- Archivo has a width axis. In tight places, set long labels with `condensed` (88%) before you truncate them.
- Use sentence case. No capitals for emphasis.

## Space, shape and depth

- Spacing follows `space-1` to `space-8`. Page and panel padding is `space-4`.
- Radii are small: `radius-sm` for badges and checkboxes, `radius-md` for controls, `radius-lg` for floating layers. Regions have square corners.
- Separate regions with one `line` border or a change of ground. Never put a card inside a card.
- Only floating layers have a shadow: `shadow-popover` and `shadow-dialog`.

## Motion

- 120 ms for color changes, 180 ms for menus, panels and dialogs, with `cubic-bezier(0.2, 0, 0, 1)`.
- Data never animates. A loading spinner is the only endless motion.
- With reduced motion, both durations are 0 and the spinner stands still.

## Focus and keyboard

- Focus is a solid 2 px `focus` ring with 2 px offset. It is at least 3:1 on every ground. Never remove it.
- Every action works with the keyboard. Lists are one tab stop; J, K or the arrows move inside them.
- After an action, focus stays or moves to the next object. It never jumps to the top of the page.

## States

| Object | States |
| --- | --- |
| Instance | active, suspended, completed, canceled, incident |
| Job | waiting, running, retrying, failed |
| Task | unassigned, assigned to me, assigned to others, due soon, overdue |

- A state is always color, icon and label. In a diagram the label is in the tooltip and the legend, and the count stands beside the icon.
- If an object has several states, show the most urgent one first: incident before suspended before active, overdue before assignee.

## Diagrams

- BPMN and DMN keep their standard shapes, line styles and icons. Agata changes only color, weight and markers.
- Completed path: 3 px line and a check. Active: blue outline and a token. Not reached: thin grey line. Incident: red outline and a triangle. Selection: an outer ring in `action` that combines with all of them.
- The heatmap has five steps of one hue, `heat-1` to `heat-5`, from close to the canvas to far from it. It works for all common types of color blindness because only lightness changes.
- The bpmn.io logo stays visible and unchanged. Nothing may cover it. In dark mode it sits on a white plate.

## Dialog, side panel or full page

| Use | When | Example |
| --- | --- | --- |
| Dialog | One decision, at most three fields, nothing to compare | Suspend version, save filter |
| Side panel | Look at or change one item while the list stays in view | Instance preview, job details |
| Full page | Own link, several regions, or more than a minute of work | Instance detail, migration, permissions |
| Inline | A single value | Edit a variable |

## Writing

- Labels: verb and object. "Retry 37 jobs", not "Submit" or "OK". The same verb appears in the button, the dialog and the result.
- Errors have two parts: what happened, then what to do next.
- Name the cause in plain words, and keep the technical message in the stack trace.
- Address people directly in English and with "Sie" in German. Do not apologize, and do not blame.
- Numbers, dates and lists follow the language: 1,204 and 1.204, 2026-12-21 and 21.12.2026.
- Plan for German labels about 40% longer: buttons grow, headers wrap into a second row, tabs scroll. Never set a fixed width on a button.

| Do | Don't |
| --- | --- |
| The payment gateway did not answer. The worker tried 3 times. Check the gateway, then retry the job. | Error 503 |
| Cancel 888 instances | Are you sure? Yes / No |
| No instance matches these filters. Remove "State: suspended". | No data |
| "249,90" is not a number. Use a point: 249.90. | Invalid input |

English and German terms: incident, Störung. Retry, erneut ausführen. Suspend, anhalten. Claim, übernehmen. Release, zurückgeben.

## Do and don't

| Do | Don't |
| --- | --- |
| Show the band wherever a count hides several states | Add a chart for decoration |
| Use the plain badge where rows are crowded | Shorten the label or drop the icon |
| Keep filters after an error | Send people back to an empty page |
| Put secondary actions in a menu | Line up five equal buttons |
| Pause live updates while rows are selected | Reorder rows while someone reads |

## Iconography

Interface icons are Lucide (ISC). The fourteen state icons are Agata's own; each has a different outline, so they can be told apart in one color. No emoji.

There is no Agata logo yet. Set the name in Archivo 700 until there is one.

## Contrast

WCAG 2.1 ratios, computed from the token values. Each cell is the lowest ratio among the pairs of that row; the pair is named below it. All 30 rows pass in both modes.

| Use | Needs | Light | Dark |
| --- | --- | --- | --- |
| Primary text | 4.5 | **13.47** `ink` on `sunk` | **10.53** `ink` on `hover` |
| Secondary text | 4.5 | **6.00** `ink-muted` on `sunk` | **5.82** `ink-muted` on `hover` |
| Navigation | 4.5 | **12.13** `on-nav` on `nav` | **15.01** `on-nav` on `nav` |
| Primary button | 4.5 | **8.06** `on-action` on `action` | **7.45** `on-action` on `action-pressed` |
| Links | 4.5 | **6.91** `action` on `ground` | **7.74** `action` on `raised` |
| Selected row | 4.5 | **12.70** `on-selection` on `selection` | **10.12** `on-selection` on `selection` |
| State on a selected row | 4.5 | **5.19** `state-incident` on `selection` | **5.63** `state-incident` on `selection` |
| Gray states on a selected row | 4.5 | **4.80** `state-canceled` on `selection` | **4.63** `state-canceled` on `selection` |
| Destructive button | 4.5 | **6.81** `on-danger` on `danger` | **7.09** `on-danger` on `danger-pressed` |
| Field error text | 4.5 | **5.84** `danger` on `ground` | **7.31** `danger` on `raised` |
| Active (state-active) | 4.5 | **5.61** `state-active` on `state-active-soft` | **6.63** `state-active` on `hover` |
| Suspended (state-suspended) | 4.5 | **5.78** `state-suspended` on `state-suspended-soft` | **7.33** `state-suspended` on `hover` |
| Completed (state-completed) | 4.5 | **6.58** `state-completed` on `sunk` | **6.93** `state-completed` on `hover` |
| Canceled (state-canceled) | 4.5 | **5.09** `state-canceled` on `sunk` | **5.33** `state-canceled` on `hover` |
| Incident (state-incident) | 4.5 | **5.37** `state-incident` on `state-incident-soft` | **6.49** `state-incident` on `hover` |
| Waiting (job-waiting) | 4.5 | **5.09** `job-waiting` on `sunk` | **5.33** `job-waiting` on `hover` |
| Running (job-running) | 4.5 | **5.61** `job-running` on `job-running-soft` | **6.63** `job-running` on `hover` |
| Retrying (job-retrying) | 4.5 | **5.78** `job-retrying` on `job-retrying-soft` | **7.33** `job-retrying` on `hover` |
| Failed (job-failed) | 4.5 | **5.37** `job-failed` on `job-failed-soft` | **6.49** `job-failed` on `hover` |
| Unassigned (task-unassigned) | 4.5 | **5.09** `task-unassigned` on `sunk` | **5.33** `task-unassigned` on `hover` |
| Assigned to me (task-mine) | 4.5 | **5.61** `task-mine` on `task-mine-soft` | **6.63** `task-mine` on `hover` |
| Assigned to others (task-others) | 4.5 | **6.58** `task-others` on `sunk` | **6.93** `task-others` on `hover` |
| Due soon (task-due-soon) | 4.5 | **5.78** `task-due-soon` on `task-due-soon-soft` | **7.33** `task-due-soon` on `hover` |
| Overdue (task-overdue) | 4.5 | **5.37** `task-overdue` on `task-overdue-soft` | **6.49** `task-overdue` on `hover` |
| Heatmap 1 to 3, value text | 4.5 | **7.25** `on-heat-low` on `heat-3` | **6.04** `on-heat-low` on `heat-3` |
| Heatmap 4 and 5, value text | 4.5 | **4.98** `on-heat-high` on `heat-4` | **7.65** `on-heat-high` on `heat-4` |
| Control border | 3 | **3.40** `line-strong` on `ground` | **3.69** `line-strong` on `raised` |
| Focus ring | 3 | **6.14** `focus` on `selection` | **5.97** `focus` on `selection` |
| Diagram outline | 3 | **8.50** `diagram-stroke` on `sunk` | **7.81** `diagram-stroke` on `diagram-fill` |
| Diagram outline, not reached | 3 | **3.21** `diagram-idle` on `sunk` | **3.69** `diagram-idle` on `diagram-fill` |

Exempt or below 3:1 on purpose:

- `line` separates rows and regions. It carries no meaning.
- `ink-disabled` marks disabled controls, which WCAG exempts.
- Neighboring heatmap steps differ by 1.3 to 2.5. That is why the value is always printed on the shape.

## Implementation

### Files

| File | Use |
| --- | --- |
| `web/src/index.css` | Tokens, Tailwind v4 theme, shadcn/ui names, base styles |
| `web/src/styles/diagram-theme.css` | Theme for bpmn-js, dmn-js and form-js. Import it after their stylesheets, next to the first viewer |
| `web/src/components/state-icons.tsx` | The fourteen state icons as one React component |
| `web/src/components/ui.tsx` | Button, state badge, page title, region, error, dialog and texts from models |
| `web/src/components/list.tsx` | List with one tab stop, J and K, and "Load more" |
| `web/src/components/variables.tsx` | Variables as a table and as form fields |
| `web/src/components/diagram.tsx` | The BPMN diagram with marks, legend and zoom. `web/src/lib/viewer.ts` has bpmn-js in a chunk of its own |
| `web/src/components/use-retry.tsx` | "Try again" for a job or an external task |
| `web/src/fonts/` | Archivo and Spline Sans Mono, Latin subset |
| `web/public/licenses/` | Font licenses, shipped with the built UI |

### Theme and density

- Set `data-theme="light"` or `"dark"` on `<html>`. Without it, light applies. `web/src/lib/theme.ts` follows `prefers-color-scheme`; a manual choice does not exist yet.
- Set `data-density` on the area's root element.
- `text-state-incident`, `bg-surface`, `border-line-strong`, `h-row`, `h-control`, `text-body` and `shadow-popover` work as Tailwind classes.
- Tailwind's default colors are switched off. `bg-red-500` produces nothing, so only tokens can be used.

### Patterns

- **Texts from models and users** go through `Plain`, or `Short` on one line. Both isolate the direction of the text and never make HTML or a link of it. A shortened text is whole in the tooltip and on the page of its object.
- **Lists** do not refresh by themselves. They have "Refresh" and "Load more", and their filters are in the URL.
- **Errors** go through `Problem`. The sentences for the codes of the API are in `web/src/lib/problems.ts`; a test checks that every code of `docs/api.md` has one.
- **A state that the UI does not know** shows its name without an icon.
- **Values** never go through a JavaScript number, because it loses digits (`web/src/lib/exact-json.ts`).
- **Focus:** a dialog gives it back to its button. If that button is gone, the heading of the page gets it.

### shadcn/ui

- Native elements come first: `<dialog>`, `<select>` and `<details>` need no script of their own. Add a component of shadcn/ui when a native element is not enough, such as for menus.
- The usual names are mapped: `primary` is `action`, `muted` is `sunk`, `border` is `line`, `input` is `line-strong`, `ring` is `focus`, `accent` is `hover`.
- After adding a component: replace `bg-black/50` with `bg-scrim`, `h-9` with `h-control`, `shadow-md` with `shadow-popover`, `shadow-lg` with `shadow-dialog`, and replace the soft ring (`ring-ring/50`) with the solid outline from the base styles.

### Diagrams

```ts
// Only in web/src/lib/viewer.ts. Pages use <Diagram>.
import NavigatedViewer from 'bpmn-js/lib/NavigatedViewer'
import OutlineModule from 'bpmn-js/lib/features/outline'

const viewer = new NavigatedViewer({
  container,
  modules, // without DrilldownModule: it builds HTML and links from the model
  additionalModules: [OutlineModule], // needed for the selection ring
  textRenderer: { defaultStyle: { fontFamily: 'Archivo', fontSize: 12 }, externalStyle: { fontSize: 12 } },
  bpmnRenderer: {
    defaultFillColor: 'var(--diagram-fill)',
    defaultStrokeColor: 'var(--diagram-stroke)',
    defaultLabelColor: 'var(--ink)',
  },
})
await document.fonts.load('12px Archivo') // before importXML, so labels wrap correctly
```

- Diagrams follow the theme without a new import, because shapes read CSS variables.
- Colors stored in a BPMN file (`bioc:` and `color:` attributes) win over the defaults. Operate removes them before it draws (`clean` in `web/src/lib/diagram.ts`), refuses coordinates that no screen can show, and cuts long names.
- Overlays get an empty DOM node, which React fills. Never give them a string with HTML.
- What the diagram shows is also in a list, for the keyboard, screen readers and models without a diagram.
- The wheel scrolls the page, not the diagram. Zoom has buttons.
- An element whose state is not loaded has a neutral mark, "Unknown". It never looks as if it only waited. If the diagram lacks elements of the process, a sentence says how many.

### Licenses

| Asset | License |
| --- | --- |
| Archivo, Spline Sans Mono | SIL Open Font License 1.1 |
| Lucide | ISC |
| bpmn-js, dmn-js, form-js | bpmn.io license: MIT terms plus the visible logo |
| State icons, tokens, styles | Made for Agata, AGPL-3.0-only |

Nothing loads from a CDN at runtime.

## Assumptions and open questions

### Assumptions

- English is the source language. German is checked on sample labels, the phone screens and with labels stretched by 40%.
- Operate, Decisions and Admin open in compact density, Tasks in comfortable.
- "Due soon" means within 24 hours.
- Dates in English use ISO order, because operators compare them with logs.
- The state of a job and its number of retries are available through the API.
- Decisions and Admin use the same components. They have no reference screen yet.
- The components exist as designs (markup and styles) only. The React components are built with shadcn/ui, screen by screen.

### Open questions

1. Is there a logo planned? The current favicon is the default from the Vite template and should be replaced.
2. Should people be able to undo a bulk suspend from the toast?
3. Can incidents be assigned to a person? That would add a column and a filter to the incident inbox.
4. How long do live updates pause while rows are selected: until the selection is cleared, or for a set time?
5. Above which count is typing the number required? This system uses more than 10.
6. Should tenants get their own accent color? This system says no, because color carries meaning.
