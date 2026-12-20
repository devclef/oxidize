// @vitest-environment jsdom
/**
 * Sankey widget sizing rules for issue #105:
 *  - renderSankeyWidget passes the widget's chart_height to
 *    OxiSankey.render, so the drawn svg carries exactly that height
 *    (height attribute and viewBox)
 *  - the sankey container in the widget card carries the
 *    .sankey-widget-container clipping class, and style.css hides its
 *    overflow, so the diagram cannot draw outside the card
 *  - the Widget Builder preview path (OxiSankey.render with no
 *    opts.height) still returns 'ok' and draws through the fallback
 *    height
 *  - resizing the widget re-lays out the svg: the resize onend
 *    re-renders at the new clamped height, leaving exactly one svg
 *    in the container
 *
 * As in dashboard-widget-resize.test.js, the real shipped scripts are
 * evaluated (classic scripts -> globals). d3 is replaced by a minimal
 * fake: select() returns a chainable that appends real SVG elements and
 * records attrs; d3.sankey()/d3.sankeyLinkHorizontal()/d3.scaleOrdinal
 * exist and the layout stub returns nodes/links with geometry fields.
 * fetch returns flow data with 20 distinct nodes.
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

// Flow data with 20 distinct nodes: two columns of 10, one link each.
const FLOWS = {
    nodes: Array.from({ length: 20 }, (_, i) => ({ name: `Node ${i}` })),
    links: Array.from({ length: 10 }, (_, i) => ({
        source: `Node ${i}`,
        target: `Node ${i + 10}`,
        amount: 100 + i
    })),
    total: 1090,
    currency_symbol: '$',
    currency_code: 'USD',
    flow_type: 'destination'
};

// Minimal fake d3: select() returns a chainable that appends real SVG
// elements and records attrs; the sankey generator is a chainable
// function whose layout stub resolves link source/target indices to node
// objects and adds geometry fields.
function fakeD3() {
    const chainFor = (el) => {
        const api = {
            append(tag) {
                const child = document.createElementNS('http://www.w3.org/2000/svg', tag);
                el.appendChild(child);
                return chainFor(child);
            },
            attr(name, value) {
                el.setAttribute(name, Array.isArray(value) ? value.join(' ') : String(value));
                return api;
            },
            selectAll() { return api; },
            data() { return api; },
            join() { return api; },
            style() { return api; },
            on() { return api; },
            text() { return api; }
        };
        return api;
    };

    const layout = (graph) => {
        const nodes = graph.nodes.map((n, i) => Object.assign({}, n, {
            x0: 10, x1: 24, y0: 10 + i * 20, y1: 25 + i * 20,
            depth: i % 2, value: 100
        }));
        const links = graph.links.map(l => Object.assign({}, l, {
            width: 5, source: nodes[l.source], target: nodes[l.target]
        }));
        return { nodes, links };
    };
    const generator = (graph) => layout(graph);
    generator.nodeWidth = () => generator;
    generator.nodePadding = () => generator;
    generator.extent = () => generator;
    generator.nodeAlign = () => generator;

    const scale = () => '#888888';
    scale.domain = () => scale;

    return {
        select: (el) => chainFor(el),
        sankey: () => generator,
        sankeyLinkHorizontal: () => () => 'M0,0H10',
        scaleOrdinal: () => scale,
        sankeyLeft: () => 0
    };
}

let dash;
let resizeCalls = [];
let originalInteract;
let originalFetch;

beforeAll(() => {
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['7d', '30d', 'ytd'] };
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    global.d3 = fakeD3();
    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/sankey-chart.js'));
    (0, eval)(read('static/dashboard.js') + `
;window.__oxiDash = {
    renderSankeyWidget,
    buildWidgetCardHtml,
    renderDashboard,
    get widgetSankeyData() { return widgetSankeyData; },
    get widgetCharts() { return widgetCharts; },
    setDashboardDates(v) { dashboardDates = v; },
    setCurrentDashboardId(v) { currentDashboardId = v; }
};`);
    dash = window.__oxiDash;
    originalInteract = window.interact;
    originalFetch = global.fetch;
});

afterEach(() => {
    global.fetch = originalFetch;
    window.interact = originalInteract;
    resizeCalls.length = 0;
    for (const id of Object.keys(dash.widgetCharts)) delete dash.widgetCharts[id];
    for (const id of Object.keys(dash.widgetSankeyData)) delete dash.widgetSankeyData[id];
    document.body.innerHTML = '';
});

function mockFlows() {
    global.fetch = vi.fn((url) => {
        if (typeof url === 'string' && url.startsWith('/api/sankey/flows')) {
            return Promise.resolve({ ok: true, json: async () => FLOWS });
        }
        return Promise.resolve({ ok: true, json: async () => [] });
    });
}

const CONTEXT = {
    allAccounts: [],
    allGroups: [],
    exclusionOptions: { categories: [], categoryTree: [], budgets: [] },
    subscriptionOptions: { subscriptions: [], groups: [] }
};

describe('issue #105: the sankey widget stays inside its card', () => {
    it('draws the widget svg at the widget chart_height', async () => {
        document.body.innerHTML =
            '<div id="w1-error" class="widget-error"></div>' +
            '<div id="w1-sankey" class="sankey-widget-container"></div>' +
            '<div id="sankey-tooltip"></div>';
        mockFlows();
        const widget = {
            id: 'w1',
            name: 'Flows',
            widget_type: 'sankey',
            accounts: ['a1'],
            chart_height: 300,
            chart_options: {}
        };

        await dash.renderSankeyWidget(widget, 'w1', [], null, null);

        const svg = document.querySelector('#w1-sankey svg');
        expect(svg).not.toBeNull();
        expect(svg.getAttribute('height')).toBe('300');
        const viewBox = svg.getAttribute('viewBox').split(/\s+/).map(Number);
        expect(viewBox[0]).toBe(0);
        expect(viewBox[1]).toBe(0);
        expect(viewBox[3]).toBe(300);
    });

    it('re-lays out the svg at the new height when the widget is resized', async () => {
        const widget = {
            id: 'w1',
            name: 'Flows',
            widget_type: 'sankey',
            accounts: ['a1'],
            chart_height: 300,
            chart_options: {}
        };
        dash.setCurrentDashboardId('d1');
        dash.setDashboardDates({ start: null, end: null });
        document.body.innerHTML =
            '<div id="dashboard-container"></div><div id="dashboard-widget-count"></div>';

        global.fetch = vi.fn((url) => {
            if (typeof url === 'string' && url.startsWith('/api/dashboards/d1/widgets')) {
                return Promise.resolve({ ok: true, json: async () => [widget] });
            }
            if (typeof url === 'string' && url.startsWith('/api/sankey/flows')) {
                return Promise.resolve({ ok: true, json: async () => FLOWS });
            }
            return Promise.resolve({ ok: true, json: async () => [] });
        });

        // Fake interact.js, as in dashboard-widget-resize.test.js: a
        // callable returning { resizable(cfg) } that records the wiring so
        // the test can drive the real resize listeners. Installed here (not
        // in beforeAll) because afterEach restores the global after each
        // earlier test.
        resizeCalls.length = 0;
        const interact = (el) => ({
            resizable(cfg) {
                resizeCalls.push({ el, cfg });
                return { unset: vi.fn() };
            }
        });
        interact.modifiers = { restrictSize: (m) => m };
        window.interact = interact;

        await dash.renderDashboard();

        const chartEl = document.querySelector('.widget[data-widget-id="w1"] .widget-chart');
        expect(chartEl).not.toBeNull();
        // the widget drew at its saved chart_height first
        expect(chartEl.querySelectorAll('svg')).toHaveLength(1);
        expect(chartEl.querySelector('svg').getAttribute('height')).toBe('300');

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

        // drive the real listeners: drag the bottom edge to 200px, release
        cfg.listeners.move({ rect: { height: 200 }, target: el });
        cfg.onend({ target: el });

        // the container holds exactly one svg, re-laid out at 200
        const svgs = chartEl.querySelectorAll('svg');
        expect(svgs).toHaveLength(1);
        expect(svgs[0].getAttribute('height')).toBe('200');
        const viewBox = svgs[0].getAttribute('viewBox').split(/\s+/).map(Number);
        expect(viewBox[3]).toBe(200);
    });

    it('clips the sankey container with a class style.css hides overflow on', () => {
        const widget = {
            id: 'w2',
            name: 'Flows',
            widget_type: 'sankey',
            accounts: ['a1'],
            chart_height: 300,
            chart_options: {}
        };
        const holder = document.createElement('div');
        holder.innerHTML = dash.buildWidgetCardHtml(widget, CONTEXT);
        document.body.appendChild(holder);

        const container = holder.querySelector('#w2-sankey');
        expect(container).not.toBeNull();
        expect(container.classList.contains('sankey-widget-container')).toBe(true);

        const css = read('static/style.css');
        expect(css).toMatch(/\.sankey-widget-container\s*\{[^}]*overflow:\s*hidden/);
    });

    it('the builder preview still draws through the fallback height without opts.height', () => {
        const el = document.createElement('div');
        document.body.appendChild(el);

        const result = window.OxiSankey.render(el, FLOWS, {});
        expect(result).toBe('ok');

        const svg = el.querySelector('svg');
        expect(svg).not.toBeNull();
        // jsdom performs no layout: clientWidth/clientHeight are 0, so the
        // fallback is width 1100 -> height max(400, min(600, 1100 * 0.5)) = 550
        expect(svg.getAttribute('height')).toBe('550');
        expect(svg.getAttribute('viewBox')).toBe('0 0 1100 550');
    });
});