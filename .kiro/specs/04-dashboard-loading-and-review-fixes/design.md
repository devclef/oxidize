# Design: 04 Dashboard loading and review fixes

Tasks that touch the same file depend on each other in `tasks.md`, so their
pull requests do not conflict. Keep that order.

## Widget loading (R1)

`renderDashboard` in `static/dashboard.js` builds all cards, then runs
`for (const widget of widgets) { await renderWidgetChart(...) }`, and only then
calls `wireWidgetSettings`. `refreshWidgetsUsingDashboardRange` has the same
kind of loop. Add a small helper `runLimited(items, limit, fn)` (a pool of
`limit` workers over a shared index; each call wrapped in try/catch so one
rejection does not stop the pool) and use it in both places with a limit of 4.
Call `wireWidgetSettings` before starting the pool.

`buildWidgetCardHtml` should put `OxiUI.spinnerHtml('Loading…')` in an overlay
element inside `.widget-chart`, and give `.widget-chart` a `min-height` of the
widget's `chart_height`. `renderWidgetChart` removes the overlay in a
`finally`. Do not replace the canvas: the renderers look it up by id.

The backend half (each widget's request being slow) is spec 03.

## CDN scripts (R2)

`static/dashboard.html` line 164: `interactjs@1.19.0` becomes
`interactjs@1.10.29` (checked on npm: 1.10.29 is the latest and has
`dist/interact.min.js`). `d3@7` in `dashboard.html` and `index.html` becomes
`d3@7.9.2`. `static/dashboard.js` already guards with
`typeof interact !== 'undefined'`, so nothing else changes.

## Average cost (R3)

`get_avg_cost` in `src/client/mod.rs`, `AvgCostMode::LastNMonths` branch: the
start is the first day of the month N months back and the end is today. Change
the end to the last day of the previous month. Build the monthly points from
the N expected months (zero when the data has no entry) instead of from
whatever entries came back, so `monthly_data.len() == N` and
`average_cost == total_spend / N`. Add a zero row for a requested budget name
that has no dataset. `PreviousYearSameMonth` does not change.

## Budget Comparison colours (R4)

`static/budget-comparison.html`: the colour helper near line 102 returns
`{ main, bg: main + 'cc', fill: main + '33' }`. Line 434 uses
`c.fill + '22'`. Add a field for the previous-year fill (`main + '22'`) and
use it. Give each budget its colour from its index in the name-sorted list of
selected budgets, and use that one lookup in both charts.

## Net Worth ticks (R5)

`renderNetWorthChart` in `static/app.js` formats x ticks with
`new Date(value)`, where `value` is the tick index, not the label. Use the
label: `parseChartLabel(this.getLabelForValue(value))`. Check the Net Worth
renderer in `static/dashboard.js` for the same mistake and fix it the same
way.

## Sankey height (R6)

`renderSankeyWidget` in `static/dashboard.js` and `OxiSankey` in
`static/sankey-chart.js`: `.sankey-svg-container svg` has `height: auto`, so
the diagram takes its height from its width. Pass the widget's `chart_height`
as the height to lay out in, set the svg's height to it, and keep the
container at that height with `overflow: hidden`. The badge row sits below the
chart container, so it stops overlapping once the container holds the diagram.

## Phone width (R7)

`static/style.css`: `.dashboard-header-right` and `.dashboard-date-range`
(around lines 1868, 2245 and 2282) need `flex-wrap: wrap` and date inputs that
may shrink (`min-width: 0`) under a `max-width: 600px` media query;
`.setting-checks` (around line 4053) needs to wrap too.

## Dashboard address (R8)

`loadDashboards` picks `localStorage.oxidize_current_dashboard` or the first
dashboard. Read `new URLSearchParams(location.search).get('d')` first; an id
that does not exist falls back as today. `switchDashboard` calls
`history.pushState` with `?d=<id>` and `renderNavDropdown()` (it does not
today, which is why the nav button keeps the old name). A `popstate` listener
switches to the id in the address without pushing again.

## Remembered selections (R9)

Inline scripts in `static/budget-comparison.html`, `static/avg-cost.html` and
`static/labels.html`. One `localStorage` key per page holding a small JSON
object; ignore ids and names that no longer exist. `static/reimbursements.html`
already does this and is the pattern to follow.

## Console output (R10)

Delete the `console.log` and `console.debug` calls in `static/app.js` and
`static/dashboard.js` (37 at the time of writing). Keep `console.warn` and
`console.error`.

## Disabled feature page (R11)

Page handlers return
`HttpResponse::NotFound().json({"message": "... is disabled. Enable it under Settings."})`
(`src/handlers/budget_comparison.rs`, `avg_cost.rs`, `summary.rs`,
`reimbursement.rs`, `label.rs`). Add one helper in `src/handlers/mod.rs`,
`feature_disabled_page(name: &str) -> HttpResponse`, that returns status 404
with a small HTML document: `/static/theme.js`, `/static/style.css`, a heading
"<name> is switched off", one sentence, and a link to `/settings`. Use it in
the page handlers only. Escape `name`.

## Widget Builder formatting (R12)

`static/app.js` near line 243 renders `${account.currency}${account.balance}`.
Use `OxiUI.formatCurrency(parseFloat(account.balance))` with the currency
symbol in front, as the dashboard does. Find where the balance preview chart
builds its x labels and format them with the shared date helper in
`static/date-utils.js`.

## Tests

Vitest with jsdom, files next to the code under `static/`. Existing tests show
the patterns: `static/accounts-collapse.test.js` reads source files with
`readFileSync`; `static/settings.test.js` runs a page's inline script;
`static/dashboard.test.js` loads `dashboard.js`. A stylesheet rule can be
tested by reading `static/style.css` as text. Backend tests go in a new file
under `tests/`.

Every new test must fail on the code before the task's change and pass after
it. Say in the PR description how you checked.
