# Settings

The Settings page (`/settings`) changes Oxidize's configuration **at runtime**, without a restart. Values are stored in the SQLite database and survive restarts.

## Sections

| Section | Settings |
|---------|----------|
| **Firefly III** | Base URL and access token, with a **Test connection** button |
| **Accounts** | Account types shown in the filter dropdown; auto-fetch accounts on page load |
| **Caching** | Chart cache TTL |
| **Time ranges** | Available presets and the pre-selected range |
| **Server** | Read-only: host/port, data directory and log level (these need a restart) |
| **Features** | Optional pages: Monthly Summary (off by default), Reimbursements, Budget Comparison, Average Cost, Spending Labels (on by default) |

Environment variables are the **defaults**: a saved value wins, and clearing a field reverts it to the environment value. The Firefly token is the exception: the API never returns it (see below), and clearing it means reverting to the `FIREFLY_III_ACCESS_TOKEN` environment token. Changing the Firefly III connection clears the data cache.

Disabled pages and their API endpoints return 404, and their nav links are hidden on every page.

## API

```
GET   /api/settings
PATCH /api/settings          {"monthly_summary_enabled": true}
POST  /api/settings/test-firefly
```

The `GET` and `PATCH` responses never contain the Firefly token. They carry two token fields instead:

| Field | Value |
|-------|-------|
| `firefly_token_set` | `true` when a token is saved, `false` otherwise |
| `firefly_token_hint` | The last 4 characters of the saved token, or `null` when no token is saved or it is under 12 characters |

Token handling on `PATCH`:

- Omitting `firefly_token`, or sending it as `""`, leaves the saved token unchanged.
- `"firefly_token_clear": true` reverts to the `FIREFLY_III_ACCESS_TOKEN` environment token.

`POST /api/settings/test-firefly` with no `token`, or an empty one, tests the effective saved token: the saved token when there is one, otherwise the environment token.
