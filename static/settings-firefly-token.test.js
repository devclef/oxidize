// @vitest-environment jsdom
/**
 * Firefly token handling on the /settings page, with fetch mocked (issue
 * #88, spec 02-firefly-credentials-hardening R2.1-R2.4):
 *
 * - The token never arrives from the API; the page only learns that one is
 *   saved (firefly_token_set) and a short hint (firefly_token_hint). The
 *   field stays empty and the placeholder tells the user a token is saved.
 * - Saving with an empty field must not send firefly_token at all, so a
 *   plain settings save cannot wipe the saved token; a typed value is sent
 *   trimmed.
 * - "Test connection" with an empty field tests the saved/env token
 *   server-side (no token key in the request); a typed value is sent
 *   trimmed.
 * - "Use the environment token" PATCHes { firefly_token_clear: true }.
 */
import { describe, it, expect, afterEach } from 'vitest';
import { JSDOM, VirtualConsole } from 'jsdom';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const root = process.cwd();
const html = readFileSync(path.resolve(root, 'static/settings.html'), 'utf8');

/** The shape GET /api/settings answers with (no firefly_token: the
 *  backend keeps the token; see issue #88 / R1). */
function defaultSettings(overrides = {}) {
    return {
        firefly_url: 'https://firefly.example.com/api',
        firefly_token_set: false,
        firefly_token_hint: null,
        account_type_options: ['asset_account', 'expense_account'],
        account_types: ['asset_account'],
        auto_fetch_accounts: false,
        cache_ttl: 300,
        time_ranges: ['7d', '30d'],
        default_time_range: '7d',
        monthly_summary_enabled: true,
        reimbursements_enabled: true,
        budget_comparison_enabled: true,
        avg_cost_enabled: true,
        labels_enabled: true,
        server: {
            host: '127.0.0.1',
            port: 8080,
            data_dir: '/tmp/oxidize-test-data',
            log_level: 'info',
        },
        ...overrides,
    };
}

const openDoms = [];

afterEach(() => {
    // Tear the windows down so the pages' flash() timers cannot outlive
    // the test that created them.
    for (const dom of openDoms) dom.window.close();
    openDoms.length = 0;
});

/**
 * Loads the real settings page into a fresh, isolated JSDOM window with
 * window.fetch stubbed in beforeParse, so the stub exists before the
 * page's inline script runs loadSettings(). The external scripts
 * (/static/theme.js, /static/ui.js) are not fetched by jsdom; the page's
 * OxiUI toast call is guarded (window.OxiUI check), so the page runs
 * without them. Every fetch call is recorded as { url, method, body }.
 * A fresh JSDOM per test keeps listeners and state from one test from
 * leaking into the next.
 */
async function loadPage(settingsOverrides = {}) {
    const settings = defaultSettings(settingsOverrides);
    const calls = [];
    const virtualConsole = new VirtualConsole(); // swallow jsdom noise
    const dom = new JSDOM(html, {
        url: 'http://localhost/settings',
        runScripts: 'dangerously',
        virtualConsole,
        beforeParse(window) {
            window.fetch = (url, options = {}) => {
                const method = (options.method || 'GET').toUpperCase();
                calls.push({
                    url: String(url),
                    method,
                    body: options.body === undefined ? null : JSON.parse(options.body),
                });
                const u = String(url);
                if (u === '/api/settings' && method === 'GET') {
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve(settings),
                    });
                }
                if (u === '/api/settings' && method === 'PATCH') {
                    return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
                }
                if (u === '/api/settings/test-firefly') {
                    return Promise.resolve({
                        ok: true,
                        json: () => Promise.resolve({ ok: true, message: 'Connection successful.' }),
                    });
                }
                return Promise.resolve({ ok: true, json: () => Promise.resolve({}) });
            };
        },
    });
    openDoms.push(dom);
    // The inline script already ran during parsing; let its loadSettings()
    // promise chain settle before handing the page back.
    await new Promise((r) => setTimeout(r, 20));
    return { doc: dom.window.document, win: dom.window, calls };
}

const settle = () => new Promise((r) => setTimeout(r, 20));

const callFor = (calls, url, method) =>
    calls.find((c) => c.url === url && c.method === method);

