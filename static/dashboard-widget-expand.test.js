// @vitest-environment jsdom
/**
 * Expanding a dashboard widget and closing it again (issue #145).
 *
 * As in dashboard-widget-resize.test.js, the real shipped scripts are
 * evaluated (classic scripts -> globals) with Chart.js, fetch, Sortable
 * and interact stubbed. The scripts are evaluated again before every test,
 * so each test starts with fresh module state (expandedWidgetId, the
 * OxiUI dialog and its keydown listener) and fresh mocks.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (f) => readFileSync(path.resolve(process.cwd(), f), 'utf8');
const DASHBOARD_SRC = read('static/dashboard.js');

const HISTORY = [
    {
        label: 'Checking',
        entries: [
            { key: '2026-10-01', value: '10' },
            { key: '2026-10-02', value: '20' }
        ]
    }
];

const LEFTOVER_SELECTORS = [
    '.widget-expanded',
    '.widget-expanded-backdrop',
    '.widget-expanded-placeholder',
    '[inert]'
];

function balanceWidget(id, name) {
    return {
        id,
        name,
        widget_type: 'balance',
        accounts: ['a1'],
        chart_height: 300,
        chart_options: {}
    };
}

let dash;
let charts;
let resizeCalls;
let sortableCreate;
let putBodies;
let widgetsResponse;
let saved;

function loadScripts() {
    class MockChart {
        constructor(ctx, config) {
            this.config = config;
            this.data = config.data;
            this.options = config.options;
            this.update = vi.fn();
            this.destroy = vi.fn();
            this.resize = vi.fn();
            charts.push(this);
        }
    }
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['7d', '30d', 'ytd'] };

    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/sankey-chart.js'));
    // Accessors are arrow functions, so a name missing from the script
    // fails the test that uses it, not the whole file
    (0, eval)(DASHBOARD_SRC + `
;window.__oxiDash = {
    renderDashboard: () => renderDashboard(),
    buildWidgetCardHtml: (w, c) => buildWidgetCardHtml(w, c),
    widgetTypeLabels: () => WIDGET_TYPE_LABELS,
    expandWidget: (id) => expandWidget(id),
    collapseWidget: () => collapseWidget(),
    toggleWidgetSettings: (id) => toggleWidgetSettings(id),
    widgetCharts: () => widgetCharts,
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; },
    setDashboardLocked(v) { dashboardLocked = v; }
};`);
    dash = window.__oxiDash;
}

function mockApi() {
    global.fetch = vi.fn((url, options) => {
        if (typeof url !== 'string') return Promise.resolve({ ok: true, json: async () => [] });
        if (url.startsWith('/api/dashboards/d1/widgets')) {
            return Promise.resolve({ ok: true, json: async () => widgetsResponse });
        }
        if (url.startsWith('/api/widgets/') && options && options.method === 'PUT') {
            putBodies.push(JSON.parse(options.body));
            return Promise.resolve({ ok: true, json: async () => ({}) });
        }
        if (url.startsWith('/api/accounts/balance-history')) {
            return Promise.resolve({ ok: true, json: async () => HISTORY });
        }
        return Promise.resolve({ ok: true, json: async () => [] });
    });
}

beforeEach(() => {
    saved = {
        interact: window.interact,
        Sortable: window.Sortable,
        fetch: global.fetch,
        Chart: global.Chart,
        OxiUI: window.OxiUI,
        getContext: HTMLCanvasElement.prototype.getContext
    };
    charts = [];
    resizeCalls = [];
    putBodies = [];
    widgetsResponse = [balanceWidget('w1', 'Widget 1'), balanceWidget('w2', 'Widget 2')];

    document.body.className = '';
    document.body.innerHTML =
        '<nav class="nav"></nav>' +
        '<div class="dashboard-header"></div>' +
        '<div id="dashboard-container"></div><div id="dashboard-widget-count"></div>';

    loadScripts();

    const interact = (el) => ({
        resizable(cfg) {
            resizeCalls.push({ el, cfg });
            return { unset: vi.fn() };
        }
    });
    interact.modifiers = { restrictSize: (m) => m };
    window.interact = interact;
    sortableCreate = vi.fn(() => ({ destroy: vi.fn() }));
    window.Sortable = { create: sortableCreate };
    mockApi();

    dash.setCurrentDashboardId('d1');
    dash.setDashboardDates({ start: null, end: null });
});

afterEach(() => {
    // Close any expanded widget so its keydown listener does not outlive the test
    try { dash.collapseWidget(); } catch (e) { /* missing on old code */ }
    window.interact = saved.interact;
    window.Sortable = saved.Sortable;
    global.fetch = saved.fetch;
    global.Chart = saved.Chart;
    window.OxiUI = saved.OxiUI;
    HTMLCanvasElement.prototype.getContext = saved.getContext;
    document.body.innerHTML = '';
    document.body.className = '';
});

