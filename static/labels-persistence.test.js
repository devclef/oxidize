// @vitest-environment jsdom
/**
 * Panel-choice persistence on the Spending Labels page (/labels):
 * the budget/period/label filters of the report panels survive a reload via
 * one localStorage key, stale values fall back to the markup defaults, and
 * bad stored JSON is ignored.
 */
import { describe, it, expect } from 'vitest';
import { JSDOM, VirtualConsole } from 'jsdom';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const html = readFileSync(path.resolve(root, 'static/labels.html'), 'utf8');
const ui = readFileSync(path.resolve(root, 'static/ui.js'), 'utf8');
const labelsUtils = readFileSync(path.resolve(root, 'static/labels-utils.js'), 'utf8');

const PANEL_CHOICES_KEY = 'oxidize.labels.panelChoices';

// The real page, minus only its external <script src> tags. The inline page
// script stays in the document and runs while JSDOM parses it; beforeParse
// supplies the local scripts, storage and browser stubs it expects.
const pageHtml = html.replace(
    /<script\b[^>]*\bsrc="[^"]*"[^>]*><\/script>/g,
    ''
);

describe('labels page panel persistence', () => {
    /**
     * Loads the actual labels.html in a fresh JSDOM with local ui.js and
     * labels-utils.js injected, a fetch mock for every report endpoint, and an
     * optional pre-seeded panel-choices value. Returns the DOM, the requested
     * URLs and any runtime errors seen while the page booted.
     */
    async function runPage({ saved, raw } = {}) {
        const fetched = [];
        const errors = [];
        const virtualConsole = new VirtualConsole(); // swallow jsdom noise
        const dom = new JSDOM(pageHtml, {
            url: 'http://localhost/labels',
            runScripts: 'dangerously',
            virtualConsole,
            beforeParse(win) {
                if (raw !== undefined) {
                    win.localStorage.setItem(PANEL_CHOICES_KEY, raw);
                } else if (saved !== undefined) {
                    win.localStorage.setItem(PANEL_CHOICES_KEY, JSON.stringify(saved));
                }
                win.addEventListener('error', (e) => errors.push(e.message));

                const json = (body) => Promise.resolve({
                    ok: true,
                    status: 200,
                    json: () => Promise.resolve(body),
                });
                win.fetch = (url) => {
                    const u = String(url);
                    fetched.push(u);
                    const pathname = new URL(u, 'http://localhost').pathname;
                    if (pathname === '/api/labels') {
                        return json([
                            { id: 'l1', name: 'Needs', description: '', color: '#111111', entries: [] },
                            { id: 'l2', name: 'Wants', description: '', color: '#222222', entries: [] },
                        ]);
                    }
                    if (pathname === '/api/categories/list') return json([]);
                    if (pathname === '/api/budgets/list') {
                        return json([
                            { id: 'b1', name: 'Food' },
                            { id: 'b2', name: 'Rent' },
                        ]);
                    }
                    if (pathname === '/api/labels/budget-composition') {
                        return json({ currency_symbol: '$', total: 0, labeled: 0, parts: [], by_category: [] });
                    }
                    if (pathname === '/api/labels/spend') return json([]);
                    if (pathname === '/api/labels/unlabeled-categories') {
                        return json({
                            currency_symbol: '$', total: 0, unlabeled: 0, uncategorized: 0, categories: [],
                        });
                    }
                    if (pathname === '/api/labels/transactions') {
                        return json({ currency_symbol: '$', count: 0, total: 0, transactions: [] });
                    }
                    return json({});
                };
                win.Chart = class {
                    constructor(el, config) {
                        this.el = el;
                        this.config = config;
                        this.options = (config && config.options) || {};
                    }
                    destroy() {}
                };

                // Stand in for the dropped <script src> tags, in page order.
                win.eval(ui);
                win.OxiUI.createPieChart = () => ({ destroy() {} });
                win.eval(labelsUtils);
            },
        });
        const win = dom.window;
        const doc = win.document;

        // Let the async reference-data and report loads settle.
        await new Promise((r) => setTimeout(r, 25));
        return { win, doc, fetched, errors };
    }

    it('A: restores saved choices into every panel control and loads their reports', async () => {
        const { doc, fetched } = await runPage({
            saved: {
                compBudget: 'Food',
                compPeriod: 'last-3m',
                trendPeriod: 'last-6m',
                trendBudget: 'Rent',
                trendIncludeUnlabeled: false,
                txLabel: 'l2',
                txPeriod: 'ytd',
                txBudget: 'Food',
                txUnbudgeted: true,
                unlabeledBudget: 'Rent',
                unlabeledPeriod: 'last-month',
            },
        });

        expect(doc.getElementById('comp-budget').value).toBe('Food');
        expect(doc.getElementById('comp-period').value).toBe('last-3m');
        expect(doc.getElementById('trend-period').value).toBe('last-6m');
        expect(doc.getElementById('trend-budget').value).toBe('Rent');
        expect(doc.getElementById('trend-include-unlabeled').checked).toBe(false);
        expect(doc.getElementById('tx-label').value).toBe('l2');
        expect(doc.getElementById('tx-period').value).toBe('ytd');
        expect(doc.getElementById('tx-budget').value).toBe('Food');
        expect(doc.getElementById('tx-unbudgeted').checked).toBe(true);
        expect(doc.getElementById('unlabeled-budget').value).toBe('Rent');
        expect(doc.getElementById('unlabeled-period').value).toBe('last-month');

        expect(fetched.some((u) =>
            u.startsWith('/api/labels/budget-composition?budget=Food'))).toBe(true);
        expect(fetched.some((u) =>
            u.startsWith('/api/labels/transactions?') && u.includes('label=l2'))).toBe(true);
    });

    it('B: ignores saved choices that no longer exist and keeps the defaults', async () => {
        const { doc, fetched } = await runPage({
            saved: {
                compBudget: 'Gone',
                txLabel: 'deleted-id',
                txBudget: 'Gone',
                unlabeledBudget: 'Gone',
            },
        });

        expect(doc.getElementById('comp-budget').value).toBe('');
        expect(doc.getElementById('tx-label').value).toBe('');
        expect(doc.getElementById('tx-budget').value).toBe('');
        expect(doc.getElementById('unlabeled-budget').value).toBe('');
        expect(fetched.some((u) =>
            u.includes('/api/labels/budget-composition'))).toBe(false);
        expect(fetched.some((u) =>
            u.includes('/api/labels/transactions'))).toBe(false);
    });

    it('C: writes the single panel-choices key when a control changes', async () => {
        const { win, doc } = await runPage();
        const period = doc.getElementById('tx-period');
        period.value = 'last-6m';
        period.dispatchEvent(new win.Event('change', { bubbles: true }));

        expect(win.localStorage.length).toBe(1);
        expect(win.localStorage.key(0)).toBe(PANEL_CHOICES_KEY);
        expect(JSON.parse(win.localStorage.getItem(PANEL_CHOICES_KEY))).toEqual({
            unlabeledBudget: '',
            unlabeledPeriod: 'this-month',
            compBudget: '',
            compPeriod: 'this-month',
            trendPeriod: 'last-3m',
            trendBudget: '',
            txLabel: '',
            txPeriod: 'last-6m',
            txBudget: '',
            trendIncludeUnlabeled: true,
            txUnbudgeted: false,
        });
    });

    it('D: tolerates bad JSON in the saved choices and uses the defaults', async () => {
        const { doc, errors } = await runPage({ raw: '{not valid json' });

        expect(errors).toEqual([]);
        expect(doc.getElementById('error-container').style.display).toBe('none');
        expect(doc.getElementById('comp-budget').value).toBe('');
        expect(doc.getElementById('comp-period').value).toBe('this-month');
        expect(doc.getElementById('trend-period').value).toBe('last-3m');
        expect(doc.getElementById('trend-budget').value).toBe('');
        expect(doc.getElementById('trend-include-unlabeled').checked).toBe(true);
        expect(doc.getElementById('tx-label').value).toBe('');
        expect(doc.getElementById('tx-period').value).toBe('this-month');
        expect(doc.getElementById('tx-budget').value).toBe('');
        expect(doc.getElementById('tx-unbudgeted').checked).toBe(false);
        expect(doc.getElementById('unlabeled-budget').value).toBe('');
        expect(doc.getElementById('unlabeled-period').value).toBe('this-month');
    });
});
