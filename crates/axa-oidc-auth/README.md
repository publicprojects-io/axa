# axa-oidc-auth

OIDC JWT access-token verification with discovery, JWKS caching/refetching, and
role-claim mapping into `authentication_verifier::Claims` for `axa-paseto-auth::Guard`.

## Choose an audience only your API has

Set `{PREFIX}_OIDC_AUDIENCES` to a name for the API, and have the provider add it to
access tokens only. Do not use the id of a client that signs users in: ID tokens are
addressed to that client, are signed with the same keys, and would pass the signature,
issuer, and audience checks. In Keycloak, give the login client an audience mapper for
the API's name, with "Add to access token" on and "Add to ID token" off.

`OidcVerifier` also refuses a token that says it is an ID, refresh, offline, or logout
token. Not every provider marks its tokens, so this does not replace the audience.
