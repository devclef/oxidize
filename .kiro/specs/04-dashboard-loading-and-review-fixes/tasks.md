# Tasks: 04 Dashboard loading and review fixes

Each task is one GitHub issue, worked by one agent, and leaves `main` passing
`CI OK` and `policy`.

## Rules for every task

- `bash scripts/check.sh` passes (the Task Runner runs it after every step).
- Change only the files in the task's Scope.
- Every new test fails on the code before your change and passes after it.
  Say in the PR description how you checked.
- Read `requirements.md` and `design.md` in this folder first.

- [x] 1. Load dashboard widgets four at a time with a spinner
  - Agent: `frontend-dev` · Depends on: none
  - Scope: `static/dashboard.js`, `static/style.css`, one new test file under `static/`
  - Acceptance:
    - `renderDashboard` and `refreshWidgetsUsingDashboardRange` render widgets through one helper that runs at most 4 `renderWidgetChart` calls at a time.
    - Test: with 6 widgets whose data requests never resolve, exactly 4 requests have started; when one resolves, a fifth starts.
    - Test: when one widget's render rejects, the other widgets still render.
    - `wireWidgetSettings` runs for every widget before any chart request resolves.
    - Each `.widget-chart` shows `OxiUI.spinnerHtml` until its render ends (success or error) and has a `min-height` equal to the widget's `chart_height` from the start.
  - _Requirements: R1.1, R1.2, R1.3, R1.4_

- [x] 2. Load CDN scripts by an exact version that exists
  - Agent: `frontend-dev` · Depends on: none
  - Scope: `static/dashboard.html`, `static/index.html`, one new test file under `static/`
  - Acceptance:
    - `static/dashboard.html` loads `interactjs@1.10.29/dist/interact.min.js`.
    - `d3@7` becomes `d3@7.9.2` in both files.
    - Test: every `cdn.jsdelivr.net` script URL in every `static/*.html` file names an exact `x.y.z` version, and no file refers to `interactjs@1.19.0`.
  - _Requirements: R2.1, R2.2_

- [x] 3. Average cost over N complete months
  - Agent: `backend-dev` · Depends on: none
  - Scope: `src/client/mod.rs`, `docs/src/06-avg-cost.md`, one new test file under `tests/`
  - Acceptance:
    - In `LastNMonths` mode with N = 6 the range sent to Firefly ends on the last day of the previous month and starts on the first day of the month 6 months before the current one.
    - Each budget in the response has exactly N `monthly_data` points, `months_count == N` and `average_cost == total_spend / N`; a month without spend is a point with amount 0.
    - Test: a budget with spend in only one of the 6 months has `average_cost` equal to one sixth of that spend.
    - Test: a requested budget with no spend at all is in the response with all zeros.
    - `PreviousYearSameMonth` results are unchanged.
    - `docs/src/06-avg-cost.md` says that the current month is not included.
  - _Requirements: R3.1, R3.2, R3.3_

- [x] 4. Valid, consistent colours on Budget Comparison
  - Agent: `frontend-dev` · Depends on: none
  - Scope: `static/budget-comparison.html`, one new test file under `static/`
  - Acceptance:
    - No dataset colour is built by appending an alpha pair to a value that already has one; every hex colour handed to Chart.js has 6 or 8 hex digits.
    - Test: for 3 selected budgets, every `backgroundColor` and `borderColor` of both charts' datasets matches `^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$` (or is not a hex string).
    - Test: a budget's current-year dataset has the same base colour in the monthly chart and in the cumulative chart.
  - _Requirements: R4.1, R4.2_

- [x] 5. Dates on the Net Worth x-axis
  - Agent: `frontend-dev` · Depends on: 1
  - Scope: `static/app.js`, `static/dashboard.js`, one new test file under `static/`
  - Acceptance:
    - The x tick callback of the Net Worth chart formats the tick's label, not its index, in the Widget Builder and on the dashboard.
    - Test: for entries keyed `2026-10-31`, `2026-11-30` and `2026-12-19`, the tick text for index 1 contains `2026` and does not contain `1970`.
  - _Requirements: R5.1_

- [x] 6. Keep the Sankey widget inside its card
  - Agent: `frontend-dev` · Depends on: 5
  - Scope: `static/dashboard.js`, `static/sankey-chart.js`, `static/style.css`, one new test file under `static/`
  - Acceptance:
    - A sankey widget's svg is laid out in, and has, a height equal to the widget's `chart_height`; its container has that height and hides overflow.
    - Test: rendering a sankey widget with `chart_height` 300 and 20 nodes produces an svg whose height is 300.
    - The Widget Builder's sankey preview still renders.
  - _Requirements: R6.1_

