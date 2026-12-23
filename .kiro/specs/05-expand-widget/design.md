# Design: 05 Expand a dashboard widget

Frontend only: `static/dashboard.js` and `static/style.css`. No new endpoint,
no new widget field, no change to `static/dashboard.html`.

The card is expanded **in place**: it gets a CSS class that makes it
`position: fixed`. It is not cloned and not moved in the DOM. Element ids, the
Chart.js instance, event listeners and unsaved settings inputs therefore all
survive (R1.5, R3.1, R3.2). No ancestor of `.widget` has a `transform`,
`filter` or `contain`, so `position: fixed` is relative to the window. Do not
add one.

## Expanding (R1, R3.5)

State in `static/dashboard.js`, next to `widgetCharts`:
`let expandedWidgetId = null;`

`buildWidgetCardHtml` adds this as the first button in `.widget-actions`:

```html
<button class="expand-btn" aria-expanded="false" title="Expand widget"
        onclick="toggleWidgetExpanded('${widget.id}')">⤢ Expand</button>
```

`toggleWidgetExpanded(id)` calls `collapseWidget()` if `expandedWidgetId === id`,
else `expandWidget(id)`.

`expandWidget(id)`:

1. If a widget is expanded, call `collapseWidget()` first. If the card is not
   in the page, return.
2. Insert a placeholder right before the card, so the grid behind does not
   reflow and the scroll position holds: a `div.widget-expanded-placeholder`
   with inline `gridColumn = getComputedStyle(card).gridColumn` and
   `height = card.offsetHeight + 'px'`. It must not have the class `widget`,
   because `updateWidgetOrder` collects `.widget` elements.
3. Add class `widget-expanded` to the card, with `role="dialog"`,
   `aria-modal="true"` and `aria-label` set to the widget title's text.
4. Append `div.widget-expanded-backdrop` to `document.body`; its click handler
   is `collapseWidget`. Add class `has-expanded-widget` to `document.body`.
5. Set the `inert` attribute on `.nav`, `.dashboard-header` and every other
   `.dashboard-grid .widget`. Never set it on an ancestor of the card, nor on
   the backdrop, toasts or dialogs.
6. Button: text `✕ Close`, `aria-expanded="true"`, title `Close (Esc)`.
7. Set `expandedWidgetId = id`, add the `keydown` listener (below) to
   `document`, then call `fitWidgetChart(id)`.

`fitWidgetChart(id)` calls `widgetCharts[id]?.resize()`. All dashboard charts
already use `responsive: true` and `maintainAspectRatio: false`. A widget that
is still loading has no chart yet; its chart is created at the container's
size, so nothing else is needed.

CSS, in `static/style.css` after the `.widget-info` rules. Use existing
variables for every colour:

- `.widget.widget-expanded`: `position: fixed; inset: var(--space-6);
  z-index: 95; box-shadow: var(--shadow-hover)`.
- `.widget-expanded-backdrop`: `position: fixed; inset: 0; z-index: 90;
  background: rgba(0, 0, 0, 0.4)`, the same as `.modal-overlay`.
- These layers sit above `.nav` (50) and below `#sankey-tooltip` (100),
  `.modal-overlay` (1000) and `.toast-container` (2000), which must all show
  over the expanded card.
- `body.has-expanded-widget`: `overflow: hidden`.
- `.widget-expanded .widget-body`: `display: flex; flex-direction: column;
  min-height: 0; overflow-y: auto`.
- `.widget-expanded .widget-chart`: `flex: 1 1 0; height: auto !important;
  min-height: 240px !important`. `!important` is needed to beat the inline
  `height` and `min-height`. The inline values are left alone, so removing the
  class restores the normal size exactly (R2.3, R4.1).
- `.widget-expanded .widget-settings`: `max-height: 40vh; overflow-y: auto`,
  so the open panel does not push the chart out of the card.
- `.widget-expanded .widget-chart-resize-handle`: `display: none`.
- `.widget-header`: add `flex-wrap: wrap`, so four buttons fit a narrow card.
- In the existing `@media (max-width: 600px)` block:
  `.widget.widget-expanded { inset: 0; border-radius: 0; }`.

## Closing (R2)

`collapseWidget()` returns at once if `expandedWidgetId` is null. Otherwise it
undoes every step above: removes the listener, the backdrop, the placeholder,
the body class, the card's class and dialog attributes, and `inert` from the
elements it was set on; restores the button; sets `expandedWidgetId = null`;
calls `fitWidgetChart(id)`; and focuses the Expand button with
`focus({ preventScroll: true })`. It must not throw when the card or the chart
is already gone.

