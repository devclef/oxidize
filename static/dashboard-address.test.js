// @vitest-environment jsdom
/**
 * Dashboard address behaviour for issue #107:
 *  - a valid ?d= id wins over the stored dashboard
 *  - an unknown or missing id falls back to the stored dashboard,
 *    then to the first dashboard
 *  - switchDashboard(id) pushes ?d=<id> and renames the nav button
 *  - popstate switches dashboards without pushing a history entry
 *
 * dashboard.js is a classic script, so the real shipped file is evaluated
 * once with fetch stubbed (same approach as exclusions.test.js). The page's
 * DOMContentLoaded bootstrap is skipped so each test drives loadDashboards
 * and switchDashboard directly.
 */
import { describe, it, expect, beforeAll, beforeEach, afterEach, vi } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const dashboardSource = readFileSync(path.resolve(process.cwd(), 'static/dashboard.js'), 'utf8');
const DASHBOARDS = [
    { id: 'dash_a', name: 'Alpha' },
    { id: 'dash_b', name: 'Beta' },
    { id: 'dash_c', name: 'Gamma' }
];

beforeAll(() => {
    window.OXIDIZE_CONFIG = { accountTypes: [], autoFetchAccounts: false };
    // Keep the page bootstrap out of the tests; the popstate listener and all
    // dashboard functions still load normally.
    const originalAdd = document.addEventListener;
    document.addEventListener = function (type, ...args) {
        if (type === 'DOMContentLoaded') return;
        return originalAdd.call(document, type, ...args);
    };
    (0, eval)(dashboardSource + `
;window.__oxiDashAddress = {
    loadDashboards,
    switchDashboard,
    get currentDashboardId() { return currentDashboardId; },
    reset() {
        dashboardsCache = [];
        currentDashboardId = null;
        dashboardDates = { start: null, end: null };
        dashboardExclusions = { categories: [], budgets: [] };
    }
};`);
    document.addEventListener = originalAdd;
});

beforeEach(() => {
    window.__oxiDashAddress.reset();
    localStorage.clear();
    document.body.innerHTML = `
        <button id="nav-dashboard-btn">Dashboard <svg></svg></button>
        <div id="nav-dropdown-menu">
            <div id="nav-dashboard-list"></div>
        </div>
        <h1 id="dashboard-title">Dashboard</h1>`;
    window.history.replaceState(null, '', '/dashboard');
    window.fetch = vi.fn(async () => ({ ok: true, json: async () => DASHBOARDS }));
    // switchDashboard renders the page; the address logic under test does not
    // depend on chart rendering or dashboard date loading.
    window.renderDashboard = vi.fn(async () => {});
    window.loadDashboardDates = vi.fn(async () => {});
    window.populateDashboardDateInputs = vi.fn();
});

afterEach(() => {
    vi.restoreAllMocks();
});

function currentId() {
    return window.__oxiDashAddress.currentDashboardId;
}

function navLabel() {
    return document.getElementById('nav-dashboard-btn').childNodes[0].textContent;
}

function activeNavNames() {
    return Array.from(document.querySelectorAll('#nav-dashboard-list .active'))
        .map(item => item.textContent);
}

describe('dashboard address selection', () => {
    it('prefers a valid ?d= id over the stored dashboard', async () => {
        localStorage.setItem('oxidize_current_dashboard', 'dash_b');
        window.history.replaceState(null, '', '/dashboard?d=dash_c');

        await window.__oxiDashAddress.loadDashboards();

        expect(currentId()).toBe('dash_c');
        expect(navLabel()).toBe('Gamma ');
        expect(activeNavNames()).toEqual(['Gamma']);
    });

    it('writes the selected dashboard into the initial history entry', async () => {
        localStorage.setItem('oxidize_current_dashboard', 'dash_b');
        const replaceState = vi.spyOn(window.history, 'replaceState');

        await window.__oxiDashAddress.loadDashboards();

        expect(replaceState).toHaveBeenCalledWith(null, '', '/dashboard?d=dash_b');
    });

    it('falls back to the stored dashboard when ?d= is unknown', async () => {
        localStorage.setItem('oxidize_current_dashboard', 'dash_b');
        window.history.replaceState(null, '', '/dashboard?d=missing');

        await window.__oxiDashAddress.loadDashboards();

        expect(currentId()).toBe('dash_b');
        expect(navLabel()).toBe('Beta ');
        expect(activeNavNames()).toEqual(['Beta']);
    });

    it('falls back to the first dashboard when ?d= is unknown and nothing is stored', async () => {
        window.history.replaceState(null, '', '/dashboard?d=missing');

        await window.__oxiDashAddress.loadDashboards();

        expect(currentId()).toBe('dash_a');
        expect(navLabel()).toBe('Alpha ');
        expect(activeNavNames()).toEqual(['Alpha']);
    });
});

describe('dashboard address navigation', () => {
    it('switchDashboard(id) pushes ?d=<id> and renames the nav button', async () => {
        window.history.replaceState(null, '', '/dashboard?d=dash_a');
        await window.__oxiDashAddress.loadDashboards();
        const pushState = vi.spyOn(window.history, 'pushState');

        await window.__oxiDashAddress.switchDashboard('dash_b');

        expect(pushState).toHaveBeenCalledTimes(1);
        expect(pushState.mock.calls[0][2]).toBe('/dashboard?d=dash_b');
        expect(currentId()).toBe('dash_b');
        expect(navLabel()).toBe('Beta ');
        expect(activeNavNames()).toEqual(['Beta']);
        expect(localStorage.getItem('oxidize_current_dashboard')).toBe('dash_b');
        expect(window.renderDashboard).toHaveBeenCalled();
    });

    it('popstate switches dashboard without pushing a history entry', async () => {
        window.history.replaceState(null, '', '/dashboard?d=dash_a');
        await window.__oxiDashAddress.loadDashboards();
        window.history.pushState(null, '', '/dashboard?d=dash_c');
        const pushState = vi.spyOn(window.history, 'pushState');

        window.dispatchEvent(new PopStateEvent('popstate'));
        await vi.waitFor(() => expect(currentId()).toBe('dash_c'));

        expect(pushState).not.toHaveBeenCalled();
        expect(navLabel()).toBe('Gamma ');
        expect(activeNavNames()).toEqual(['Gamma']);
    });
});