const card = (id) => document.querySelector(`.widget[data-widget-id="${id}"]`);
const chartOf = (id) => dash.widgetCharts()[id];

function expectNothingLeft() {
    for (const sel of LEFTOVER_SELECTORS) {
        expect(document.querySelectorAll(sel), sel).toHaveLength(0);
    }
    expect(document.body.classList.contains('has-expanded-widget')).toBe(false);
}

// Click a card's Expand/Close button. jsdom compiles inline onclick
// handlers in its own script context, which cannot see the functions the
// test evaluated, so run the button's onclick code in the test's global.
function clickExpandBtn(id) {
    const btn = card(id).querySelector('.expand-btn');
    expect(btn.getAttribute('onclick')).toBe(`toggleWidgetExpanded('${id}')`);
    (0, eval)(btn.getAttribute('onclick'));
}

function escape() {
    const e = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true });
    document.dispatchEvent(e);
    return e;
}

describe('expand button', () => {
    it('is on every card, for each widget type', () => {
        const context = {
            allAccounts: [],
            allGroups: [],
            exclusionOptions: { categories: [], budgets: [], tags: [] },
            subscriptionOptions: { subscriptions: [], groups: [] }
        };
        const types = Object.keys(dash.widgetTypeLabels());
        expect(types.length).toBeGreaterThan(0);
        for (const type of types) {
            const holder = document.createElement('div');
            holder.innerHTML = dash.buildWidgetCardHtml(
                { id: `t-${type}`, name: type, widget_type: type, accounts: [], chart_options: {} },
                context
            );
            const btns = holder.querySelectorAll('.expand-btn');
            expect(btns, type).toHaveLength(1);
            expect(btns[0].textContent).toBe('⤢ Expand');
            expect(btns[0].getAttribute('aria-expanded')).toBe('false');
        }
    });
});

describe('expanding and closing', () => {
    it('expands the same card in place and fits the chart', async () => {
        await dash.renderDashboard();
        const before = card('w1');
        const chart = chartOf('w1');
        expect(chart).toBeTruthy();

        clickExpandBtn('w1');

        expect(card('w1')).toBe(before);
        expect(before.classList.contains('widget-expanded')).toBe(true);
        expect(document.querySelectorAll('body > .widget-expanded-backdrop')).toHaveLength(1);
        expect(document.body.classList.contains('has-expanded-widget')).toBe(true);
        const btn = before.querySelector('.expand-btn');
        expect(btn.textContent).toBe('✕ Close');
        expect(btn.getAttribute('aria-expanded')).toBe('true');
        expect(chart.resize).toHaveBeenCalledTimes(1);
    });

    it('makes the nav, the header and the other widgets inert', async () => {
        await dash.renderDashboard();
        clickExpandBtn('w1');

        expect(document.querySelector('.nav').hasAttribute('inert')).toBe(true);
        expect(document.querySelector('.dashboard-header').hasAttribute('inert')).toBe(true);
        expect(card('w2').hasAttribute('inert')).toBe(true);
        expect(card('w1').hasAttribute('inert')).toBe(false);
    });

    const routes = {
        'Escape on document': () => escape(),
        'a click on the button': () => clickExpandBtn('w1'),
        'a click on the backdrop': () => document.querySelector('.widget-expanded-backdrop').click()
    };

    for (const [name, close] of Object.entries(routes)) {
        it(`closes on ${name} and leaves nothing behind`, async () => {
            await dash.renderDashboard();
            const el = card('w1');
            const chartEl = el.querySelector('.widget-chart');
            const height = chartEl.style.height;
            const minHeight = chartEl.style.minHeight;
            const chart = chartOf('w1');

            clickExpandBtn('w1');
            expect(el.classList.contains('widget-expanded')).toBe(true);
            close();

            expectNothingLeft();
            expect(chartEl.style.height).toBe(height);
            expect(chartEl.style.minHeight).toBe(minHeight);
            expect(chart.resize).toHaveBeenCalledTimes(2);
            expect(document.activeElement).toBe(el.querySelector('.expand-btn'));
            expect(el.querySelector('.expand-btn').textContent).toBe('⤢ Expand');
        });
    }

    it('closes the first widget when a second one expands', async () => {
        await dash.renderDashboard();
        dash.expandWidget('w1');
        dash.expandWidget('w2');

        expect(card('w1').classList.contains('widget-expanded')).toBe(false);
        expect(card('w2').classList.contains('widget-expanded')).toBe(true);
        expect(document.querySelectorAll('.widget-expanded')).toHaveLength(1);
        expect(document.querySelectorAll('.widget-expanded-backdrop')).toHaveLength(1);
        expect(document.querySelectorAll('.widget-expanded-placeholder')).toHaveLength(1);
        expect(card('w1').hasAttribute('inert')).toBe(true);
    });

    it('makes no request and keeps a value typed into the settings', async () => {
        await dash.renderDashboard();
        dash.toggleWidgetSettings('w1');
        const input = document.getElementById('w1-start');
        expect(input).toBeTruthy();
        input.value = '2026-01-15';
        global.fetch.mockClear();

        dash.expandWidget('w1');
        expect(input.value).toBe('2026-01-15');
        dash.collapseWidget();

        expect(global.fetch).not.toHaveBeenCalled();
        expect(document.getElementById('w1-start')).toBe(input);
        expect(input.value).toBe('2026-01-15');
    });
});

