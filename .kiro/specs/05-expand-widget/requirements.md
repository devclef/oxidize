# Requirements: 05 Expand a dashboard widget

A widget on a dashboard is drawn at its saved width and height, which is often
too small to read a busy chart or work with it. The only way to see it larger
today is to change its saved size. This spec adds a temporary large view: expand
one widget, work with it, press Escape, and it is back where it was.

"Expanded" below means the large view. "Normal" means the card in the grid.

## R1 Expand a widget

- R1.1 Every widget card on a dashboard, of every widget type, has an
  **Expand** button in its header, next to Refresh, Settings and Delete. It
  works whether the dashboard is locked or unlocked.
- R1.2 Expanding a widget shows its card over the page, filling the window
  except for a small margin. At a window width of 600 px or less there is no
  margin. The rest of the page is dimmed and does not scroll.
- R1.3 The chart grows to fill the space the expanded card has. The title,
  legend, tags and badges stay visible or can be scrolled to inside the card.
- R1.4 At most one widget is expanded at a time.
- R1.5 Expanding does not request the widget's data again.

## R2 Close the expanded view

- R2.1 Pressing Escape returns the widget to normal.
- R2.2 The Expand button reads **Close** while the widget is expanded, and
  clicking it returns the widget to normal (a phone has no Escape key).
  Clicking the dimmed page around the card does the same.
- R2.3 After closing, the card has the position, width and chart height it had
  before, the page is at the same scroll position, and keyboard focus is on the
  widget's Expand button.
- R2.4 When a confirm or prompt dialog is open over the expanded widget,
  Escape closes the dialog only. The next Escape closes the expanded view.

## R3 Work with the expanded widget

- R3.1 Chart tooltips, the legend, Refresh, Settings and Delete work in the
  expanded view as they do in the normal view. Refresh and a settings Update
  keep the widget expanded, with the chart at the expanded size.
- R3.2 Settings that were changed but not saved are still in the settings panel
  after the expanded view opens or closes.
- R3.3 Anything that rebuilds the dashboard (deleting the widget, switching
  dashboard, the browser's Back button) closes the expanded view and leaves no
  dimmed or unscrollable page behind.
- R3.4 While a widget is expanded it cannot be dragged to reorder it, and its
  chart height cannot be changed by dragging.
- R3.5 Keyboard focus cannot move to the page behind the expanded widget.

## R4 Nothing is saved

- R4.1 Expanding and closing never changes the saved widget: no request to
  `/api/widgets` is made, and `width` and `chart_height` keep their values.
- R4.2 The expanded view is not remembered. After a reload every widget is
  normal.

## R5 Sankey widgets

- R5.1 An expanded Sankey widget is laid out again at the expanded height, not
  left at its saved height, and is laid out at its saved height after closing.
- R5.2 It stays fitted to its card when it is refreshed, when its settings
  panel opens or closes, and when the window is resized while it is expanded.

## R6 Sankey widgets follow the theme

- R6.1 Switching between light and dark redraws every Sankey widget on the
  dashboard in the new theme's colours, at its current height, without
  requesting its data again. Today `updateWidgetChartsTheme` in
  `static/dashboard.js` calls `renderSankeyChart`, a function that does not
  exist, so the switch throws an error and the diagram keeps the old colours.

## Out of scope

- The Widget Builder preview and the charts on the other pages.
- The browser's own full-screen mode.
- An address for the expanded view, or moving to the next widget while expanded.
- Any backend or database change.
