// @vitest-environment jsdom
/**
 * Sankey widgets fit the expanded view (issue #146).
 *
 * As in dashboard-widget-resize.test.js and sankey-widget-height.test.js,
 * the real shipped scripts are evaluated (classic scripts -> globals) with
 * Chart.js, fetch and interact stubbed. OxiSankey is replaced by a stub
 * whose render records the height it was asked for and appends one svg
 * with that height. jsdom performs no layout, so the .widget-chart
 * clientHeight is stubbed per test. The scripts are evaluated again before
 * every test, so each test starts with fresh module state
 * (expandedWidgetId, widgetsCache, widgetSankeyData) and fresh mocks.
 */
import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (f) => readFileSync(path.resolve(process.cwd(), f), 'utf8');
const DASHBOARD_SRC = read('static/dashboard.js');

const FLOWS = {
    nodes: [{ name: 'Salary' }, { name: 'Rent' }],
    links: [{ source: 'Salary', target: 'Rent', amount: 100 }],
    total: 100,
    currency_symbol: '$',
    currency_code: 'USD',
    flow_type: 'destination'
};

function sankeyWidget() {
    return {
        id: 'w1',
        name: 'Flows',
        widget_type: 'sankey',
        accounts: ['a1'],
        chart_height: 300,
        chart_options: {}
    };
}

let dash;
let heights;
let render;
let chartHeight;
let flowsResponder;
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
        }
    }
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['7d', '30d', 'ytd'] };

    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(DASHBOARD_SRC + `
;window.__oxiDash = {
    renderDashboard: () => renderDashboard(),
    refreshWidget: (id) => refreshWidget(id),
    expandWidget: (id) => expandWidget(id),
    collapseWidget: () => collapseWidget(),
    toggleWidgetSettings: (id) => toggleWidgetSettings(id),
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; }
};`);
    dash = window.__oxiDash;
}

function mockApi() {
    global.fetch = vi.fn((url) => {
        if (typeof url !== 'string') return Promise.resolve({ ok: true, json: async () => [] });
        if (url.startsWith('/api/dashboards/d1/widgets') || url === '/api/widgets') {
            return Promise.resolve({ ok: true, json: async () => [sankeyWidget()] });
        }
        if (url.startsWith('/api/sankey/flows')) return flowsResponder();
        return Promise.resolve({ ok: true, json: async () => [] });
    });
}

beforeEach(() => {
    saved = {
        interact: window.interact,
        fetch: global.fetch,
        Chart: global.Chart,
        OxiUI: window.OxiUI,
        OxiSankey: window.OxiSankey,
        getContext: HTMLCanvasElement.prototype.getContext
    };
    heights = [];
    chartHeight = 700;
    flowsResponder = () => Promise.resolve({ ok: true, json: async () => FLOWS });

    document.body.className = '';
    document.body.innerHTML =
        '<nav class="nav"></nav>' +
        '<div class="dashboard-header"></div>' +
        '<div id="dashboard-container"></div><div id="dashboard-widget-count"></div>' +
        '<div id="sankey-tooltip"></div>';

    loadScripts();

    const interact = () => ({ resizable: () => ({ unset: vi.fn() }) });
    interact.modifiers = { restrictSize: (m) => m };
    window.interact = interact;

    render = vi.fn((el, data, opts) => {
        heights.push(opts.height);
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        svg.setAttribute('height', String(opts.height));
        el.appendChild(svg);
        return 'ok';
    });
    window.OxiSankey = { available: () => true, unavailableMessage: '', render };

    mockApi();
    dash.setCurrentDashboardId('d1');
    dash.setDashboardDates({ start: null, end: null });
});

afterEach(() => {
    // Close any expanded widget so its listeners do not outlive the test
    try { dash.collapseWidget(); } catch (e) { /* missing on old code */ }
    window.interact = saved.interact;
    global.fetch = saved.fetch;
    global.Chart = saved.Chart;
    window.OxiUI = saved.OxiUI;
    window.OxiSankey = saved.OxiSankey;
    HTMLCanvasElement.prototype.getContext = saved.getContext;
    document.body.innerHTML = '';
    document.body.className = '';
});

const chartEl = () => document.querySelector('.widget[data-widget-id="w1"] .widget-chart');

// jsdom performs no layout: report the chart area height the test sets
function stubChartHeight() {
    Object.defineProperty(chartEl(), 'clientHeight', {
        configurable: true,
        get: () => chartHeight
    });
}

function svgHeights() {
    return Array.from(chartEl().querySelectorAll('svg')).map(s => s.getAttribute('height'));
}

const flowsCalls = () => global.fetch.mock.calls
    .filter(([url]) => typeof url === 'string' && url.startsWith('/api/sankey/flows'));

async function renderAndStub() {
    await dash.renderDashboard();
    stubChartHeight();
    expect(svgHeights()).toEqual(['300']);
}

describe('issue #146: sankey widgets fit the expanded view', () => {
    it('expanding draws at the chart area height and closing at chart_height, without a fetch', async () => {
        await renderAndStub();
        global.fetch.mockClear();

        dash.expandWidget('w1');
        expect(svgHeights()).toEqual(['700']);

        dash.collapseWidget();
        expect(svgHeights()).toEqual(['300']);

        expect(global.fetch).not.toHaveBeenCalled();
    });

    it('refreshWidget on the expanded widget draws at the expanded height', async () => {
        await renderAndStub();
        dash.expandWidget('w1');
        heights.length = 0;

        await dash.refreshWidget('w1');

        expect(flowsCalls()).toHaveLength(2);
        expect(heights).toEqual([700]);
        expect(svgHeights()).toEqual(['700']);
    });

    it('a widget expanded while its flows request is pending draws at the expanded height', async () => {
        let resolveFlows;
        flowsResponder = () => new Promise((resolve) => { resolveFlows = resolve; });

        const done = dash.renderDashboard();
        await vi.waitFor(() => expect(flowsCalls()).toHaveLength(1));
        stubChartHeight();

        dash.expandWidget('w1');
        expect(render).not.toHaveBeenCalled();

        resolveFlows({ ok: true, json: async () => FLOWS });
        await done;

        expect(heights).toEqual([700]);
        expect(svgHeights()).toEqual(['700']);
    });

    it('redraws at the new height when the settings panel opens or the window resizes', async () => {
        await renderAndStub();
        dash.expandWidget('w1');
        expect(svgHeights()).toEqual(['700']);

        chartHeight = 500;
        dash.toggleWidgetSettings('w1');
        expect(svgHeights()).toEqual(['500']);

        render.mockClear();
        heights.length = 0;
        window.dispatchEvent(new Event('resize'));
        expect(render).toHaveBeenCalledTimes(1);
        expect(heights).toEqual([500]);
        expect(svgHeights()).toEqual(['500']);
    });

    it('a window resize after closing does not redraw', async () => {
        await renderAndStub();
        dash.expandWidget('w1');
        dash.collapseWidget();
        render.mockClear();

        window.dispatchEvent(new Event('resize'));

        expect(render).not.toHaveBeenCalled();
        expect(svgHeights()).toEqual(['300']);
    });
});
