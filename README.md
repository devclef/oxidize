<p align="center"><img src="static/icons/logo.svg" width="96" height="96" alt="Oxidize logo"></p>

# Oxidize

A lightweight Rust web dashboard for [Firefly III](https://firefly-iii.org/). Oxidize proxies the Firefly III API, aggregates financial data, and presents it through a configurable web UI with chart widgets, account groups, and multiple views.

## Features

- **Balance Charts** - account balances over time with configurable date ranges and periods
- **Earned vs Spent** - income and expense breakdowns by day, week, month, or quarter
- **Budget Comparison** - visualize spending vs budgeted amounts
- **Sankey Flow widgets** - d3-powered flow diagrams of money moving from accounts to destination accounts, categories, subcategories or budgets, built in the Widget Builder (the standalone `/sankey` page was retired and redirects there)
- **Average Cost** - average monthly cost per budget, over the last N months or compared with the same month last year
- **Pie Charts** - optional part-to-whole view for widget data: a doughnut with the total in the center, slices sorted largest-first and the tail folded into "Other"
- **Dashboard** - custom multi-widget dashboards with per-chart settings; the same option set (style, stacking, % change, comparison, trend line, grid lines, axes, exclusions) is available in the Widget Builder and in each widget's Settings panel, where a widget's type can also be changed
- **Relative date ranges** - widgets saved with a preset ("Last 30 days", "YTD", …) or a custom "last N days/weeks/months/years" range keep following it, with optional rounding of the end date to a month boundary
- **Category & Budget Exclusions** - exclude categories or budgets entirely from historical charts, per widget or as a dashboard-wide global option
- **Monthly Summary** - one page for the month: income vs spending, budgets, categories, top expenses, daily cash flow and a 12-month trend, with a persisted filter to include or exclude specific accounts
- **Reimbursement Tracking** - compare work expenses (spending in marked categories/budgets) against reimbursements (income in marked categories) over any period, with month-by-month chart, outstanding amounts and per-category/budget breakdowns; markers persist in the browser
- **Spending Labels** - user-defined lenses over categories (e.g. "wants" vs "needs"); report how any budget is composed of your labels, track per-label spending over time, and drill down into the individual transactions behind any label; also available as a "Spending by Label" dashboard widget (one line or pie slice per label, with an optional "Unlabeled" series)
- **Subscription Cost** - pick certain subscriptions (Firefly III "bills") or groups of subscriptions (object groups containing bills) as a dashboard widget and chart their cost over time (one line or pie slice per subscription; no selection charts every subscription; selected groups show as one total by default, with an opt-in toggle to split them into individual subscriptions)
- **Budget Breakdown** - pick one or more budgets as a dashboard widget and chart what that spend looks like over time, broken down by full category (`Parent:Sub`), by main category (subcategories rolled up) or by destination account (one line or pie slice per category / account)
- **CSV Account Export** - download all accounts of any Firefly III account type (even types hidden from the dashboard filter) as a CSV file
- **Dark/Light Theme** - "Slate & Teal" light and soft-contrast dark themes with colorblind-validated chart colors; persisted in browser localStorage
- **Per-chart grid lines** - toggle grid lines per widget instead of globally
- **In-memory Caching** - configurable TTL (`CACHE_TTL`, default 1 hour) reduces Firefly III API load
- **SQLite Persistence** - dashboards, widgets, groups, labels and settings stored locally
- **PWA** - installable as an app on Android (Chrome "Install app"), with offline support for the UI shell
- **Docker Support** - multi-stage build, minimal runtime image

## Quick Start

### Prerequisites

- [Rust](https://rustup.rs/) (1.88+; the Docker image builds with 1.94)
- A running Firefly III instance with API access

### PWA (install on Android)

Oxidize is a Progressive Web App. On an Android phone, open the site in **Chrome** (it must be
served over **HTTPS** in production) and use the menu (⋮) → **Install app** (or *Add to Home
screen*). It installs with its own icon, launches in a full-screen standalone window without
browser chrome, and the UI shell (pages, styles, icons) works offline — live data still
requires a connection to Firefly III through the server.

- `static/manifest.json` (served at `/api/manifest`) declares the app identity, standalone
  display and `any` + `maskable` icons
- `static/sw.js` is a service worker registered from every page with **root scope**; it
  precaches the UI assets and serves pages network-first with an offline fallback


### Setup

Create a `.env` file in the project root:

```env
FIREFLY_III_URL=https://firefly.your-domain.com
FIREFLY_III_ACCESS_TOKEN=your_access_token_here
HOST=0.0.0.0
PORT=8080
```

### Running

```bash
cargo run                  # development
RUST_LOG=debug cargo run   # with debug logging
cargo build --release      # production build
```

### Docker

```bash
docker build -t oxidize .
docker run -p 8080:8080 --env-file .env -v oxidize-data:/app/data oxidize
```

## Configuration

Environment variables are the **defaults** — the [Settings page](#pages) can
override the Firefly connection, account types, auto-fetch, cache TTL and
time ranges at runtime. Saved values win; clearing a field reverts to the
env value. `HOST`, `PORT`, `DATA_DIR` and `RUST_LOG` need a restart.

| Variable | Default | Description |
|----------|---------|-------------|
| `FIREFLY_III_URL` | `https://demo.firefly-iii.org` | Firefly III base URL (not the `/api` path) |
| `FIREFLY_III_ACCESS_TOKEN` | *(required)* | Personal access token from Firefly III |
| `HOST` | `0.0.0.0` | Server bind address |
| `PORT` | `8080` | Server port |
| `ACCOUNT_TYPES` | `asset,cash,expense,revenue,liability` | Account types for filter dropdown |
| `AUTO_FETCH_ACCOUNTS` | `false` | Auto-load accounts on page load |
| `DATA_DIR` | `~/.oxidize/data` (`./data` if no home dir) | SQLite database directory |
| `CACHE_TTL` | `3600` | Cache TTL in seconds |
| `FIREFLY_TIMEOUT_SECS` | `60` | Request timeout in seconds for Firefly III HTTP calls (minimum 1) |
| `TIME_RANGES` | `7d,30d,3m,6m,1y,ytd` | Relative time range presets |
| `DEFAULT_TIME_RANGE` | `30d` | Pre-selected time range preset |
| `RUST_LOG` | `info` | Log level (trace, debug, info, warn, error) |

## Pages

| Route | Description |
|-------|-------------|
| `/` | Widget Builder - build any chart type (balance, earned/spent, budgets, categories, net worth, card paydown, saved this month, sankey, labels, subscriptions, budget breakdown) and save it as a widget |
| `/dashboard` | Custom dashboard with saved widgets |
| `/avg-cost` | Average monthly cost per budget (optional - enabled by default, toggle under Settings) |
| `/budget-comparison` | This year vs last year per budget, with projections against budget limits (optional - enabled by default, toggle under Settings) |
| `/reimbursements` | Work expenses vs reimbursements, month by month (optional - enabled by default, toggle under Settings) |
| `/summary` | Monthly Summary (optional - disabled by default, enable it under Settings) |
| `/labels` | Spending Labels: define your own category lenses and report on budget composition and spend trends along them, list unlabeled spend across all budgets and drill down into a label's transactions (optional - enabled by default, toggle under Settings) |
| `/settings` | Runtime settings page (beta) - Firefly III connection (with test), account types, auto-fetch, cache TTL, time ranges, and the optional-page toggles (Monthly Summary, Reimbursements, Budget Comparison, Avg Cost, Spending Labels) |

## API Endpoints

### Accounts and Balances

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/accounts` | List accounts (`?type=` filter) |
| GET | `/api/accounts/export` | Export accounts as CSV download (`?type=` = asset, cash, liability, revenue, expense, or all types) |
| GET | `/api/accounts/balance-history` | Balance chart data |

### Charts

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/earned-spent` | Earned vs spent chart data |
| GET | `/api/earned-spent/since` | Earned vs spent from a start date |
| GET | `/api/expenses-by-category` | Expenses grouped by category |
| GET | `/api/net-worth` | Net worth over time |
| GET | `/api/card-paydown` | Credit card paydown analysis (`start`, `end`, `accounts[]`) |
| POST | `/api/card-paydown/refresh` | Clear card paydown cache |

Chart endpoints that aggregate transactions accept optional
`exclude_categories[]` (repeatable) and `exclude_budgets[]` (repeatable)
query parameters. A category entry may be a main category name (excludes all
of its subcategories) or a full `Parent:Sub` name; matching transactions are
dropped from the aggregation entirely.

### Budgets

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/budgets/spent` | Current budget spending (supports `exclude_budgets[]`) |
| GET | `/api/budgets/spent-history` | Budget spending over time (supports `exclude_categories[]`, `exclude_budgets[]`) |
| GET | `/api/budgets/breakdown` | Selected budgets' spend over time by category, main category or destination account (`by=category`/`main_category`/`destination`, `budgets[]`, supports `exclude_categories[]`, `exclude_budgets[]`) |
| GET | `/api/budgets/list` | List all budgets |
| GET | `/api/budgets/comparison` | Budget vs actual comparison data (supports exclusions) |
| GET | `/api/budgets/avg-cost` | Average cost calculation (supports exclusions) |
| POST | `/api/budgets/spent/refresh` | Clear budget spent cache |

### Categories

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/categories/list` | List all categories |
| GET | `/api/categories/subcategory-spend` | Spending by subcategory (supports exclusions) |

### Subscriptions

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/subscriptions` | List all Firefly III subscriptions (bills) |
| GET | `/api/subscriptions/groups` | Object groups containing subscriptions (with their bill ids) |
| GET | `/api/subscriptions/spend` | Cost over time per subscription (`start`, `end`, `period`, repeatable `subscriptions[]`, `groups[]`, `accounts[]`, `split_groups`; empty selection = all; supports exclusions; groups aggregate to one total unless `split_groups=1`) |

### Dashboards

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/dashboards` | List all dashboards |
| GET | `/api/dashboards/{id}/widgets` | Widgets for a dashboard |
| POST | `/api/dashboards` | Create dashboard |
| PUT | `/api/dashboards/{id}` | Update dashboard |
| DELETE | `/api/dashboards/{id}` | Delete dashboard |

### Sankey

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/sankey/flows` | Sankey flow data (supports exclusions) |

### Monthly Summary

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/summary/month` | Totals, budgets, categories, daily series, 12-month trend and top expenses for one month (`year`, `month`, `accounts[]`, `exclude_accounts[]`, supports exclusions; future months return 400) |

### Reimbursements

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/reimbursements/summary` | Work expenses vs reimbursements for a period (`start`, `end`, `expense_categories[]`, `expense_budgets[]`, `reimbursement_categories[]`; category entries may be main or `Parent:Sub` names) |
| POST | `/api/reimbursements/refresh` | Clear reimbursement summary cache |

### Widgets

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/widgets` | List all widgets |
| POST | `/api/widgets` | Create widget |
| PUT | `/api/widgets/{id}` | Update widget |
| DELETE | `/api/widgets/{id}` | Delete widget |

Widgets and dashboards support `exclude_categories` and `exclude_budgets`
arrays. On the dashboard page, exclusions can be configured globally per
dashboard (gear button next to the date range) and per widget (widget
Settings panel); effective exclusions are the union of both.

### Groups

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/groups` | List all groups |
| POST | `/api/groups` | Create group |
| PUT | `/api/groups/{id}` | Update group |
| DELETE | `/api/groups/{id}` | Delete group |

### Spending Labels

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/labels` | List all labels |
| POST | `/api/labels` | Create label (name + category entries: parent names or full `Parent:Sub` names) |
| PUT | `/api/labels/{id}` | Update label |
| DELETE | `/api/labels/{id}` | Delete label |
| GET | `/api/labels/transactions` | Every transaction matching a label in a period (`label` required, `start`, `end`, `budgets[]`, `accounts[]`, `include_unbudgeted`, exclusions) — the drill-down behind the label reports |
| GET | `/api/labels/budget-composition` | How one budget's spend is composed of the labels (`budget` required; `start`, `end`, `accounts[]`, supports exclusions) |
| GET | `/api/labels/unlabeled-categories` | Every category with spend that matches no label, across all budgets (`start`, `end`, `budgets[]`) |
| GET | `/api/labels/spend` | Time series of spend per label (standard chart shape; `start`, `end`, `period`, `budgets[]`, `accounts[]`, `include_unlabeled`, supports exclusions) |

Labels are perspectives, not partitions: a category may belong to several
labels, and spend matching none is reported as "Unlabeled". The per-category
breakdown under a budget composition is editable — click a row to change
which labels cover that category/subcategory, or create a new label on the
fly.

### Cache

| Method | Endpoint | Description |
|--------|----------|-------------|
| POST | `/api/refresh` | Clear all caches |
| POST | `/api/accounts/refresh` | Clear accounts cache |
| POST | `/api/accounts/balance-history/refresh` | Clear balance history cache |

### Settings (runtime, persisted in SQLite)

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/settings` | Effective settings (saved values layered over the env defaults) + form metadata |
| PATCH | `/api/settings` | Update settings, e.g. `{"monthly_summary_enabled": true}` or `{"firefly_url": "https://firefly.example.com/api"}`; empty string/list or `0` clears a value back to the env default; returns the new state |
| POST | `/api/settings/test-firefly` | Test a URL/token pair against Firefly III (used by the "Test connection" button) |

`monthly_summary_enabled` defaults to `false`: when disabled the `/summary`
page and `/api/summary/month` return 404 and the nav link is hidden on all
pages. `reimbursements_enabled`, `budget_comparison_enabled`,
`avg_cost_enabled` and `labels_enabled` default to `true`; when disabled the page (and the
page's own API endpoints) return 404 and the nav link is hidden on all
pages. All flags can be changed while the server is running and survive
restarts.

Sankey flow diagrams are a widget type: build them in the Widget Builder
(`/`, type **Sankey Flow**). The old `/sankey` page redirects there, and
`/api/sankey/flows` is always available.

### Misc

| Method | Endpoint | Description |
|--------|----------|-------------|
| GET | `/api/manifest` | PWA manifest |
| GET | `/static/*` | Static file serving |

## Architecture

```
Oxidize
├── src/
│   ├── main.rs          # Server setup, route registration
│   ├── config.rs        # Config from env vars
│   ├── client/mod.rs    # Firefly III API client with caching
│   ├── cache.rs         # In-memory TTL cache
│   ├── handlers/        # Request handlers
│   │   ├── account.rs   # Accounts, balances, earned/spent, budgets
│   │   ├── avg_cost.rs  # Average cost page and API
│   │   ├── budget_comparison.rs  # Budget comparison page
│   │   ├── category.rs  # Category list and subcategory spending
│   │   ├── dashboard.rs # Dashboard page handler
│   │   ├── dashboard_api.rs     # Dashboard CRUD API
│   │   ├── group.rs     # Group CRUD
│   │   ├── index.rs     # Main page, manifest, favicon
│   │   ├── label.rs     # Spending Labels page, CRUD and reports
│   │   ├── reimbursement.rs  # Reimbursements page and API
│   │   ├── sankey.rs    # Sankey flow data (+ /sankey redirect to the builder)
│   │   ├── settings.rs  # Settings page and runtime settings API
│   │   ├── subscription.rs   # Subscriptions and Subscription Cost data
│   │   ├── summary.rs   # Monthly Summary page and API
│   │   └── widget.rs    # Widget CRUD
│   ├── models/          # Data types
│   └── storage/mod.rs   # SQLite persistence (widgets, groups, dashboards, labels, settings)
└── static/              # Frontend (vanilla JS, Chart.js, d3)
```

## Getting a Firefly III Access Token

1. Log into Firefly III
2. Go to **Settings** > **Developer** (or **API** in older versions)
3. Click **Create a new access token**
4. Give it a name (e.g., "Oxidize")
5. Copy the token into your `.env` file

See the [Firefly III API docs](https://docs.firefly-iii.org/how-to/api/) for details.

## License

MIT
