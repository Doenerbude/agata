# Reference screens of the design system

The look of [ADR-0072](../adr/0072-agate-floating-cards-and-sidebar.md), as a model for the React UI. The rules are in [04-design-system.md](../04-design-system.md). Open the HTML files in a browser from a checkout; they load nothing from the network.

| Screen | File | What works in it |
| --- | --- | --- |
| Definition | [definition-overview.html](screens/definition-overview.html) | Filter by a click on an activity, preview of a row |
| Instance | [instance-detail.html](screens/instance-detail.html) | History, filters, retry, search, sidebar |
| Incidents | [incident-inbox.html](screens/incident-inbox.html) | Choosing a reason |
| Tasks | [task-inbox.html](screens/task-inbox.html) | Nothing, layout only |
| Tasks on a phone | [task-inbox-phone.html](screens/task-inbox-phone.html) | Nothing, layout only |

Each file shows light and dark. The data is invented.

## Files for `web/`

| File | Replaces |
| --- | --- |
| [index.css](index.css) | `web/src/index.css` |
| [diagram-theme.css](diagram-theme.css) | `web/src/styles/diagram-theme.css` |
| [screens/screens.css](screens/screens.css) | Nothing. It holds the component styles of the screens, to look up values |

The change that puts the look into `web/` moves the first two files there and deletes them here.

## Definition

![Definition with diagram, instances and preview](screens/definition-overview.png)

## Instance

![Instance with an incident](screens/instance-detail.png)

## Incidents

![Incidents grouped by reason](screens/incident-inbox.png)

## Tasks

![Task list with an open form](screens/task-inbox.png)

![Task list and form on a phone](screens/task-inbox-phone.png)

The diagrams and forms were drawn with bpmn-js and form-js. Their logo stays, as the bpmn.io license requires.
