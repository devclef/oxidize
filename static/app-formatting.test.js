// @vitest-environment jsdom
/**
 * Widget Builder formatting (R12): account balances use the shared money
 * formatter, balance preview x ticks show short dates, and the account
 * counter has the right singular/plural text.
 *
 * The real ui.js and app.js are evaluated as classic browser scripts. Only
 * fetch and Chart.js are stubbed; formatCurrency and the chart tick callbacks
 * under test are the shipped implementations.
 */
import { describe, it, expect, beforeAll, beforeEach, afterEach, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (file) => readFileSync(path.resolve(process.cwd(), file), 'utf8');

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

const RAW_TICK = '2026-11-19T00:00:00+01:00';
const ACCOUNT = {
    id: 'acc-1',
    name: 'Everyday',
    balance: '34250.5',
    currency: 'kr',
    account_type: 'asset'
};

let app;

beforeAll(() => {
    window.OXIDIZE_CONFIG = {
        accountTypes: ['asset'],
        autoFetchAccounts: false,
        timeRanges: ['30d']
    };
    globalThis.Chart = MockChart;
    HTMLCanvasElement.prototype.getContext = () => ({});

    (0, eval)(read('static/ui.js'));
    (0, eval)(read('static/app.js') + `
;window.__oxiApp = {
    fetchAccounts,
    renderChart,
    get balanceChart() { return balanceChart; },
    set chartErrorEl(el) { chartErrorEl = el; }
};`);
    app = window.__oxiApp;
});

beforeEach(() => {
    document.body.innerHTML = `
        <div id="app"></div>
        <span id="account-count"></span>
        <button id="toggle-accounts-btn" style="display: none"></button>
        <canvas id="balanceChart"></canvas>
        <div id="chart-error"></div>
        <div id="split-legend" style="display: none"><div id="legend-items"></div></div>
        <input type="radio" name="chart-mode" value="combined" checked>
        <input type="radio" name="chart-mode" value="split">
        <input type="radio" name="chart-type" value="line" checked>
    `;
    app.chartErrorEl = document.getElementById('chart-error');
});

afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
});

async function renderAccounts(accounts) {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({
        ok: true,
        json: async () => accounts
    }));
    await app.fetchAccounts();
}

function balanceElement() {
    return document.querySelector('.account-balance');
}

async function renderBalanceChart(mode) {
    document.querySelector(`input[name="chart-mode"][value="${mode}"]`).checked = true;
    await renderAccounts([ACCOUNT]);

    if (mode === 'split') {
        document.querySelector('.account-select').checked = true;
    }

    app.renderChart([{
        label: ACCOUNT.name,
        entries: { [RAW_TICK]: '34250.5' }
    }], 'balance');

    return app.balanceChart;
}

function tickText(chart) {
    const callback = chart.options.scales.x.ticks.callback;
    expect(callback).toBeTypeOf('function');
    const scale = {
        getLabelForValue(value) {
            expect(value).toBe(0);
            return RAW_TICK;
        }
    };
    return callback.call(scale, 0);
}

describe('Widget Builder account formatting (R12)', () => {
    it('renders a balance through OxiUI.formatCurrency with grouped thousands and two decimals', async () => {
        const formatSpy = vi.spyOn(window.OxiUI, 'formatCurrency');

        await renderAccounts([ACCOUNT]);

        expect(formatSpy).toHaveBeenCalledWith(34250.5);
        expect(window.OxiUI.formatCurrency(34250.5)).toBe('34,250.50');
        expect(balanceElement().textContent.trim()).toBe('kr34,250.50');
    });

    it('formats a negative balance and keeps the negative class', async () => {
        await renderAccounts([{ ...ACCOUNT, balance: '-1234.5' }]);

        expect(balanceElement().textContent.trim()).toBe('kr-1,234.50');
        expect(balanceElement().classList.contains('negative')).toBe(true);
    });

    it('shows the exact counter text for one and two accounts', async () => {
        await renderAccounts([ACCOUNT]);
        expect(document.getElementById('account-count').textContent).toBe('1 account');

        await renderAccounts([ACCOUNT, { ...ACCOUNT, id: 'acc-2', name: 'Savings' }]);
        expect(document.getElementById('account-count').textContent).toBe('2 accounts');
    });
});

describe('Widget Builder balance date ticks (R12)', () => {
    it('formats a combined balance chart tick as a short date', async () => {
        const chart = await renderBalanceChart('combined');
        const text = tickText(chart);

        expect(text).toBe(new Date(RAW_TICK).toLocaleDateString());
        expect(text).not.toContain('T00:00');
    });

    it('formats a split balance chart tick as a short date', async () => {
        const chart = await renderBalanceChart('split');
        const text = tickText(chart);

        expect(text).toBe(new Date(RAW_TICK).toLocaleDateString());
        expect(text).not.toContain('T00:00');
    });
});
