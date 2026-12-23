// @vitest-environment jsdom
/**
 * Sankey widgets redraw when the theme changes (issue #147).
 *
 * Same setup as sankey-widget-expand.test.js: the real shipped scripts are
 * evaluated (classic scripts -> globals) with Chart.js, fetch and interact
 * stubbed, and OxiSankey replaced by a stub whose render appends one svg
 * with the height it was asked for. The scripts are evaluated again before
 * every test, so each test has fresh module state. dashboard.js adds a
 * window "themeChanged" listener at load; the listeners added while the
 * scripts load are recorded and removed after each test so an earlier
 * test's copy of dashboard.js cannot react to a later test's event.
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
let render;
let saved;
let added;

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

    // Record load-time listeners so afterEach can remove them
    added = [];
    const targets = [window, document];
    const originals = targets.map(t => t.addEventListener);
    targets.forEach((t, i) => {
        t.addEventListener = function (type, fn, opts) {
            added.push([t, type, fn, opts]);
            return originals[i].call(this, type, fn, opts);
        };
    });
    try {
        (0, eval)(read('static/date-utils.js'));
        (0, eval)(read('static/ui.js'));
        (0, eval)(DASHBOARD_SRC + `
;window.__oxiDash = {
    renderDashboard: () => renderDashboard(),
    expandWidget: (id) => expandWidget(id),
    collapseWidget: () => collapseWidget(),
    setSankeyData(id, data) { widgetSankeyData[id] = data; },
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; }
};`);
    } finally {
        targets.forEach((t, i) => { t.addEventListener = originals[i]; });
    }
    dash = window.__oxiDash;
}

function mockApi() {
    global.fetch = vi.fn((url) => {
        if (typeof url !== 'string') return Promise.resolve({ ok: true, json: async () => [] });
        if (url.startsWith('/api/dashboards/d1/widgets') || url === '/api/widgets') {
            return Promise.resolve({ ok: true, json: async () => [sankeyWidget()] });
        }
        if (url.startsWith('/api/sankey/flows')) {
            return Promise.resolve({ ok: true, json: async () => FLOWS });
        }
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
    try { dash.collapseWidget(); } catch (e) { /* nothing expanded */ }
    added.forEach(([t, type, fn, opts]) => t.removeEventListener(type, fn, opts));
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
const sankeyEl = () => document.getElementById('w1-sankey');
const svgHeights = () => Array.from(sankeyEl().querySelectorAll('svg')).map(s => s.getAttribute('height'));
// jsdom does not rethrow listener errors from dispatchEvent; it reports
// them as window "error" events, so collect those and throw the first one.
function themeChanged(theme) {
    const errors = [];
    const onError = (e) => { errors.push(e.error); e.preventDefault(); };
    window.addEventListener('error', onError);
    try {
        window.dispatchEvent(new CustomEvent('themeChanged', { detail: theme }));
    } finally {
        window.removeEventListener('error', onError);
    }
    if (errors.length) throw errors[0];
}

async function renderAndReset() {
    await dash.renderDashboard();
    expect(svgHeights()).toEqual(['300']);
    render.mockClear();
    global.fetch.mockClear();
}

describe('issue #147: sankey widgets redraw on theme change', () => {
    it('redraws the widget once at chart_height without a fetch', async () => {
        await renderAndReset();

        expect(() => themeChanged('dark')).not.toThrow();

        expect(render).toHaveBeenCalledTimes(1);
        expect(render.mock.calls[0][0]).toBe(sankeyEl());
        expect(svgHeights()).toEqual(['300']);
        expect(global.fetch).not.toHaveBeenCalled();
    });

    it('an expanded widget redraws at the expanded height', async () => {
        await renderAndReset();
        Object.defineProperty(chartEl(), 'clientHeight', { configurable: true, get: () => 700 });
        dash.expandWidget('w1');
        render.mockClear();

        themeChanged('light');

        expect(render).toHaveBeenCalledTimes(1);
        expect(svgHeights()).toEqual(['700']);
        expect(global.fetch).not.toHaveBeenCalled();
    });

    it('ignores stored data for a widget not on the current dashboard', async () => {
        await renderAndReset();
        dash.setSankeyData('gone', FLOWS);

        expect(() => themeChanged('dark')).not.toThrow();

        expect(render).toHaveBeenCalledTimes(1);
        expect(render.mock.calls.every(([el]) => el === sankeyEl())).toBe(true);
        expect(svgHeights()).toEqual(['300']);
    });
});
