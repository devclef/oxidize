# Requirements: 04 Dashboard loading and review fixes

Findings from the review of the owner's live instance on 2026-12-19 (18
widgets, 3 dashboards, 16 budgets, about 190 categories). Each requirement is
something that was seen in the browser, with its cause in the code.

## R1 Dashboards load their widgets together

- R1.1 Widgets on a dashboard load concurrently, at most 4 at a time, not one
  after the other. (The Categories dashboard took about 80 seconds.)
- R1.2 A widget that is waiting or loading shows the shared spinner, not an
  empty card.
- R1.3 A widget card has its final chart height before its data arrives, so the
  page does not jump as widgets finish.
- R1.4 One failing widget does not stop the others, and widget settings are
  usable before the charts have loaded.

## R2 Scripts from the CDN exist and are pinned

- R2.1 `dashboard.html` loads `interactjs@1.19.0`, a version that does not
  exist, so the script is a 404 and widgets cannot be resized by dragging. It
  loads a version that exists.
- R2.2 Every script loaded from `cdn.jsdelivr.net` names an exact version
  (`d3@7` does not).

## R3 Average cost covers the months it says

- R3.1 "Last N months" covers the N complete calendar months before the
  current month. Today it runs from N months back to today, which is N+1
  months with a partial one at the end.
- R3.2 The average is the total divided by N for every budget. A month without
  spend counts as 0. (Today a budget with spend in one month shows its whole
  total as the monthly average.)
- R3.3 Every selected budget gets a row, with zeros when it has no spend.

## R4 Budget Comparison charts are readable

- R4.1 No chart colour is a malformed hex value. Today the previous-year fill
  is built as `c.fill + '22'` where `c.fill` already ends in an alpha pair,
  giving 10 hex digits, which the browser draws black.
- R4.2 One budget has the same colour in the monthly and the cumulative chart.

## R5 Net Worth charts show dates

- R5.1 The x-axis of a Net Worth chart shows the dates of its points, in the
  Widget Builder preview and on the dashboard. Today every tick reads
  "1/1/1970".

## R6 A Sankey widget stays inside its card

- R6.1 The diagram is never taller than the widget's chart area, and the widget
  type badge is not drawn over it.

## R7 Pages fit a phone

- R7.1 At a width of 390 px the dashboard page and the settings page do not
  scroll sideways. (Today the dashboard header's date-range row and the
  settings account-type checkboxes stick out.)

## R8 A dashboard has an address

- R8.1 `/dashboard?d=<id>` opens that dashboard.
- R8.2 Switching dashboards updates the address and the name on the nav button
  at once, and the browser's back button returns to the previous dashboard.

## R9 Report pages remember what was selected

- R9.1 Budget Comparison and Avg Cost restore the last selection (budgets,
  accounts, mode, months) on the next visit and show their report without
  further clicks.
- R9.2 The Labels page restores the last budget, label and period choices of
  its panels.
- R9.3 Budget lists on Budget Comparison and Avg Cost are sorted by name.

## R10 The console holds no financial data

- R10.1 `app.js` and `dashboard.js` do not log to the console with
  `console.log` or `console.debug`. (Today they print balance series and
  account balances.) Warnings and errors stay.

## R11 A disabled feature shows a page

- R11.1 Opening the page of a feature that is switched off in Settings shows an
  HTML page that says so and links to `/settings`, with status 404. Today it
  shows raw JSON. API routes keep their JSON answer.

## R12 The Widget Builder formats dates and money

- R12.1 Account balances in the account list use `OxiUI.formatCurrency`
  (grouped thousands), as the other pages do.
- R12.2 Date ticks on the preview chart are short dates, not raw timestamps
  like `2026-11-19T00:00:00+01:00`.
- R12.3 The account counter says "1 account" for one account.
