import { describe, expect, it } from 'vitest';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const read = (file) => readFileSync(path.resolve(process.cwd(), file), 'utf8');

const sources = {
    'static/app.js': read('static/app.js'),
    'static/dashboard.js': read('static/dashboard.js')
};

// Representative diagnostics around the cleaned chart paths. These must
// survive the removal of the data logs.
const preservedDiagnostics = {
    'static/app.js': [
        "console.warn('No earned/spent data returned from API');",
        "console.warn('No net worth data returned from API');",
        "console.warn('No history data returned from API');",
        "console.warn('No labels found in chart data');",
        "console.error('Fetch chart error:', error);"
    ],
    'static/dashboard.js': [
        "console.error('Failed to load exclusion options:', e);",
        "console.error('runLimited: an item failed:', e);",
        "console.warn('Failed to fetch comparison data:', e);",
        "console.error('Error rendering widget chart:', error);",
        "console.error('Failed to refresh widget:', e);"
    ]
};

describe('browser console logging', () => {
    it.each(Object.keys(sources))('%s has no console.log or console.debug calls', (file) => {
        const dataLogs = sources[file]
            .split('\n')
            .filter(line => line.includes('console.log(') || line.includes('console.debug('));
        expect(dataLogs).toEqual([]);
    });

    it.each(Object.entries(preservedDiagnostics))('%s keeps its warning and error call sites', (file, calls) => {
        for (const call of calls) {
            expect(sources[file].includes(call), `${file} is missing ${call}`).toBe(true);
        }
    });
});
