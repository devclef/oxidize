// @vitest-environment jsdom
/**
 * Remembered selections on /budget-comparison and /avg-cost (issue #108):
 *
 * - A selection saved in the page's localStorage key is restored on load:
 *   the matching budget checkboxes are ticked (Avg Cost also restores
 *   accounts, the calc mode and the months), and the report request is
 *   issued without any click.
 * - Saved names/ids the fetched lists no longer contain are ignored and
 *   never requested.
 * - With nothing saved the page issues no report request, as before.
 * - Changing a checkbox, the mode radio or the months select updates the
 *   page's single localStorage key.
 * - Budget checkboxes render in name order even when /api/budgets/list
 *   returns them unsorted.
 *
 * Pages are loaded the same way as budget-comparison-colors.test.js: the
 * real HTML is read, ui.js is inlined (jsdom does not fetch external
 * <script src>), and window.fetch is stubbed in beforeParse. Saved
 * selections are seeded into localStorage in beforeParse, before the page
 * scripts run.
 */
import { describe, it, expect, afterEach } from 'vitest';
import { JSDOM, VirtualConsole } from 'jsdom';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const uiSrc = readFileSync(path.resolve(root, 'static/ui.js'), 'utf8');
const comparisonSrc = readFileSync(path.resolve(root, 'static/budget-comparison.html'), 'utf8');
const avgCostSrc = readFileSync(path.resolve(root, 'static/avg-cost.html'), 'utf8');

const BC_KEY = 'oxidize.budget-comparison';
const AC_KEY = 'oxidize.avg-cost';

const BUDGETS = [
    { id: 'b1', name: 'Rent' },
    { id: 'b2', name: 'Food' },
    { id: 'b3', name: 'Transport' },
];

// Returned unsorted on purpose: the pages must render budgets in name
// order (R9.3) no matter what order the API uses.
const BUDGETS_UNSORTED = [
    { id: 'b3', name: 'Transport' },
    { id: 'b1', name: 'Rent' },
    { id: 'b2', name: 'Food' },
];

const ACCOUNTS_BY_TYPE = {
    asset: [{ id: 'a1', name: 'Checking' }],
    cash: [{ id: 'a2', name: 'Savings' }],
};

const openDoms = [];

afterEach(() => {
    for (const dom of openDoms) dom.window.close();
    openDoms.length = 0;
});

const settle = () => new Promise((r) => setTimeout(r, 50));

/**
 * Loads one of the real pages into a fresh, isolated JSDOM window with
 * fetch mocked. `saved` seeds the page's localStorage key before the
 * page scripts run (omit it to simulate a first visit). Every request
 * the page makes is recorded in `calls`.
 */
async function loadPage(pageSrc, url, { saved, budgets = BUDGETS, storageKey } = {}) {
    const html = pageSrc.replace(
        '<script src="/static/ui.js"></script>',
        `<script>${uiSrc}</script>`
    );
    const calls = [];
    const virtualConsole = new VirtualConsole(); // swallow jsdom noise

    const dom = new JSDOM(html, {
        url,
        runScripts: 'dangerously',
        virtualConsole,
        beforeParse(window) {
            window.OXIDIZE_CONFIG = { accountTypes: ['asset', 'cash'] };
            if (storageKey && saved !== undefined) {
                window.localStorage.setItem(storageKey, JSON.stringify(saved));
            }
            window.fetch = (input) => {
                const u = String(input);
                calls.push(u);
                if (u.startsWith('/api/budgets/list')) {
                    return Promise.resolve({ ok: true, json: () => Promise.resolve(budgets) });
                }
                if (u.startsWith('/api/accounts')) {
                    const type = new URL(u, 'http://localhost').searchParams.get('type');
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve(ACCOUNTS_BY_TYPE[type] || []),
                    });
                }
                if (u.startsWith('/api/budgets/comparison')) {
                    return Promise.resolve({ ok: true, json: () => Promise.resolve([]) });
                }
                if (u.startsWith('/api/budgets/avg-cost')) {
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve({ budgets: [], months_count: 3 }),
                    });
                }
                return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
            };
        },
    });
    openDoms.push(dom);
    // DOMContentLoaded -> loadBudgets()/loadAccounts() -> fetch; let it settle.
    await settle();
    return { doc: dom.window.document, win: dom.window, calls };
}

