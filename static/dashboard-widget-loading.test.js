// @vitest-environment jsdom
/**
 * Dashboard widget loading rules for issue #100:
 *  R1.1  widgets render through a 4-wide pool; a fifth widget starts
 *        when one of the first four finishes
 *        one widget whose render rejects leaves the others rendered
 *  R1.2  every .widget-chart shows the shared OxiUI spinner until its
 *        render ends, on success and on error alike
 *  R1.3  every .widget-chart carries a min-height of its chart_height
 *        (default 300) from the first paint
 *  R1.4  settings are wired for every widget before any chart request
 *        is issued
 *
 * As in audit-dashboard.test.js, the real shipped scripts are evaluated
 * (classic scripts -> globals) with Chart.js and fetch stubbed. The
 * per-widget data requests go through a gate the test can deliver at
 * will, so "never resolves" is a matter of not calling it.
 */
import { describe, it, expect, beforeAll, afterEach, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (f) => readFileSync(path.resolve(process.cwd(), f), 'utf8');

class MockChart {
    constructor(ctx, config) {
        this.config = config;
        this.data = config.data;
        this.options = config.options;
        this.update = vi.fn();
        this.destroy = vi.fn();
        this.resize = vi.fn();
    }
}

const HISTORY = [
    {
        label: 'Checking',
        entries: [
            { key: '2026-10-01', value: '10' },
            { key: '2026-10-02', value: '20' }
        ]
    }
];

let dash;
let originalRender;
let originalWire;

beforeAll(() => {
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['7d', '30d', 'ytd'] };
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/sankey-chart.js'));
    (0, eval)(read('static/dashboard.js') + `
;window.__oxiDash = {
    renderDashboard, buildWidgetCardHtml, wireWidgetSettings, renderWidgetChart,
    get widgetCharts() { return widgetCharts; },
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; }
};`);
    dash = window.__oxiDash;
    originalRender = window.renderWidgetChart;
    originalWire = window.wireWidgetSettings;
    expect(originalRender).toBeTypeOf('function');
    expect(originalWire).toBeTypeOf('function');
});

const CONTEXT = {
    allAccounts: [],
    allGroups: [],
    exclusionOptions: { categories: [], categoryTree: [], budgets: [] },
    subscriptionOptions: { subscriptions: [], groups: [] }
};

function makeWidgets(n) {
    return Array.from({ length: n }, (_, i) => ({
        id: `w${i + 1}`,
        name: `Widget ${i + 1}`,
        widget_type: 'balance',
        accounts: [`a${i + 1}`],
        chart_options: {}
    }));
}

// fetch stub. /api/accounts/balance-history goes through a per-account
// gate: the request is recorded as started when it is issued, and only
// resolves once the test calls deliver(acc). Everything else resolves
// immediately with empty data.
function mockApi(widgets, hooks = {}) {
    const gates = new Map();
    const started = [];

    const gateFor = (acc) => {
        if (!gates.has(acc)) {
            let resolve;
            const promise = new Promise((r) => { resolve = r; });
            gates.set(acc, { promise, resolve, data: HISTORY });
        }
        return gates.get(acc);
    };

    global.fetch = vi.fn((url) => {
        if (typeof url !== 'string') return Promise.resolve({ ok: true, json: async () => [] });
        if (url.startsWith('/api/dashboards/d1/widgets')) {
            return Promise.resolve({ ok: true, json: async () => widgets });
        }
        if (url === '/api/groups' || url === '/api/categories/list' || url === '/api/budgets/list') {
            return Promise.resolve({ ok: true, json: async () => [] });
        }
        if (url.startsWith('/api/accounts/balance-history')) {
            const acc = new URL(url, 'http://x').searchParams.getAll('accounts[]')[0];
            hooks.onStart && hooks.onStart(acc);
            if (hooks.failAccounts && hooks.failAccounts.includes(acc)) {
                return Promise.resolve({ ok: false, status: 500, statusText: 'Internal Server Error' });
            }
            const gate = gateFor(acc);
            started.push(acc);
            return gate.promise.then(() => ({ ok: true, json: async () => gate.data }));
        }
        return Promise.resolve({ ok: true, json: async () => [] });
    });

    return {
        started,
        deliver: (acc, data) => {
            const gate = gateFor(acc);
            if (data) gate.data = data;
            gate.resolve();
        }
    };
}

function mountDashboardDom() {
    document.body.innerHTML =
        '<div id="dashboard-container"></div><div id="dashboard-widget-count"></div>';
}

function mountCards(widgets) {
    mountDashboardDom();
    document.getElementById('dashboard-container').innerHTML =
        '<div class="dashboard-grid">' +
        widgets.map(w => dash.buildWidgetCardHtml(w, CONTEXT)).join('') +
        '</div>';
}

const chartEl = (id) => document.querySelector(`.widget[data-widget-id="${id}"] .widget-chart`);

afterEach(() => {
    // the pool tests patch these globals; restore them so order does not matter
    window.renderWidgetChart = originalRender;
    window.wireWidgetSettings = originalWire;
    // renderDashboard and renderWidgetChart leave charts in the shared
    // widgetCharts object; drop them so each test starts clean
    for (const id of Object.keys(dash.widgetCharts)) delete dash.widgetCharts[id];
});