describe('Escape with an OxiUI.confirm dialog open', () => {
    async function expectDialogFirst() {
        expect(document.querySelector('.dialog-overlay').style.display).toBe('flex');
        escape();
        expect(document.querySelector('.dialog-overlay').style.display).toBe('none');
        expect(card('w1').classList.contains('widget-expanded')).toBe(true);
        escape();
        expectNothingLeft();
    }

    it('closes the dialog first when it was first opened before expanding', async () => {
        await dash.renderDashboard();
        // The first dialog adds OxiUI's keydown listener before ours
        const first = window.OxiUI.confirm({ title: 'First' });
        escape();
        await expect(first).resolves.toBe(false);

        dash.expandWidget('w1');
        const second = window.OxiUI.confirm({ title: 'Second' });
        await expectDialogFirst();
        await expect(second).resolves.toBe(false);
    });

    it('closes the dialog first when it was first opened after expanding', async () => {
        await dash.renderDashboard();
        dash.expandWidget('w1');
        // OxiUI's keydown listener is added after ours
        const result = window.OxiUI.confirm({ title: 'Only' });
        await expectDialogFirst();
        await expect(result).resolves.toBe(false);
    });
});

describe('renderDashboard while expanded', () => {
    it('leaves nothing behind when it renders widgets again', async () => {
        await dash.renderDashboard();
        dash.expandWidget('w1');

        await dash.renderDashboard();

        expectNothingLeft();
        expect(card('w1').querySelector('.expand-btn').textContent).toBe('⤢ Expand');
    });

    it('leaves nothing behind when the dashboard has no widgets', async () => {
        await dash.renderDashboard();
        dash.expandWidget('w1');
        widgetsResponse = [];

        await dash.renderDashboard();

        expectNothingLeft();
        expect(document.querySelector('.empty-dashboard')).toBeTruthy();
    });
});

describe('chart resize while expanded', () => {
    it('ignores move and onend while expanded, works after closing', async () => {
        widgetsResponse = [balanceWidget('w1', 'Widget 1')];
        await dash.renderDashboard();
        expect(resizeCalls).toHaveLength(1);
        const { el, cfg } = resizeCalls[0];
        el.getBoundingClientRect = () => {
            const height = Math.max(
                parseFloat(el.style.height) || 0,
                parseFloat(el.style.minHeight) || 0
            );
            return { height, width: 0, top: 0, right: 0, bottom: height, left: 0 };
        };

        dash.expandWidget('w1');
        cfg.listeners.move({ rect: { height: 200 }, target: el });
        cfg.onend({ target: el });
        expect(el.style.height).toBe('300px');
        expect(el.style.minHeight).toBe('300px');
        await new Promise((r) => setTimeout(r, 0));
        expect(putBodies).toHaveLength(0);

        dash.collapseWidget();
        cfg.listeners.move({ rect: { height: 200 }, target: el });
        cfg.onend({ target: el });
        expect(el.style.height).toBe('200px');
        await vi.waitFor(() => expect(putBodies).toHaveLength(1));
        expect(putBodies[0].chart_height).toBe(200);
    });
});

describe('Sortable', () => {
    it('renderDashboard passes the expanded-widget filter', async () => {
        dash.setDashboardLocked(false);
        await dash.renderDashboard();
        expect(sortableCreate).toHaveBeenCalledTimes(1);
        const opts = sortableCreate.mock.calls[0][1];
        expect(opts.filter).toBe('.widget-expanded');
        expect(opts.preventOnFilter).toBe(false);
    });

    it('both Sortable.create calls in dashboard.js have the filter options', () => {
        const calls = DASHBOARD_SRC.split('Sortable.create(').slice(1);
        expect(calls).toHaveLength(2);
        for (const call of calls) {
            const options = call.slice(0, call.indexOf('onEnd'));
            expect(options).toContain("filter: '.widget-expanded'");
            expect(options).toContain('preventOnFilter: false');
        }
    });
});
