// @vitest-environment jsdom
/**
 * Net Worth x-axis ticks (issue #104): the ticks callback used to receive
 * the tick index and pass it straight to parseChartLabel, so every x tick
 * rendered as a 1970 date. The callback must resolve the tick's label via
 * this.getLabelForValue(value) and format that date instead, on both the
 * Widget Builder preview (renderNetWorthChart) and the dashboard widget
 * (renderNetWorthChartDashboard).
 *
 * As in dashboard-widget-loading.test.js, the real shipped scripts are
 * evaluated (classic scripts -> globals) with Chart.js stubbed, so the
 * chart config each render function builds can be inspected directly.
 */
import { describe, it, expect, beforeAll, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (f) => readFileSync(path.resolve(process.cwd(), f), 'utf8');

class MockChart {
    constructor(ctx, config) {
        this.ctx = ctx;
        this.config = config;
        this.data = config.data;
        this.options = config.options;
        this.update = vi.fn();
        this.destroy = vi.fn();
        this.resize = vi.fn();
    }
}

const LABELS = ['2026-10-31', '2026-11-30', '2026-12-19'];
const HISTORY = [
    {
        label: 'Net Worth',
        entries: {
            '2026-10-31': '1000',
            '2026-11-30': '1200',
            '2026-12-19': '1300'
        }
    }
];

let app;
let dash;

beforeAll(() => {
    window.OXIDIZE_CONFIG = { accountTypes: [], timeRanges: ['30d'] };
    global.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});
    (0, eval)(read('static/date-utils.js'));
    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/app.js') + `
;window.__oxiApp = {
    renderNetWorthChart,
    get balanceChart() { return balanceChart; }
};`);
    (0, eval)(read('static/dashboard.js') + `
;window.__oxiDash = {
    renderNetWorthChartDashboard,
    get widgetCharts() { return widgetCharts; }
};`);
    app = window.__oxiApp;
    dash = window.__oxiDash;
    expect(app.renderNetWorthChart).toBeTypeOf('function');
    expect(dash.renderNetWorthChartDashboard).toBeTypeOf('function');
});

// Chart.js invokes the ticks callback with the scale as `this`; the stub
// resolves a tick index back to its date label, like a real category scale.
function xTickText(chart, index) {
    const labels = chart.data.labels;
    const scale = { getLabelForValue: (i) => labels[i] };
    return chart.options.scales.x.ticks.callback.call(scale, index);
}

describe('Net Worth x-axis ticks render the date, not the index (issue #104)', () => {
    it('Widget Builder preview formats the tick label as a date', () => {
        app.renderNetWorthChart({}, HISTORY);
        const chart = app.balanceChart;
        expect(chart.data.labels).toEqual(LABELS);
        const text = xTickText(chart, 1);
        expect(text).toContain('2026');
        expect(text).not.toContain('1970');
    });

    it('dashboard net worth widget formats the tick label as a date', () => {
        dash.renderNetWorthChartDashboard({}, { id: 'nw1', widget_type: 'net_worth', chart_options: {} }, HISTORY);
        const chart = dash.widgetCharts.nw1;
        expect(chart.data.labels).toEqual(LABELS);
        const text = xTickText(chart, 1);
        expect(text).toContain('2026');
        expect(text).not.toContain('1970');
    });
});