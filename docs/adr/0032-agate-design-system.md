# ADR-0032: Agate as the design system of the web UI

- **Status:** Accepted
- **Amended by:** ADR-0072
- **Date:** 2026-12-21
- **Source:** User decision, 2026-12-21 ("Build Agate"); UI-1 to UI-5, UI-10, UI-11

## Context

ADR-0008 fixes the frontend stack but not how the UI looks. Operators work for hours in dense tables and diagrams, task workers also on a phone. The UI needs light and dark themes, English and German, and WCAG 2.1 AA (UI-10). It must not resemble Camunda, Operaton or bpmn.io, and it must run without internet access.

## Decision

Agata uses the design system "Agate", described in [docs/04-design-system.md](../04-design-system.md).

- Three token layers in `web/src/index.css`: raw palette, semantic tokens, Tailwind and shadcn/ui names. Components use semantic tokens only. Tailwind's default colors are switched off, so `bg-red-500` produces nothing.
- The theme is set by `data-theme` and the density by `data-density`.
- A state is always shown with color, icon and label. Completed is neutral, not green.
- The fonts are Archivo and Spline Sans Mono (SIL OFL 1.1), bundled with the UI. Nothing loads from a CDN.
- bpmn-js, dmn-js and form-js get one shared theme. BPMN and DMN keep their standard shapes, and the bpmn.io logo stays visible, as its license requires.

## Consequences

- Both themes come from one set of names, and contrast is checked per token pair rather than per screen.
- Copied shadcn/ui code and Tailwind snippets need their colors replaced; a class with a default color fails silently.
- The bundled fonts are the Latin subset. Characters outside it, such as "ń", fall back to the system font.
- To do: a manual theme switch, the shadcn/ui components, a logo and favicon. Open questions are listed in the design system document.

## Alternatives considered

- **Signal Box** and **Timetable**, two other visual directions worked out as sample screens: not chosen by the owner.
- **shadcn/ui defaults:** no state language, no diagram theme, no density for operators.
- **System fonts:** nothing to ship, but widths and figures differ per platform, which shifts dense tables and diagram labels.
