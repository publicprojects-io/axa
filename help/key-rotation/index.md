# Rotating keys and credentials

What a service built on Axa holds, whether it can accept an old and a new one at once,
and the order to change it in.

## Planned rotation, and a leak

Where both can be accepted at once, a planned change takes three deploys, so that no
replica ever meets something it cannot read during a rolling restart:

1. Every replica accepts the new key, and still writes with the old.
2. Every replica writes with the new key, and still accepts the old.
3. The old key is removed, once nothing made with it is still wanted.

For a leaked key, do not wait: remove it at once, and accept that what was made with
it stops working.

## What can hold two

| Held | Old and new at once | Test |
|---|---|---|
| [Cursor keys](../../crates/axa-cursor-pagination) | Yes: `CursorKey::with_previous` | `cursor_key_rotation_accepts_previous_keys_and_signs_with_primary` |
| [Webhook keys](../../crates/axa-webhooks) | Yes: `Signer::and` and `Verifier::and` | `while_a_key_rotates_either_key_verifies` |
| [Outbox payload keys](../../crates/axa-transactional-outbox) | Yes: `Keys::and_open_with` | `an_older_key_still_opens_what_it_sealed` |
| PASETO verification keys | Yes: a key set, chosen by `kid` | `reloadable_verifier_swaps_the_key_set_for_rotation`, in `authentication-verifier` |
| Operator credentials | Yes: `Operator::or` | `basic_credentials_pass_and_both_schemes_are_offered` |
| [API tokens](../../crates/axa-api-tokens) | Yes: each has its own record | `a_revoked_or_expired_token_is_refused` |
| [Web session keys](../../crates/axa-web-session) | **No**: one signing key, one database key | none |
| [Shared rate limit secret](../../crates/axa-request-rate-limit) | **No** | none |
| Database, Redis, SMTP, and S3 credentials | **No**: one per process | none |

## Cursor keys

Build `CursorKey::new(old).with_previous(new)`, then
`CursorKey::new(new).with_previous(old)`, then `CursorKey::new(new)`. After the last
step, a page begun under the old key cannot be continued.

## Webhook keys

A sender adds the new key with `Signer::and`, which signs each delivery with both.
Each receiver adds the new one with `Verifier::and`, or replaces the old one. Remove
the old key from the sender only after every receiver verifies with the new.

## Outbox payload keys

A sealed payload names its key by a number, so give the new key a number that has not
been used: `and_open_with` ignores a key whose number is already held.

1. Relays open with the old key, and with the new through `and_open_with`.
2. Writers seal with the new key. Relays hold the new as current and still open the old.
3. Drop the old key only when no event sealed with it can still be published,
   including a failed one that someone may release.

A relay without the key leaves the event unpublished and unchanged
(`a_relay_without_the_key_leaves_sealed_events_alone`), so a key dropped too early
can be put back.

## PASETO verification keys

Publish a set holding both keys, have every verifying service load it, then start
signing with the new key, and remove the old once the longest-lived token signed with
it has expired. Loading is the service's job: call `ReloadableVerifier::store` on a
timer or a signal, and keep the current verifier if the fetch fails. A service that
loads its keys only at start needs a restart at each step.

## Keycloak

Keys are rotated in Keycloak. Axa fetches the realm's keys again when a token names
one it does not hold, so a new key needs nothing from the service. A key removed from
the realm can stay cached until then: after a leak, restart the services too.

## Operator credentials

Deploy `Operator::bearer(old)?.or(Operator::bearer(new)?)`, move each caller to the
new token, then deploy the new one alone.

## API tokens

Issue a second token to the caller, let both work while the caller changes over, then
mark the old record revoked.

## Web session keys

There is no previous key. Changing either key means that existing sessions can no
longer be used, so plan for everyone to sign in again, and for forms already open to
be refused. During a rolling restart, replicas disagree: replace them together, or
expect people to be signed out more than once. Try it in staging first, as no test here
covers it.

## Shared rate limit secret

The secret decides the name a client is counted under, so counting starts again when it
changes. While replicas hold different secrets they count apart, and a client may get
up to twice the limit.

## Database and other credentials

These are read at start, so a change needs a restart. To avoid an outage, have two
credentials valid during it. Postgres gives a role one password, so make a second role
with the same rights, point `DB_URL` (or the file `DB_URL_FILE` names) at it, restart
every replica, workers and relays included, and then remove the first. Do the same with
whatever your Redis, SMTP, and S3 providers offer for a second credential.