describe('R1.1: widgets render through a 4-wide pool', () => {
    it('starts exactly 4 of 6 never-resolving widgets, a fifth when one resolves', async () => {
        const widgets = makeWidgets(6);
        dash.setCurrentDashboardId('d1');
        dash.setDashboardDates({ start: null, end: null });
        mountDashboardDom();
        const api = mockApi(widgets);

        const done = dash.renderDashboard();

        await vi.waitFor(() => expect(api.started).toHaveLength(4));
        expect(api.started).toEqual(['a1', 'a2', 'a3', 'a4']);

        api.deliver('a1');
        await vi.waitFor(() => expect(api.started).toHaveLength(5));
        expect(api.started[4]).toBe('a5');
        // the slot freed because w1 actually finished rendering
        expect(dash.widgetCharts.w1).toBeInstanceOf(MockChart);

        ['a2', 'a3', 'a4', 'a5', 'a6'].forEach(acc => api.deliver(acc));
        await done;
        for (const id of ['w1', 'w2', 'w3', 'w4', 'w5', 'w6']) {
            expect(dash.widgetCharts[id]).toBeInstanceOf(MockChart);
        }
    });

    it('one widget whose render rejects leaves the other widgets rendered', async () => {
        const widgets = makeWidgets(6);
        dash.setCurrentDashboardId('d1');
        dash.setDashboardDates({ start: null, end: null });
        mountDashboardDom();
        const api = mockApi(widgets);

        const calls = [];
        window.renderWidgetChart = vi.fn(async (widget, canvasId, accounts, groups) => {
            calls.push(widget.id);
            if (widget.id === 'w1') throw new Error('boom');
            return originalRender(widget, canvasId, accounts, groups);
        });
        ['a2', 'a3', 'a4', 'a5', 'a6'].forEach(acc => api.deliver(acc));

        await dash.renderDashboard(); // must not reject: the pool swallows w1

        expect(calls).toHaveLength(6);
        expect(new Set(calls)).toEqual(new Set(['w1', 'w2', 'w3', 'w4', 'w5', 'w6']));
        for (const id of ['w2', 'w3', 'w4', 'w5', 'w6']) {
            expect(dash.widgetCharts[id]).toBeInstanceOf(MockChart);
        }
        expect(dash.widgetCharts.w1).toBeUndefined();
    });
});

describe('R1.4: settings are wired before any chart request', () => {
    it('runs wireWidgetSettings for every widget before the first chart request', async () => {
        const widgets = makeWidgets(6);
        dash.setCurrentDashboardId('d1');
        dash.setDashboardDates({ start: null, end: null });
        mountDashboardDom();
        const events = [];
        const api = mockApi(widgets, { onStart: (acc) => events.push('fetch:' + acc) });

        window.wireWidgetSettings = vi.fn((w, ctx) => {
            events.push('wire:' + w.id);
            return originalWire(w, ctx);
        });

        const done = dash.renderDashboard();

        await vi.waitFor(() => expect(api.started).toHaveLength(4));
        expect(events.slice(0, 6)).toEqual([
            'wire:w1', 'wire:w2', 'wire:w3', 'wire:w4', 'wire:w5', 'wire:w6'
        ]);
        expect(events[6]).toBe('fetch:a1');

        ['a1', 'a2', 'a3', 'a4', 'a5', 'a6'].forEach(acc => api.deliver(acc));
        await done;
    });
});

describe('R1.2: every .widget-chart shows the spinner until its render ends', () => {
    it('builds each .widget-chart with the shared spinner inside it', () => {
        const widgets = makeWidgets(3);
        mountCards(widgets);
        for (const w of widgets) {
            const overlay = chartEl(w.id).querySelector('.widget-chart-loading');
            expect(overlay).not.toBeNull();
            expect(overlay.id).toBe(`${w.id}-loading`);
            expect(overlay.innerHTML).toBe(window.OxiUI.spinnerHtml('Loading...'));
        }
    });

    it('keeps the spinner while the request is pending and drops it on success', async () => {
        const [widget] = makeWidgets(1);
        mountCards([widget]);
        const api = mockApi([widget]);

        expect(chartEl('w1').querySelector('.widget-chart-loading')).not.toBeNull();
        const p = dash.renderWidgetChart(widget, widget.id, [], []);
        await vi.waitFor(() => expect(api.started).toContain('a1'));
        // still loading: the spinner is still there
        expect(chartEl('w1').querySelector('.widget-chart-loading')).not.toBeNull();

        api.deliver('a1');
        await p;
        expect(document.getElementById('w1-loading')).toBeNull();
        expect(dash.widgetCharts.w1).toBeInstanceOf(MockChart);
    });

    it('drops the spinner on error and shows the error message', async () => {
        const [widget] = makeWidgets(1);
        mountCards([widget]);
        mockApi([widget], { failAccounts: ['a1'] });

        expect(chartEl('w1').querySelector('.widget-chart-loading')).not.toBeNull();
        await dash.renderWidgetChart(widget, widget.id, [], []);
        expect(document.getElementById('w1-loading')).toBeNull();
        expect(document.getElementById('w1-error').textContent).toBe('Error loading data');
        expect(dash.widgetCharts.w1).toBeUndefined();
    });
});

describe('R1.3: every .widget-chart holds its height from the start', () => {
    it('gives each .widget-chart a min-height of its chart_height, default 300', () => {
        const widgets = makeWidgets(3);
        widgets[0].chart_height = 420;
        widgets[2].chart_height = 200;
        mountCards(widgets);
        expect(chartEl('w1').style.minHeight).toBe('420px');
        expect(chartEl('w2').style.minHeight).toBe('300px');
        expect(chartEl('w3').style.minHeight).toBe('200px');
    });
});
