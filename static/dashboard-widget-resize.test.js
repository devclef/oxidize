// @vitest-environment jsdom
/**
 * Widget resize rules for issue #122:
 *  - before a widget's chart data arrives, its .widget-chart keeps the
 *    min-height of its saved chart_height (R1.3 of issue #100 holds)
 *  - dragging the bottom edge shorter moves height AND min-height down
 *    together, so the widget is no longer pinned at its saved height
 *  - on release the new, shorter height is what gets saved via PUT
 *
 * As in dashboard-widget-loading.test.js, the real shipped scripts are
 * evaluated (classic scripts -> globals) with Chart.js and fetch stubbed.
 * A fake `interact` global captures the real resize listeners so the
 * test can drive them; the per-widget data request goes through a gate
 * the test delivers at will.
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
let resizeCalls;
let originalInteract;
let originalFetch;

beforeAll(() => {
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['7d', '30d', 'ytd'] };
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/sankey-chart.js'));
    (0, eval)(read('static/dashboard.js') + `
;window.__oxiDash = {
    renderDashboard,
    get widgetCharts() { return widgetCharts; },
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; }
};`);
    dash = window.__oxiDash;
    originalInteract = window.interact;
    originalFetch = global.fetch;

    // Fake interact.js: a callable returning { resizable(cfg) } that
    // records the wiring so the test can drive the real listeners.
    resizeCalls = [];
    const interact = (el) => ({
        resizable(cfg) {
            resizeCalls.push({ el, cfg });
            return { unset: vi.fn() };
        }
    });
    interact.modifiers = { restrictSize: (m) => m };
    window.interact = interact;
});

// fetch stub. /api/accounts/balance-history goes through a gate the test
// delivers; every PUT /api/widgets/w1 body is recorded. Everything else
// resolves immediately with empty data.
function mockApi(widget, putBodies) {
    let resolveGate;
    const gate = new Promise((r) => { resolveGate = r; });
    const started = [];

    global.fetch = vi.fn((url, options) => {
        if (typeof url !== 'string') return Promise.resolve({ ok: true, json: async () => [] });
        if (url.startsWith('/api/dashboards/d1/widgets')) {
            return Promise.resolve({ ok: true, json: async () => [widget] });
        }
        if (url === '/api/groups' || url === '/api/categories/list' || url === '/api/budgets/list') {
            return Promise.resolve({ ok: true, json: async () => [] });
        }
        if (url.startsWith('/api/widgets/w1') && options && options.method === 'PUT') {
            putBodies.push(JSON.parse(options.body));
            return Promise.resolve({ ok: true, json: async () => ({}) });
        }
        if (url.startsWith('/api/accounts/balance-history')) {
            started.push(new URL(url, 'http://x').searchParams.getAll('accounts[]')[0]);
            return gate.then(() => ({ ok: true, json: async () => HISTORY }));
        }
        return Promise.resolve({ ok: true, json: async () => [] });
    });

    return { started, deliver: () => resolveGate() };
}

afterEach(() => {
    // renderDashboard leaves charts in the shared widgetCharts object;
    // drop them and restore patched globals so order does not matter
    for (const id of Object.keys(dash.widgetCharts)) delete dash.widgetCharts[id];
    window.interact = originalInteract;
    global.fetch = originalFetch;
    resizeCalls.length = 0;
    document.body.innerHTML = '';
});

describe('issue #122: a widget can be resized shorter', () => {
    it('follows min-height down on drag and saves the shorter height', async () => {
        const widget = {
            id: 'w1',
            name: 'Widget 1',
            widget_type: 'balance',
            accounts: ['a1'],
            chart_height: 300,
            chart_options: {}
        };
        dash.setCurrentDashboardId('d1');
        dash.setDashboardDates({ start: null, end: null });
        document.body.innerHTML =
            '<div id="dashboard-container"></div><div id="dashboard-widget-count"></div>';
        const putBodies = [];
        const api = mockApi(widget, putBodies);

        const done = dash.renderDashboard();

        // while the chart data is still gated, the card keeps the min-height
        // of its saved chart_height (R1.3 holds before data arrives)
        await vi.waitFor(() => expect(api.started).toContain('a1'));
        const chartEl = document.querySelector('.widget[data-widget-id="w1"] .widget-chart');
        expect(chartEl.style.minHeight).toBe('300px');

        api.deliver();
        await done;

        // the resize wiring ran for the one widget
        expect(resizeCalls).toHaveLength(1);
        const { el, cfg } = resizeCalls[0];
        expect(el).toBe(chartEl);

        // jsdom performs no layout: emulate the CSS box, where the
        // rendered height is the larger of height and min-height
        el.getBoundingClientRect = () => {
            const height = Math.max(
                parseFloat(el.style.height) || 0,
                parseFloat(el.style.minHeight) || 0
            );
            return { height, width: 0, top: 0, right: 0, bottom: height, left: 0 };
        };

        // drive the real listeners: drag the bottom edge down to 200px
        cfg.listeners.move({ rect: { height: 200 }, target: el });
        cfg.onend({ target: el });

        expect(el.style.height).toBe('200px');
        const minHeight = parseFloat(el.style.minHeight || '0');
        expect(minHeight).toBeLessThanOrEqual(200);
        expect(minHeight).toBeLessThanOrEqual(parseFloat(el.style.height));

        await vi.waitFor(() => expect(putBodies).toHaveLength(1));
        expect(putBodies[0].chart_height).toBe(200);
    });
});