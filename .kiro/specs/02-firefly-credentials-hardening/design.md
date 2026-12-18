# Design: 02 Firefly credentials hardening

## Token in API responses (R1)

`Settings::with_defaults_from` fills `firefly_token` from the env, and
`build_response` in `src/handlers/settings.rs` serialises it. Keep the full
token inside `Settings` for server use, but give `SettingsResponse` its own
view: drop `firefly_token` from the serialised settings (e.g.
`#[serde(skip_serializing)]` on the field, or a response struct without it)
and add `firefly_token_set` / `firefly_token_hint`. Nothing else in the app
reads the token from the API: `static/settings.html` is the only client.

## Settings page (R2)

`static/settings.html` sets `els.fireflyToken.value = s.firefly_token` on load
and always sends `firefly_token: els.fireflyToken.value.trim()` on save. With
R1 the field would load empty and saving would clear the token, which is why
task 2 must land in the same spec, right after task 1. Change the page to:
leave the field empty, set its placeholder from `firefly_token_set` /
`firefly_token_hint` ("Saved token …abcd — leave blank to keep"), and include
`firefly_token` in the PATCH body only when the field is non-empty. Test
connection with an empty field omits `token`, and the server falls back to the
effective saved token.

## Invalid token (R3)

`HeaderValue::from_str(&format!("Bearer {}", token)).unwrap()` appears twice in
`src/client/mod.rs` (`test_connection` and the shared header builder). Replace
both with a small helper `bearer_header(token) -> Result<HeaderValue, String>`.
`SettingsUpdate::validate` in `src/models/settings.rs` calls the same check so
a bad token is refused before it is saved.

## Timeouts (R4)

`FireflyClient::with_cache` builds the shared `reqwest::Client` with no timeout
and `.unwrap()`. Add `.connect_timeout(10s)` and `.timeout(Config::firefly_timeout)`,
read from `FIREFLY_TIMEOUT_SECS` (default 60, minimum 1) in `Config::from_env`.
Return the build error instead of unwrapping (the constructor already feeds
`main`, which can exit with a message). Test with a `std::net::TcpListener` on
`127.0.0.1:0` that accepts and never writes, and a 1 second timeout.

## Tests must prove the change

Every new test must fail on the code before the task's change and pass after
it. Say in the PR description how you checked that (for example: ran the new
test against `git stash`ed source).
