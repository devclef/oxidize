// @vitest-environment jsdom
/**
 * Colours on the /budget-comparison page, with fetch mocked (issue #103):
 *
 * - Every backgroundColor / borderColor the page hands to Chart.js must be
 *   a 6- or 8-digit hex string (#rrggbb or #rrggbbaa) that Chart.js can
 *   parse. (Before the fix the cumulative chart's previous-year fill was
 *   c.fill + '22', a 10-digit hex.)
 * - One budget keeps the same base colour in the monthly and the
 *   cumulative chart: the current-year dataset's borderColor is identical
 *   in both. (Before the fix each chart coloured budgets by its own
 *   iteration index, so the charts disagreed whenever the API order and
 *   the spend-sorted order differed — the data below exercises exactly
 *   that.)
 */
import { describe, it, expect, afterEach } from 'vitest';
import { JSDOM, VirtualConsole } from 'jsdom';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const pageSrc = readFileSync(path.resolve(root, 'static/budget-comparison.html'), 'utf8');
const uiSrc = readFileSync(path.resolve(root, 'static/ui.js'), 'utf8');

const MONTHS = ['2026-01', '2026-02', '2026-03', '2026-04', '2026-05', '2026-06',
                '2026-07', '2026-08', '2026-09', '2026-10', '2026-11', '2026-12'];

const BUDGETS = [
    { id: 'b1', name: 'Rent' },
    { id: 'b2', name: 'Food' },
    { id: 'b3', name: 'Transport' },
];

const nulls = (n) => Array(n).fill(null);

// Monthly values for the first months, null (no data yet) for the rest.
function series(...values) {
    return values.concat(nulls(MONTHS.length - values.length));
}

// Running total over the monthly series, null where the month has no data.
function running(monthly) {
    let total = 0;
    return monthly.map((v) => (v === null ? null : (total += v)));
}

function budgetEntry(name, spent, prevSpent, limitMonthly) {
    const limit = limitMonthly === null ? nulls(MONTHS.length) : limitMonthly;
    const sum = (list) => list.reduce((s, v) => s + (v || 0), 0);
    return {
        budget_name: name,
        current_year: 2026,
        previous_year: 2025,
        months: MONTHS.slice(),
        current_year_spent: spent,
        previous_year_spent: prevSpent,
        current_year_limit: limit,
        previous_year_limit: nulls(MONTHS.length),
        current_year_running: running(spent),
        previous_year_running: running(prevSpent),
        projections: {
            current_year_total: sum(spent),
            current_year_projected: sum(spent) * 2,
            previous_year_total: sum(prevSpent),
            current_year_limit_total: limitMonthly === null ? null : sum(limitMonthly),
            previous_year_limit_total: null,
            vs_last_year: '0.0',
            vs_limit: null,
            on_track: true,
        },
        currency_symbol: '$',
        currency_code: 'USD',
    };
}

// API order is Rent, Food, Transport, but the spend-sorted order is
// Food (300), Transport (200), Rent (100) — the two charts only agree on
// colours if the page assigns them by a shared key, not by position.
const COMPARISON_DATA = [
    budgetEntry('Rent', series(25, 25, 25, 25), series(20, 20, 20, 20), series(50, 50, 50, 50)),
    budgetEntry('Food', series(75, 75, 75, 75), series(60, 60, 60, 60), null),
    budgetEntry('Transport', series(50, 50, 50, 50), series(40, 40, 40, 40), null),
];

const openDoms = [];

afterEach(() => {
    for (const dom of openDoms) dom.window.close();
    openDoms.length = 0;
});

const settle = () => new Promise((r) => setTimeout(r, 50));

/**
 * Loads the real page into a fresh, isolated JSDOM window. The real
 * ui.js is inlined (jsdom does not fetch external <script src>), and
 * window.fetch and the Chart.js global are stubbed in beforeParse, so
 * every Chart construction is recorded in `created` and every request
 * in `calls`.
 */
