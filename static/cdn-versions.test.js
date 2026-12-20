// @vitest-environment jsdom
/**
 * CDN scripts load by an exact version that exists (issue #101).
 *
 * A bare major (d3@7) resolves to whatever the CDN serves and a version
 * that is not published (interactjs@1.19.0) 404s — either breaks the page.
 * File-reading test over every static page: each <script src> that points
 * at cdn.jsdelivr.net must name a full x.y.z in its package segment, and
 * the known-bad interactjs@1.19.0 must not appear in any page.
 */
import { describe, it, expect } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';

const read = (f) => readFileSync(path.resolve(process.cwd(), f), 'utf8');
const pages = readdirSync(path.resolve(process.cwd(), 'static')).filter(f => f.endsWith('.html'));

const EXACT_VERSION = /^\d+\.\d+\.\d+(?:-|$)/;

// Every <script src> value that points at cdn.jsdelivr.net.
function cdnScripts(html) {
    const out = [];
    const re = /<script[^>]*\ssrc\s*=\s*["']([^"']*cdn\.jsdelivr\.net[^"']*)["']/gi;
    let m;
    while ((m = re.exec(html)) !== null) out.push(m[1]);
    return out;
}

// The version named in a jsDelivr URL: the text after the last '@' of the
// first path segment that carries one (the package segment).
function namedVersion(url) {
    const afterHost = url.slice(url.indexOf('cdn.jsdelivr.net') + 'cdn.jsdelivr.net'.length);
    const segment = afterHost.split('/').filter(Boolean).find((s) => s.includes('@'));
    if (!segment) return null;
    return segment.slice(segment.lastIndexOf('@') + 1);
}

describe('every jsDelivr script names an exact version', () => {
    it('the pages carry jsDelivr scripts', () => {
        expect(pages.length).toBeGreaterThan(0);
        const all = pages.flatMap((p) => cdnScripts(read(`static/${p}`)));
        expect(all.length).toBeGreaterThan(0);
    });

    it('each jsDelivr script pins a full x.y.z', () => {
        for (const page of pages) {
            for (const url of cdnScripts(read(`static/${page}`))) {
                const v = namedVersion(url);
                expect(v, `${page}: ${url} names no version in the package segment`).toMatch(EXACT_VERSION);
            }
        }
    });
});

describe('the known-bad CDN version is gone', () => {
    it('no page references interactjs@1.19.0', () => {
        for (const page of pages) {
            expect(read(`static/${page}`), page).not.toContain('interactjs@1.19.0');
        }
    });
});
