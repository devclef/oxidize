# Requirements: 03 Transaction fetch speed

On the owner's live instance (review on 2026-12-19) the first load of a
transaction-based chart takes up to 33 seconds
(`/api/categories/subcategory-spend`, `/api/budgets/spent-history`), 13 seconds
for `/api/earned-spent` and 10 seconds for `/api/budgets/comparison`. Repeats
are fast, because each endpoint caches its own finished chart. The slow part is
`fetch_all_transactions` in `src/client/mod.rs`: it walks the range one
calendar month at a time, one request after the other, and keeps nothing, so
every widget downloads the same history again. This is item R2 of
`docs/improvement-plan.md`.

The frontend half (widgets load one at a time, no spinner) is in spec 04.

## R1 Each month of transactions is downloaded once

- R1.1 The raw transactions of one month chunk are cached in memory, keyed on
  the chunk's start date, end date and type filter. Account filters are not
  part of the key: they are applied after the cache, as today.
- R1.2 Two different chart endpoints over the same range download each chunk
  once between them.
- R1.3 Two ranges that overlap share the months they have in common: only the
  months not yet cached are downloaded.
- R1.4 Cached chunks expire with the same TTL as the chart caches (the
  effective `cache_ttl`) and are dropped by `POST /api/refresh` and by every
  other path that clears all caches (for example a changed Firefly connection).
- R1.5 Expired chunks are removed, not only skipped, so the cache does not grow
  without limit.

## R2 Simultaneous requests share one download

- R2.1 When several requests need the same chunk at the same time, one of them
  downloads it and the others wait for that result.
- R2.2 If that download fails, every waiting request gets the error, nothing is
  cached, and the next request tries again.

## R3 Chunks are fetched in parallel

- R3.1 The chunks of one range are fetched concurrently, at most 4 at a time.
  Pages inside one chunk stay sequential.
- R3.2 The result is the same set of transactions as before, for every caller.
- R3.3 A failing chunk fails the whole fetch with the same error text as today.