async function loadPage() {
    const html = pageSrc.replace(
        '<script src="/static/ui.js"></script>',
        `<script>${uiSrc}</script>`
    );
    const calls = [];
    const created = [];
    const virtualConsole = new VirtualConsole(); // swallow jsdom noise

    class Chart {
        constructor(ctx, config) {
            this.ctx = ctx;
            this.config = config;
            created.push(this);
        }
        destroy() {}
        static register() {}
    }

    const dom = new JSDOM(html, {
        url: 'http://localhost/budget-comparison',
        runScripts: 'dangerously',
        virtualConsole,
        beforeParse(window) {
            window.Chart = Chart;
            window.fetch = (url) => {
                const u = String(url);
                calls.push(u);
                if (u.startsWith('/api/budgets/list')) {
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve(BUDGETS),
                    });
                }
                if (u.startsWith('/api/budgets/comparison')) {
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve(COMPARISON_DATA),
                    });
                }
                return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
            };
        },
    });
    openDoms.push(dom);
    // DOMContentLoaded -> loadBudgets() -> fetch; let it settle.
    await settle();
    return { doc: dom.window.document, win: dom.window, calls, created };
}

/** Loads the page, selects all three budgets and waits for the charts. */
async function loadWithSelection() {
    const page = await loadPage();
    const boxes = page.doc.querySelectorAll('.budget-checkbox');
    boxes.forEach((cb) => { cb.checked = true; });
    boxes[boxes.length - 1].dispatchEvent(new page.win.Event('change', { bubbles: true }));
    await settle();
    return page;
}

describe('budget comparison page colours (issue #103)', () => {
    it('renders the monthly and the cumulative chart for the three selected budgets', async () => {
        const { doc, calls, created } = await loadWithSelection();
        expect(doc.querySelectorAll('.budget-checkbox')).toHaveLength(3);
        expect(doc.getElementById('comparison-content').style.display).toBe('block');
        const comparisonCalls = calls.filter((u) => u.startsWith('/api/budgets/comparison'));
        expect(comparisonCalls).toHaveLength(1);
        expect(comparisonCalls[0]).toContain('budget_names=Rent');
        expect(comparisonCalls[0]).toContain('budget_names=Food');
        expect(comparisonCalls[0]).toContain('budget_names=Transport');
        expect(created, 'both charts must be created').toHaveLength(2);
        expect(created[0].config.type).toBe('bar');
        expect(created[1].config.type).toBe('line');
        // 3 budgets x 2 years, plus the limit line from the first budget.
        expect(created[0].config.data.datasets).toHaveLength(7);
        // 3 budgets x 2 years.
        expect(created[1].config.data.datasets).toHaveLength(6);
    });

    it('hands Chart.js only 6- or 8-digit hex colours', async () => {
        const HEX = /^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/;
        const { created } = await loadWithSelection();
        const bad = [];
        created.forEach((chart, i) => {
            chart.config.data.datasets.forEach((ds) => {
                ['backgroundColor', 'borderColor'].forEach((key) => {
                    const value = ds[key];
                    if (typeof value === 'string' && !HEX.test(value)) {
                        bad.push(`chart ${i + 1} (${chart.config.type}), ${ds.label}, ${key}: ${value}`);
                    }
                });
            });
        });
        expect(bad, 'invalid hex colours:\n' + bad.join('\n')).toEqual([]);
    });

    it('colours each budget the same in the monthly and the cumulative chart', async () => {
        const { created } = await loadWithSelection();
        const [monthly, cumulative] = created;
        for (const name of ['Rent', 'Food', 'Transport']) {
            const m = monthly.config.data.datasets.find((d) => d.label === `${name} (2026)`);
            const c = cumulative.config.data.datasets.find((d) => d.label === `${name} 2026`);
            expect(m, `monthly current-year dataset for ${name}`).toBeDefined();
            expect(c, `cumulative current-year dataset for ${name}`).toBeDefined();
            expect(m.borderColor, `base colour of ${name}`).toBe(c.borderColor);
        }
    });
});
