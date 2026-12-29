# Agata: design system "Agate"

Decisions: [ADR-0032](adr/0032-agate-design-system.md) and, for the current look, [ADR-0072](adr/0072-agate-floating-cards-and-sidebar.md). Covers UI-1 to UI-5, UI-10 and UI-11.

The reference screens are in [docs/design](design/README.md).

Agata is an open-source BPMN 2.0 and DMN workflow engine. Its interface is a working tool: calm, modern and precise. The diagram is the workspace, and everything else floats beside it.

The name of the style is also its idea. **Agate** is the small type newspapers use for tables, and a mineral known by its bands. So Agata has very legible small type and one recurring shape, the **band**, which shows the mix of states behind a count.

## Principles

- **Start with what needs attention.** Problems come first, in plain words. What runs normally stays quiet.
- **One obvious next step.** Each object has at most one primary button. The rest is a quiet button or a menu.
- **Data first.** The interface is neutral. Whatever is colored is either a state, a selection or an action.
- **Say what is wrong and how to fix it.** Every incident, error and empty list ends with a next step.
- **Never surprise.** Actions name their object and count. Rows do not move under the pointer.
- **Same state, same look.** A state looks the same in a table, a badge, a timeline and a diagram.

## Color

- Use semantic tokens in components. The raw palette (`mist-*`, `moss-*` and so on) exists only to define them.
- `ground` is the page and the diagram canvas. `surface` is for cards, `sunk` for secondary buttons, notes and code inside a card, `raised` for menus and dialogs.
- `ink` and `ink-muted` are the only text colors for content.
- `action` means "you can do this": one primary button per region, links, checked controls. `selection` means "you picked this".
- `danger` is for destructive buttons and field errors. `state-incident` is for incidents. They share a red but not a meaning.
- Completed is neutral, not green. Finished work needs no attention, and no pair of states relies on telling red from green.
- Dark mode has its own values: states become lighter and lose saturation, and layers separate by lightness and a thin ring, not by shadow alone.

## Typography

- `Archivo` for everything, `Spline Sans Mono` for IDs, expressions, JSON and stack traces. Both use the SIL Open Font License and cover English and German.
- `body` (14 px) is the default. `reading` (15 px) is for forms and tasks. Nothing is smaller than 12 px.
- Figures are tabular in tables, counts and times. Right-align durations and amounts.
- Archivo has a width axis. In tight places, set long labels with `condensed` (88%) before you truncate them.
- Use sentence case. No capitals for emphasis.

## Space, shape and depth

- Spacing follows `space-1` to `space-8`. Page and panel padding is `space-4`.
- `radius-sm` (5 px) is for tags and checkboxes, `radius-md` (8 px) for controls and list rows, `radius-lg` (12 px) for cards, menus and dialogs. Filters, tabs and badges are pills.
- Use space instead of lines. A `line` border only separates groups inside a card, never the regions of a page.
- Cards lie on `ground` with `shadow-card`, 16 px apart. Never put a card inside a card. A list that belongs to the open card lies directly on `ground`.
- `shadow-popover` and `shadow-dialog` are for layers above the page.

## Page layout

- The sidebar is an 80 px rail with icon and label. Expanded, it is 232 px wide and adds counts and saved views. There is no top bar.
- Search is the first entry and opens with Ctrl K. It finds instances, definitions, tasks and actions. *(Not built yet, like saved views and counts: the API lacks them.)*
- Operate pages have the diagram or the list on the left and one details card (392 px) on the right. The details card always answers: what happened, why, what next.
- Selecting a row shows a preview in the details card. The full page is one more click.
- From 1280 px on, the first row is shown until somebody chooses another one. A preview reads one object, never one for each row.
- Below 1280 px the details card opens over the list as a modal dialog, but only when somebody chooses a row or opens a form. It takes the focus, and closes with Escape or a press beside it. On the page of an instance it is part of the page, above the diagram.
- On a phone (below 768 px), the sidebar becomes a bottom bar, and an instance, a process and a task open as pages of their own instead of a preview. A problem and the form "Deploy models" have no page, so they open as the card over the list. The form "Start instance" takes the place of the page, so that it does not cover the logo. Tasks have separate pages below 1024 px, because a form needs the room.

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

- Only states that need a person are filled: incident, failed and overdue. All others are a colored icon with a neutral label, so problems stand out.
- A state is always color, icon and label. In a diagram the label is in the tooltip and the legend, and the count stands beside the icon.
- If an object has several states, show the most urgent one first: incident before suspended before active, overdue before assignee.