- [x] 7. Dashboard and settings fit a 390 px screen
  - Agent: `frontend-dev` · Depends on: 6
  - Scope: `static/style.css`, `static/dashboard.html`, `static/settings.html`, one new test file under `static/`
  - Acceptance:
    - Under a `max-width: 600px` media query, `.dashboard-header-right` and `.dashboard-date-range` wrap, the date inputs can shrink, and `.setting-checks` wraps.
    - Test: `static/style.css` contains those rules inside a `max-width: 600px` media query.
    - Nothing changes at widths above 600 px.
  - _Requirements: R7.1_

- [x] 8. Give each dashboard an address
  - Agent: `frontend-dev` · Depends on: 6
  - Scope: `static/dashboard.js`, `docs/src/03-dashboard.md`, one new test file under `static/`
  - Acceptance:
    - Test: with `?d=<id>` in the address, `loadDashboards` selects that dashboard even when `localStorage` names another; an unknown id falls back to the stored or first dashboard.
    - Test: `switchDashboard(id)` calls `history.pushState` with an address containing `d=<id>` and updates the nav button's text to the new dashboard's name.
    - Test: a `popstate` event with another id in the address switches to it without calling `pushState`.
  - _Requirements: R8.1, R8.2_

- [x] 9. Remember selections on Budget Comparison and Avg Cost
  - Agent: `frontend-dev` · Depends on: 4
  - Scope: `static/budget-comparison.html`, `static/avg-cost.html`, one new test file under `static/`
  - Acceptance:
    - Each page saves its selection to one `localStorage` key when it changes (Budget Comparison: budget names; Avg Cost: budget names, account ids, mode, months).
    - Test: with a saved selection, loading the page ticks those budgets and requests its report without a click; saved names that no longer exist are ignored.
    - Test: with nothing saved the page behaves as today.
    - Budget checkboxes on both pages are listed in name order.
  - _Requirements: R9.1, R9.3_

- [x] 10. Remember panel choices on the Labels page
  - Agent: `frontend-dev` · Depends on: none
  - Scope: `static/labels.html`, one new test file under `static/`
  - Acceptance:
    - The budget, label, period and checkbox choices of the Unlabeled spend, Budget composition, Spend trend and Transactions panels are saved to one `localStorage` key when they change.
    - Test: with saved choices, loading the page selects them and loads the Budget composition and Transactions panels without a click; a saved label id or budget that no longer exists is ignored.
  - _Requirements: R9.2_

- [x] 11. Show a page when a feature is switched off
  - Agent: `backend-dev` · Depends on: none
  - Scope: `src/handlers/mod.rs`, `src/handlers/budget_comparison.rs`, `src/handlers/avg_cost.rs`, `src/handlers/summary.rs`, `src/handlers/reimbursement.rs`, `src/handlers/label.rs`, one new test file under `tests/`
  - Acceptance:
    - Test: with `monthly_summary_enabled` off, `GET /summary` returns status 404, `content-type: text/html`, and a body containing `href="/settings"` and the feature's name.
    - The same holds for `/budget-comparison`, `/avg-cost`, `/reimbursements` and `/labels` when their feature is off.
    - Test: `GET /api/summary/month` with the feature off still returns 404 with a JSON body.
    - The feature name is HTML-escaped in the page.
  - _Requirements: R11.1_

- [ ] 12. Format balances and dates in the Widget Builder
  - Agent: `frontend-dev` · Depends on: 5
  - Scope: `static/app.js`, one new test file under `static/`
  - Acceptance:
    - Test: an account with balance `"34250.5"` and currency `kr` renders its balance with grouped thousands and two decimals through `OxiUI.formatCurrency`; a negative balance keeps the `negative` class.
    - Test: a balance chart x label of `2026-11-19T00:00:00+01:00` is shown as a short date that does not contain `T00:00`.
    - Test: the account counter reads `1 account` for one account and `2 accounts` for two.
  - _Requirements: R12.1, R12.2, R12.3_

- [ ] 13. Stop logging data to the browser console
  - Agent: `frontend-dev` · Depends on: 8, 12
  - Scope: `static/app.js`, `static/dashboard.js`, one new test file under `static/`
  - Acceptance:
    - Test: neither `static/app.js` nor `static/dashboard.js` contains `console.log(` or `console.debug(`.
    - `console.warn` and `console.error` calls are unchanged.
    - No behaviour changes: every existing test passes.
  - _Requirements: R10.1_