describe('settings page Firefly token (loaded state)', () => {
    it('keeps the token field empty and shows the hint in the placeholder when a token is saved', async () => {
        const { doc } = await loadPage({ firefly_token_set: true, firefly_token_hint: 'abcd' });
        const token = doc.getElementById('firefly-token');
        expect(token, '#firefly-token must exist').not.toBeNull();
        expect(token.value).toBe('');
        expect(token.placeholder).toContain('abcd');
        expect(token.placeholder).toContain('leave blank to keep');
    });

    it('offers the environment-token button only while a token is saved', async () => {
        const saved = await loadPage({ firefly_token_set: true, firefly_token_hint: 'abcd' });
        const clearSaved = saved.doc.getElementById('firefly-clear-token');
        expect(clearSaved, '#firefly-clear-token must exist').not.toBeNull();
        expect(clearSaved.hidden).toBe(false);

        const none = await loadPage({ firefly_token_set: false, firefly_token_hint: null });
        const clearNone = none.doc.getElementById('firefly-clear-token');
        expect(clearNone, '#firefly-clear-token must exist').not.toBeNull();
        expect(clearNone.hidden).toBe(true);
    });

    it('still says a token is saved when the API sends no hint', async () => {
        const { doc } = await loadPage({ firefly_token_set: true, firefly_token_hint: null });
        const token = doc.getElementById('firefly-token');
        expect(token.value).toBe('');
        expect(token.placeholder).toContain('leave blank to keep');
        expect(token.placeholder).not.toContain('JWT access token');
    });

    it('starts empty with the default placeholder when no token is saved', async () => {
        const { doc } = await loadPage({ firefly_token_set: false, firefly_token_hint: null });
        const token = doc.getElementById('firefly-token');
        expect(token.value).toBe('');
        expect(token.placeholder).toBe('JWT access token');
    });
});

describe('settings page Firefly token (save)', () => {
    it('omits firefly_token from the PATCH body when the field is empty', async () => {
        const { doc, calls } = await loadPage();
        doc.getElementById('firefly-token').value = '';
        doc.getElementById('firefly-save').click();
        await settle();
        const patch = callFor(calls, '/api/settings', 'PATCH');
        expect(patch, 'save must PATCH /api/settings').toBeDefined();
        expect(patch.body).not.toHaveProperty('firefly_token');
    });

    it('sends a typed token trimmed in the PATCH body', async () => {
        const { doc, calls } = await loadPage();
        doc.getElementById('firefly-token').value = ' tok123 ';
        doc.getElementById('firefly-save').click();
        await settle();
        const patch = callFor(calls, '/api/settings', 'PATCH');
        expect(patch, 'save must PATCH /api/settings').toBeDefined();
        expect(patch.body.firefly_token).toBe('tok123');
    });
});

describe('settings page Firefly token (test connection)', () => {
    it('omits token from the POST body when the field is empty', async () => {
        const { doc, calls } = await loadPage();
        doc.getElementById('firefly-token').value = '';
        doc.getElementById('firefly-test').click();
        await settle();
        const post = callFor(calls, '/api/settings/test-firefly', 'POST');
        expect(post, 'test must POST /api/settings/test-firefly').toBeDefined();
        expect(post.body).not.toHaveProperty('token');
    });

    it('sends a typed token trimmed in the POST body', async () => {
        const { doc, calls } = await loadPage();
        doc.getElementById('firefly-token').value = ' tok999 ';
        doc.getElementById('firefly-test').click();
        await settle();
        const post = callFor(calls, '/api/settings/test-firefly', 'POST');
        expect(post, 'test must POST /api/settings/test-firefly').toBeDefined();
        expect(post.body.token).toBe('tok999');
    });
});

describe('settings page Firefly token (clear)', () => {
    it('PATCHes firefly_token_clear when the environment-token button is clicked', async () => {
        const { doc, calls } = await loadPage({ firefly_token_set: true, firefly_token_hint: 'abcd' });
        const clear = doc.getElementById('firefly-clear-token');
        expect(clear, '#firefly-clear-token must exist').not.toBeNull();
        clear.click();
        await settle();
        const patch = callFor(calls, '/api/settings', 'PATCH');
        expect(patch, 'clear must PATCH /api/settings').toBeDefined();
        expect(patch.body).toEqual({ firefly_token_clear: true });
    });
});