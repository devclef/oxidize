// @vitest-environment jsdom
/**
 * Dashboard and settings phone layout (issue #106).
 *
 * Reads the real stylesheet through CSSOM: phone declarations must live in
 * the 600px media query, and the same declarations must stay out of the
 * base rules that apply above that width.
 */
import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { JSDOM } from 'jsdom';

const css = readFileSync(path.resolve(process.cwd(), 'static/style.css'), 'utf8');
const dom = new JSDOM(`<!doctype html><style>${css}</style>`);
const { CSSRule } = dom.window;
const topLevelRules = [...dom.window.document.styleSheets[0].cssRules];

const phoneBlocks = topLevelRules.filter(
    (rule) => rule.type === CSSRule.MEDIA_RULE && rule.conditionText === '(max-width: 600px)'
);
const phoneRules = phoneBlocks.length === 1 ? [...phoneBlocks[0].cssRules] : [];
const baseRules = topLevelRules.filter((rule) => rule.type === CSSRule.STYLE_RULE);

function selectorsFor(rule) {
    return rule.selectorText.split(',').map((selector) => selector.trim());
}

function declarationsFor(rules, selector, property) {
    return rules
        .filter((rule) => selectorsFor(rule).includes(selector))
        .map((rule) => rule.style.getPropertyValue(property))
        .filter((value) => value !== '');
}

describe('phone layout at 600px', () => {
    it('isolates exactly one max-width 600px block', () => {
        expect(phoneBlocks).toHaveLength(1);
    });

    it.each([
        '.dashboard-header-right',
        '.dashboard-date-range',
        '.setting-checks',
    ])('%s wraps inside the phone block', (selector) => {
        expect(declarationsFor(phoneRules, selector, 'flex-wrap')).toContain('wrap');
    });

    it('lets the dashboard date inputs shrink', () => {
        expect(
            declarationsFor(
                phoneRules,
                '.dashboard-date-range input[type="date"]',
                'min-width'
            )
        ).toContain('0px');
    });

    it('uses a wrapping flex row for settings checks', () => {
        expect(declarationsFor(phoneRules, '.setting-checks', 'display')).toContain('flex');
        expect(declarationsFor(phoneRules, '.setting-checks', 'flex-wrap')).toContain('wrap');
    });
});

describe('base layout above 600px', () => {
    it.each([
        ['.dashboard-header-right', 'flex-wrap', 'wrap'],
        ['.dashboard-date-range', 'flex-wrap', 'wrap'],
        ['.dashboard-date-range input[type="date"]', 'min-width', '0px'],
        ['.setting-checks', 'display', 'flex'],
        ['.setting-checks', 'flex-wrap', 'wrap'],
    ])('%s does not carry the phone %s: %s', (selector, property, value) => {
        expect(declarationsFor(baseRules, selector, property)).not.toContain(value);
    });
});
