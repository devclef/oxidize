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
    get widgetSankeyData() { return widgetSankeyData; }
};`);
    dash = window.__oxiDash;
    originalFetch = global.fetch;
});

afterEach(() => {
    global.fetch = originalFetch;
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