The `keydown` listener, `onExpandedWidgetKeydown(e)`, ignores every key but
Escape, and ignores Escape when:

- `e.defaultPrevented` is true: `OxiUI`'s dialog handler already used it, or
- a `.modal-overlay` whose `style.display` is not `none` is in the page: the
  dialog is open and its handler has not run yet.

Both checks are needed. `OxiUI` adds its handler to `document` when the first
dialog opens, so it can run before or after this one. Otherwise the listener
calls `e.preventDefault()` and `collapseWidget()`.

## Working while expanded (R3)

- `refreshWidget` and `updateWidgetDateRange` need no change: they re-render
  into the same card.
- `renderDashboard` calls `collapseWidget()` as its first statement, before its
  first `await`. This covers delete, dashboard switching, Back and saved
  exclusions.
- Reordering: add `filter: '.widget-expanded', preventOnFilter: false` to both
  `Sortable.create` calls (in `renderDashboard` and in the lock toggle).
- Chart height: in the interact.js wiring in `renderDashboard`, change
  `edges.bottom` from `true` to `'.widget-chart-resize-handle'` (hidden while
  expanded), and make both the `move` listener and `onend` return at once when
  `expandedWidgetId === widget.id`. The guard in `onend` is what keeps an
  expanded height from being saved.

## Nothing saved (R4)

`expandedWidgetId` is only in memory. Do not write it to `localStorage`, the
address or the widget. Do not touch `widgetsCache`.

## Sankey (R5)

A Sankey is an SVG drawn at a given height, so it must be drawn again when its
space changes. `renderSankeyWidget` passes `widget.chart_height || 300`.

- Add `sankeyWidgetHeight(widget)`: when `expandedWidgetId === widget.id`, the
  `clientHeight` of the card's `.widget-chart` if above 0; in every other case
  `widget.chart_height || 300`. `renderSankeyWidget` uses it, and calls it when
  it draws, after the response arrives, because the widget can be expanded or
  closed while the request runs.
- Add `redrawSankeyWidget(id)`: if `widgetSankeyData[id]` exists, the widget in
  `widgetsCache` has type `sankey`, `#<id>-sankey` is in the page, and
  `OxiSankey` is defined, empty `#<id>-sankey` and call `OxiSankey.render` on it
  with the stored data, the `#sankey-tooltip` element and
  `sankeyWidgetHeight(widget)`; otherwise do nothing. Empty the container before
  measuring, so the old SVG cannot hold the height up. No request is made.
- `fitWidgetChart(id)` also calls `redrawSankeyWidget(id)`.
- `toggleWidgetSettings(id)` calls `fitWidgetChart(id)` at its end when `id` is
  the expanded widget. `updateWidgetDateRange` needs nothing: it closes the
  panel before it renders.
- `expandWidget` adds a window `resize` listener that calls
  `fitWidgetChart(expandedWidgetId)`; `collapseWidget` removes it.

## Sankey theme colours (R6)

`OxiSankey.render` reads the theme colours when it draws. In
`updateWidgetChartsTheme`, replace the loop that calls the missing
`renderSankeyChart` with
`Object.keys(widgetSankeyData).forEach(redrawSankeyWidget)`. Data left over from
another dashboard is skipped by the checks in `redrawSankeyWidget`. The Chart.js
part of the function does not change.

## Service worker

`static/sw.js` serves `/static/*` cache-first, so a browser that has the old
`dashboard.js` keeps it until `CACHE_NAME` changes. Each task raises the number
in `CACHE_NAME` by one. Leave the `summary-utils.js?v=` entry alone.

## Tests

Vitest with jsdom, in new files under `static/`. Follow
`static/dashboard-widget-resize.test.js`: evaluate the real scripts, stub
`Chart`, `fetch` and `interact`, and drive `renderDashboard`.
`static/sankey-widget-height.test.js` has a fake `d3` to copy.

- jsdom does no layout: `clientHeight` and `offsetHeight` are 0. Set them with
  `Object.defineProperty` on the element where a test needs a value.
- Test CSS rules by reading `static/style.css` as text.
- After each test, close the expanded widget and restore patched globals, so
  the tests pass in any order.

Size and appearance cannot be tested in jsdom. The CSS rules above are the
contract; QA checks them in the diff.
