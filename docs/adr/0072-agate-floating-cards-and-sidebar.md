# ADR-0072: A lighter look for Agate with a sidebar and floating cards

- **Status:** Accepted
- **Date:** 2026-12-27
- **Source:** User decision, 2026-12-27 ("I don't want it to look like Operaton", "I love the new design"); amends ADR-0032; UI-1 to UI-5, UI-10

## Context

The first look of Agate (ADR-0032) had a dark top bar, tables with many lines, 28 px rows and small corners. The owner found it too close to Operaton and wanted a more modern and more intuitive UI that still looks classic and professional.

## Decision

Agate keeps its tokens, state language, fonts and accessibility rules. The look changes:

- A sidebar replaces the top bar: 80 px with icon and label, 232 px when expanded. On a phone it is a bottom bar. Search is its first entry.
- The diagram lies directly on the page. Lists, history and details are cards above it, with 12 px corners and one soft shadow, and without borders.
- Operate pages have one details card on the right that says what happened, why, and what to do next, with at most one primary button.
- An instance has one history. Its scrubber moves diagram, events and data together.
- Only states that need a person (incident, failed, overdue) have a filled badge. All others are a colored icon with a neutral label.
- Text is 14 px and rows are 40 px in every area. Compact (30 px) becomes a personal setting instead of the default in Operate.

The rules are in [docs/04-design-system.md](../04-design-system.md), the reference screens in [docs/design](../design/README.md).

## Consequences

- Fewer rows fit on a screen: 40 px instead of 28 px. Compact brings most of them back.
- The details card needs 392 px, so below 1280 px it opens over the list.
- `web/` still has the first look until the new one is built. The pages, the shell and most class names change; the state icons and the logic in `web/src/lib/` stay.
- Some parts need new API functions first: saved views, counts in the sidebar, global search, the history of an instance and groups of incidents. The UI leaves them out until then.

## Alternatives considered

- **Keep the first look and change only colors:** the top bar and the dense tables cause the resemblance, not the colors.
- **Compact as the default in Operate:** more rows, but it brings back the crowded look.
- **Resizable panels instead of cards:** more flexible, but more lines and controls on every page.
