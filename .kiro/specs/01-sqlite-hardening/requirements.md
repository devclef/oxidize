# Requirements: 01 SQLite hardening

Pilot spec for the agent loop: two small backend changes from
`docs/improvement-plan.md` (R4 and part of M3).

## R1 Concurrent writes do not fail

- R1.1 Every SQLite connection the app opens waits up to 5 seconds for a lock
  (`busy_timeout`) instead of failing at once with `SQLITE_BUSY`.
- R1.2 The database uses WAL journal mode, set once when it is initialised.
- R1.3 Several threads creating and updating widgets at the same time against
  one database all succeed.

## R2 No unused dependencies

- R2.1 `once_cell` is not a direct dependency (nothing in `src/` or `tests/`
  uses it).