## Diagrams

- BPMN and DMN keep their standard shapes, line styles and icons. Agata changes only color, weight and markers.
- Completed path: 2.5 px line and a quiet check. Active: blue outline and a token. Not reached: thin grey line. Incident: red outline and a triangle. Selection: an outer ring in `action` that combines with all of them.
- An instance has one history. Its scrubber moves the diagram, the events and the data to the same moment.
- The heatmap has five steps of one hue, `heat-1` to `heat-5`, from close to the canvas to far from it. It works for all common types of color blindness because only lightness changes.
- The bpmn.io logo stays visible and unchanged. Nothing may cover it. In dark mode it sits on a white plate.

## Dialog, side panel or full page

| Use | When | Example |
| --- | --- | --- |
| Dialog | One decision, at most three fields, nothing to compare | Suspend version, save filter |
| Details card | Look at or change one item while the list stays in view | Instance preview, job details |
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
| Fill a badge only when someone must act | Give every state a colored background |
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
| Primary text | 4.5 | **15.15** `ink` on `hover` | **12.52** `ink` on `hover` |
| Secondary text | 4.5 | **5.66** `ink-muted` on `hover` | **6.17** `ink-muted` on `hover` |
| Navigation | 4.5 | **6.04** `on-nav` on `nav` | **8.09** `on-nav` on `nav` |
| Primary button | 4.5 | **8.06** `on-action` on `action` | **7.45** `on-action` on `action-pressed` |
| Links | 4.5 | **7.49** `action` on `ground` | **8.31** `action` on `raised` |
| Selected row | 4.5 | **14.73** `on-selection` on `selection` | **11.55** `on-selection` on `selection` |
| State on a selected row | 4.5 | **5.77** `state-incident` on `selection` | **6.42** `state-incident` on `selection` |
| Gray states on a selected row | 4.5 | **5.33** `state-canceled` on `selection` | **5.28** `state-canceled` on `selection` |
| Destructive button | 4.5 | **6.81** `on-danger` on `danger` | **7.09** `on-danger` on `danger-pressed` |
| Field error text | 4.5 | **6.33** `danger` on `ground` | **7.84** `danger` on `raised` |
| Active (state-active) | 4.5 | **5.61** `state-active` on `state-active-soft` | **6.94** `state-active` on `state-active-soft` |
| Suspended (state-suspended) | 4.5 | **5.78** `state-suspended` on `state-suspended-soft` | **7.47** `state-suspended` on `state-suspended-soft` |
| Completed (state-completed) | 4.5 | **7.09** `state-completed` on `hover` | **7.87** `state-completed` on `hover` |
| Canceled (state-canceled) | 4.5 | **5.12** `state-canceled` on `state-canceled-soft` | **5.83** `state-canceled` on `hover` |
| Incident (state-incident) | 4.5 | **5.37** `state-incident` on `state-incident-soft` | **6.99** `state-incident` on `state-incident-soft` |
| Waiting (job-waiting) | 4.5 | **5.12** `job-waiting` on `job-waiting-soft` | **5.83** `job-waiting` on `hover` |
| Running (job-running) | 4.5 | **5.61** `job-running` on `job-running-soft` | **6.94** `job-running` on `job-running-soft` |
| Retrying (job-retrying) | 4.5 | **5.78** `job-retrying` on `job-retrying-soft` | **7.47** `job-retrying` on `job-retrying-soft` |
| Failed (job-failed) | 4.5 | **5.37** `job-failed` on `job-failed-soft` | **6.99** `job-failed` on `job-failed-soft` |
| Unassigned (task-unassigned) | 4.5 | **5.12** `task-unassigned` on `task-unassigned-soft` | **5.83** `task-unassigned` on `hover` |
| Assigned to me (task-mine) | 4.5 | **5.61** `task-mine` on `task-mine-soft` | **6.94** `task-mine` on `task-mine-soft` |
| Assigned to others (task-others) | 4.5 | **7.09** `task-others` on `hover` | **7.87** `task-others` on `hover` |
| Due soon (task-due-soon) | 4.5 | **5.78** `task-due-soon` on `task-due-soon-soft` | **7.47** `task-due-soon` on `task-due-soon-soft` |
| Overdue (task-overdue) | 4.5 | **5.37** `task-overdue` on `task-overdue-soft` | **6.99** `task-overdue` on `task-overdue-soft` |
| Heatmap 1 to 3, value text | 4.5 | **7.56** `on-heat-low` on `heat-3` | **6.04** `on-heat-low` on `heat-3` |
| Heatmap 4 and 5, value text | 4.5 | **4.98** `on-heat-high` on `heat-4` | **7.65** `on-heat-high` on `heat-4` |
| Control border | 3 | **3.54** `line-strong` on `ground` | **4.12** `line-strong` on `raised` |
| Focus ring | 3 | **6.82** `focus` on `selection` | **6.81** `focus` on `selection` |
| Diagram outline | 3 | **9.20** `diagram-stroke` on `ground` | **8.70** `diagram-stroke` on `diagram-fill` |
| Diagram outline, not reached | 3 | **3.54** `diagram-idle` on `ground` | **3.82** `diagram-idle` on `diagram-fill` |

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
| `web/src/components/icons.tsx` | The interface icons from Lucide that are in use |
| `web/src/components/shell.tsx` | Sidebar, bottom bar, the pages of Operate and the way back |
| `web/src/components/workspace.tsx` | The page with its details card. `use-selection.ts` has the chosen row |
| `web/src/components/story.tsx` | What the details card says. `web/src/lib/story.ts` has the texts for each state |
| `web/src/components/ui.tsx` | Button, state badge, filter pills, page title, card, error, dialog and texts from models |
| `web/src/components/list.tsx` | List with one tab stop, J and K, and "Load more" |
| `web/src/components/instances.tsx` | The list of instances and the preview of one |
| `web/src/components/variables.tsx` | Variables as a table, as a list in the details card and as form fields |
| `web/src/components/diagram.tsx` | The BPMN diagram with marks, legend and zoom. `web/src/lib/viewer.ts` has bpmn-js in a chunk of its own |
| `web/src/components/use-retry.tsx` | "Try again" for a job or an external task |
| `web/src/fonts/` | Archivo and Spline Sans Mono, Latin subset |
| `web/public/licenses/` | Licenses of the fonts and icons, shipped with the built UI |