/** The budget checkbox data-names in DOM order. */
function budgetOrder(doc, selector) {
    return Array.from(doc.querySelectorAll(selector), (cb) => cb.dataset.name);
}

/** The checked budget checkbox data-names in DOM order. */
function checkedBudgets(doc, selector) {
    return Array.from(doc.querySelectorAll(selector + ':checked'), (cb) => cb.dataset.name);
}

/** The checked account checkbox values in DOM order. */
function checkedAccounts(doc) {
    return Array.from(doc.querySelectorAll('.account-cb:checked'), (cb) => cb.value);
}

function reportCalls(calls, prefix) {
    return calls.filter((u) => u.startsWith(prefix));
}

function paramsOf(url) {
    return new URL(url, 'http://localhost').searchParams;
}

describe('Budget Comparison remembers its selection (issue #108)', () => {
    it('restores a saved selection and loads the report without any click', async () => {
        const { doc, calls } = await loadPage(comparisonSrc, 'http://localhost/budget-comparison', {
            storageKey: BC_KEY,
            saved: { selected: ['Food', 'Rent'] },
        });
        expect(checkedBudgets(doc, '.budget-checkbox')).toEqual(['Food', 'Rent']);
        const comparisons = reportCalls(calls, '/api/budgets/comparison');
        expect(comparisons).toHaveLength(1);
        const params = paramsOf(comparisons[0]);
        expect(params.getAll('budget_names')).toEqual(['Food', 'Rent']);
    });

    it('ignores saved budget names the list no longer contains', async () => {
        const { doc, calls } = await loadPage(comparisonSrc, 'http://localhost/budget-comparison', {
            storageKey: BC_KEY,
            saved: { selected: ['Food', 'Ghost Budget'] },
        });
        expect(checkedBudgets(doc, '.budget-checkbox')).toEqual(['Food']);
        const comparisons = reportCalls(calls, '/api/budgets/comparison');
        expect(comparisons).toHaveLength(1);
        const params = paramsOf(comparisons[0]);
        expect(params.getAll('budget_names')).toEqual(['Food']);
        expect(comparisons[0]).not.toContain('Ghost');
    });

    it('issues no report request when nothing is saved', async () => {
        const { doc, calls } = await loadPage(comparisonSrc, 'http://localhost/budget-comparison', {
            storageKey: BC_KEY,
        });
        expect(checkedBudgets(doc, '.budget-checkbox')).toEqual([]);
        expect(reportCalls(calls, '/api/budgets/comparison')).toEqual([]);
    });

    it('updates its single localStorage key when a checkbox changes', async () => {
        const { doc, win } = await loadPage(comparisonSrc, 'http://localhost/budget-comparison', {
            storageKey: BC_KEY,
        });
        const byName = {};
        doc.querySelectorAll('.budget-checkbox').forEach((cb) => { byName[cb.dataset.name] = cb; });

        byName.Food.checked = true;
        byName.Food.dispatchEvent(new win.Event('change', { bubbles: true }));
        await settle();
        expect(JSON.parse(win.localStorage.getItem(BC_KEY))).toEqual({ selected: ['Food'] });

        byName.Transport.checked = true;
        byName.Transport.dispatchEvent(new win.Event('change', { bubbles: true }));
        await settle();
        expect(JSON.parse(win.localStorage.getItem(BC_KEY))).toEqual({ selected: ['Food', 'Transport'] });
        expect(win.localStorage.length).toBe(1);
    });

    it('renders the budget checkboxes in name order when the API returns them unsorted', async () => {
        const { doc } = await loadPage(comparisonSrc, 'http://localhost/budget-comparison', {
            storageKey: BC_KEY,
            budgets: BUDGETS_UNSORTED,
        });
        expect(budgetOrder(doc, '.budget-checkbox')).toEqual(['Food', 'Rent', 'Transport']);
    });
});

