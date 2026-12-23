# Tasks: 05 Expand a dashboard widget

Each task is one GitHub issue, worked by one agent, and leaves `main` passing
`CI OK` and `policy`.

## Rules for every task

- `bash scripts/check.sh` passes (the Task Runner runs it after every step).
- Change only the files in the task's Scope.
- Every new test fails on the code before your change and passes after it.
  Say in the PR description how you checked.
- Read `requirements.md` and `design.md` in this folder first.

- [x] 1. Expand a dashboard widget and close it with Escape
  - Agent: `frontend-dev` · Depends on: none
  - Scope: `static/dashboard.js`, `static/style.css`, `static/sw.js`, `docs/src/03-dashboard.md`, one new test file `static/dashboard-widget-expand.test.js`
  - Acceptance:
    - Test: every card built by `buildWidgetCardHtml` has one `.expand-btn` reading `⤢ Expand` with `aria-expanded="false"`, for each type in `WIDGET_TYPE_LABELS`.
    - Test: clicking it adds `widget-expanded` to that card, one `.widget-expanded-backdrop` to `document.body` and `has-expanded-widget` to `document.body`; the button reads `✕ Close` with `aria-expanded="true"`; the card is the same DOM node as before; the chart's `resize` was called.
    - Test: an Escape `keydown` on `document`, a click on the button, and a click on the backdrop each close it: no `.widget-expanded`, `.widget-expanded-backdrop`, `.widget-expanded-placeholder`, `has-expanded-widget` or `inert` is left in the page, the card's inline chart `height` and `min-height` are unchanged, the chart's `resize` was called again, and `document.activeElement` is the card's `.expand-btn`.
    - Test: expanding a second widget through `expandWidget` closes the first, and only one backdrop exists.
    - Test: with an `OxiUI.confirm` dialog open over the expanded widget, the first Escape closes the dialog and leaves the widget expanded; the second closes the widget. This holds both when the dialog was first opened before the widget was expanded and when it was first opened after.
    - Test: expanding and closing make no `fetch` call, and a value typed into the open settings panel is still there after both.
    - Test: `renderDashboard` called while a widget is expanded leaves none of the classes or elements listed above, including when the dashboard it loads has no widgets.
    - Test: while a widget is expanded, calling the interact.js `move` and `onend` listeners changes no inline height and sends no `PUT`; after closing they work as before.
    - While a widget is expanded, `.nav`, `.dashboard-header` and every other `.widget` have the `inert` attribute.
    - Both `Sortable.create` calls have `filter: '.widget-expanded'` and `preventOnFilter: false`.
    - `static/style.css` has every rule listed in the design's "Expanding" section, with the same z-index values.
    - The number in `CACHE_NAME` in `static/sw.js` is one higher.
    - `docs/src/03-dashboard.md` lists **Expand** in the "Managing Widgets" table and says that Escape, **Close** or a click outside the widget closes it, and that the saved size does not change.
  - _Requirements: R1.1, R1.2, R1.3, R1.4, R1.5, R2.1, R2.2, R2.3, R2.4, R3.1, R3.2, R3.3, R3.4, R3.5, R4.1, R4.2_

- [x] 2. Fit Sankey widgets to the expanded view
  - Agent: `frontend-dev` · Depends on: 1
  - Scope: `static/dashboard.js`, `static/sw.js`, one new test file `static/sankey-widget-expand.test.js`
  - Acceptance:
    - Test: with `chart_height` 300 and a `.widget-chart` whose `clientHeight` is 700, expanding a sankey widget leaves exactly one svg in its container, with height 700; closing leaves exactly one svg, with height 300. Neither makes a `fetch` call.
    - Test: `refreshWidget` on the expanded widget draws the svg at height 700.
    - Test: a widget expanded while its `/api/sankey/flows` request is still running is drawn at height 700 when the response arrives.
    - Test: with the widget expanded, changing `clientHeight` to 500 and then calling `toggleWidgetSettings`, or dispatching a window `resize` event, draws the svg at height 500.
    - Test: after closing, a window `resize` event does not call `OxiSankey.render`.
    - Every test in `static/sankey-widget-height.test.js` still passes unchanged.
    - The number in `CACHE_NAME` in `static/sw.js` is one higher.
  - _Requirements: R3.1, R5.1, R5.2_

- [x] 3. Redraw Sankey widgets when the theme changes
  - Agent: `frontend-dev` · Depends on: 2
  - Scope: `static/dashboard.js`, `static/sw.js`, one new test file `static/sankey-widget-theme.test.js`
  - Acceptance:
    - Test: with a rendered sankey widget of `chart_height` 300, dispatching a `themeChanged` event on `window` throws nothing, calls `OxiSankey.render` once for that widget, leaves exactly one svg with height 300 in its container, and makes no `fetch` call.
    - Test: when the widget is expanded and its `.widget-chart` has `clientHeight` 700, the same event draws the svg at height 700.
    - Test: an entry in `widgetSankeyData` whose widget is not on the current dashboard is skipped without an error.
    - `renderSankeyChart` no longer appears in `static/dashboard.js`.
    - The number in `CACHE_NAME` in `static/sw.js` is one higher.
  - _Requirements: R6.1_