### Theme and density

- Set `data-theme="light"` or `"dark"` on `<html>`. Without it, light applies. `web/src/lib/theme.ts` follows `prefers-color-scheme`; a manual choice does not exist yet.
- Comfortable is the default. `data-density="compact"` on `<html>` gives compact rows; there is no setting for it yet.
- `text-state-incident`, `bg-surface`, `border-line-strong`, `h-row`, `h-control`, `text-body`, `shadow-card` and `shadow-popover` work as Tailwind classes.
- Tailwind's default colors are switched off. `bg-red-500` produces nothing, so only tokens can be used.

### Patterns

- **Texts from models and users** go through `Plain`, or `Short` on one line. Both isolate the direction of the text and never make HTML or a link of it. A shortened text is whole in the tooltip and on the page of its object.
- **Rows:** a click, or Enter, chooses a row. The link of the chosen row opens the page of its object.
- **Forms in the details card** ("Start instance", "Deploy models") keep what is typed while a preview takes their place. So does the result of a task while somebody looks at another one, until the task is completed or gone, or the UI is loaded again.
- **Elements** have their name from the model beside a drawn diagram, and the ID as a detail. Elsewhere they have their ID, because the API gives no more.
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
- Every area opens in comfortable density. Compact is a personal setting.
- Saved views, counts in the sidebar, a global search and the history of an instance need an API that does not exist yet.
- The note "The gateway works again" needs a signal that later jobs of the same activity succeeded. Without it, the note is left out.
- "Due soon" means within 24 hours.
- Dates in English use ISO order, because operators compare them with logs.
- The state of a job and its number of retries are available through the API.
- Decisions and Admin use the same components. They have no reference screen yet.

### Open questions

1. Is there a logo planned? The current favicon is the default from the Vite template and should be replaced.
2. Should people be able to undo a bulk suspend from the toast?
3. Can incidents be assigned to a person? That would add a column and a filter to the incident inbox.
4. How long do live updates pause while rows are selected: until the selection is cleared, or for a set time?
5. Above which count is typing the number required? This system uses more than 10.
6. Should tenants get their own accent color? This system says no, because color carries meaning.
7. How is a plain-language title for an incident made: from a text in the model, from the error code, or by the worker?