describe('Avg Cost remembers its selection (issue #108)', () => {
    it('restores budgets, accounts, mode and months and computes without any click', async () => {
        const { doc, calls } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
            saved: {
                budget_names: ['Food'],
                account_ids: ['a2'],
                mode: 'last_n_months',
                months: '3',
            },
        });
        expect(checkedBudgets(doc, '.budget-cb')).toEqual(['Food']);
        expect(checkedAccounts(doc)).toEqual(['a2']);
        expect(doc.querySelector('input[name="calc-mode"]:checked').value).toBe('last_n_months');
        expect(doc.getElementById('months-select').value).toBe('3');
        expect(doc.getElementById('months-field').style.display).toBe('flex');

        const reports = reportCalls(calls, '/api/budgets/avg-cost');
        expect(reports).toHaveLength(1);
        const params = paramsOf(reports[0]);
        expect(params.getAll('budget_names')).toEqual(['Food']);
        expect(params.get('mode')).toBe('last_n_months');
        expect(params.get('months')).toBe('3');
        expect(params.get('account_ids')).toBe('a2');
        expect(params.getAll('month')).toEqual([]);
    });

    it('restores the previous-year mode and shows the month navigation', async () => {
        const { doc, calls } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
            saved: { budget_names: ['Rent'], mode: 'previous_year_same_month' },
        });
        expect(doc.querySelector('input[name="calc-mode"]:checked').value).toBe('previous_year_same_month');
        expect(doc.getElementById('month-nav-field').style.display).toBe('flex');
        expect(doc.getElementById('months-field').style.display).toBe('none');
        const reports = reportCalls(calls, '/api/budgets/avg-cost');
        expect(reports).toHaveLength(1);
        const params = paramsOf(reports[0]);
        expect(params.get('mode')).toBe('previous_year_same_month');
        expect(params.get('month')).toBeTruthy();
        expect(params.get('year')).toBeTruthy();
    });

    it('ignores saved budgets and accounts the lists no longer contain', async () => {
        const { doc, calls } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
            saved: {
                budget_names: ['Food', 'Ghost Budget'],
                account_ids: ['a2', 'ghost-account'],
            },
        });
        expect(checkedBudgets(doc, '.budget-cb')).toEqual(['Food']);
        expect(checkedAccounts(doc)).toEqual(['a2']);
        const reports = reportCalls(calls, '/api/budgets/avg-cost');
        expect(reports).toHaveLength(1);
        const params = paramsOf(reports[0]);
        expect(params.getAll('budget_names')).toEqual(['Food']);
        expect(params.get('account_ids')).toBe('a2');
        expect(reports[0]).not.toContain('Ghost');
        expect(reports[0]).not.toContain('ghost');
    });

    it('issues no report request when nothing is saved', async () => {
        const { doc, calls } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
        });
        expect(checkedBudgets(doc, '.budget-cb')).toEqual([]);
        expect(reportCalls(calls, '/api/budgets/avg-cost')).toEqual([]);
    });

    it('updates its single localStorage key on checkbox, mode and months changes', async () => {
        const { doc, win } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
        });
        const fire = (el, type = 'change') => {
            el.dispatchEvent(new win.Event(type, { bubbles: true }));
        };

        const food = Array.from(doc.querySelectorAll('.budget-cb'))
            .find((cb) => cb.dataset.name === 'Food');
        food.checked = true;
        fire(food);
        await settle();
        expect(JSON.parse(win.localStorage.getItem(AC_KEY)).budget_names).toEqual(['Food']);

        const savings = doc.querySelector('.account-cb[value="a2"]');
        savings.checked = true;
        fire(savings);
        await settle();
        expect(JSON.parse(win.localStorage.getItem(AC_KEY)).account_ids).toEqual(['a2']);

        const prevYearRadio = doc.getElementById('mode-prev-year');
        prevYearRadio.checked = true;
        fire(prevYearRadio);
        await settle();
        expect(JSON.parse(win.localStorage.getItem(AC_KEY)).mode).toBe('previous_year_same_month');

        const monthsSelect = doc.getElementById('months-select');
        monthsSelect.value = '9';
        fire(monthsSelect);
        await settle();
        expect(JSON.parse(win.localStorage.getItem(AC_KEY))).toEqual({
            budget_names: ['Food'],
            account_ids: ['a2'],
            mode: 'previous_year_same_month',
            months: '9',
        });
        expect(win.localStorage.length).toBe(1);
    });

    it('renders the budget checkboxes in name order when the API returns them unsorted', async () => {
        const { doc } = await loadPage(avgCostSrc, 'http://localhost/avg-cost', {
            storageKey: AC_KEY,
            budgets: BUDGETS_UNSORTED,
        });
        expect(budgetOrder(doc, '.budget-cb')).toEqual(['Food', 'Rent', 'Transport']);
    });
});