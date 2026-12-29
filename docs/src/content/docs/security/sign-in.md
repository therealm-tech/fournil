---
title: Sign-in and tokens
description: "Accounts, login providers, sessions, API tokens and calls from other sites."
sidebar:
  order: 2
---

The web UI, served by `fournil standalone` or by `fournil ui`, has accounts of its own: people sign in to Fournil, not to a forge. Who may sign in,
and through which providers, is the operator's [`[auth]`](/reference/configuration/#auth)
section; [Accounts and sign-in](/operate/accounts/) says how to set it up.

```mermaid
flowchart TD
  request["a request to /api/v1"] --> bearer{"Authorization: Bearer fournil_…"}
  bearer -->|"yes"| token["the API token's SHA-256 in the database:<br/>unexpired, unrevoked"]
  bearer -->|"no, or another scheme"| cookie["the session cookie:<br/>signed, unexpired, not logged out"]
  token --> account{"the account: active"}
  cookie --> epoch{"the account: active,<br/>on the cookie's session_epoch"}
  account -->|"yes"| seat["the caller's role in the workspace, read now"]
  epoch -->|"yes"| seat
  account -->|"no"| refused["401"]
  epoch -->|"no"| refused
  seat -->|"a member"| answer["the answer, within the role"]
  seat -->|"not a member"| notfound["404"]
```

## Accounts

Everyone who uses the UI has an account in the database: an email, an optional password, an
instance role (`super_admin`, `admin` or none), whether it is active, and a `session_epoch`. The
email is a login name, never verified: Fournil sends no mail, and a local account's email
neither passes the allowlist nor links a provider. Emails compare with their ASCII letters
lowercased and nothing else, in the database's unique index, its lookups and the login limits
alike, so that no Unicode case folding makes two spellings one account in one place and two in
another. The super admin is the configuration's `auth.super_admin`, written at every start of
the web UI, one replica at a time: the account of that email becomes the one super admin, the role leaving any other
account, and its password is the file's. A file whose password still verifies against the stored
hash leaves it alone; any other content replaces it and drops the super admin's sessions. An
account that had the email without being the super admin, which anyone holding an invitation
could have registered, loses its linked identities, API tokens and reset links as it becomes it,
with a warning in the log. Only the super admin promotes or demotes an
admin; an admin manages the other accounts, never the super admin nor itself.

## Invitation and reset links

A local account starts from an invitation link an admin creates, `<public URL>/invite#<secret>`,
valid seven days and once: whoever opens it chooses the email and the password. A forgotten
password goes through a reset link an admin creates for the account, `/reset#<secret>`, also
valid seven days and once. Creating one voids the account's earlier pending links, and so does
changing its password. Both links work only while their creator is an active admin still on
the `session_epoch` they were made in, so that removing an admin voids what they handed out, and
so does an admin changing a password after a session of theirs was stolen. A reset link never
sets the super admin's password. A reset recovers an account someone else may hold: besides its sessions, it takes its
API tokens and linked identities away. The secret
sits after the `#`, which a browser never sends to a server nor in a `Referer`, and the page
drops it from the address once read. Both secrets are `token::draw`'s 32 bytes from the operating
system, and the database keeps their SHA-256 only: redeeming one is a single `UPDATE` on that
digest, still unused and unexpired, so two concurrent redemptions cannot both succeed. The link
is checked before the new password is hashed, so that no Argon2 work happens for a made-up one.

## Passwords

Passwords are 12 characters or more and 1 KiB at most, hashed with Argon2id at the `argon2`
crate's defaults (19 MiB, two passes, one lane) into a PHC string with a salt of its own, on a
blocking thread. A semaphore lets as many hashes and verifications run at once as the host has
cores, so that a flood of logins queues instead of taking 19 MiB and a thread each. A login whose password verifies against a hash made with other parameters
rehashes it in place, unless the hash changed meanwhile. `POST /api/v1/session` answers the same
401 for an unknown email, a wrong password, an account without a password and a disabled
account, and an unknown email still runs a decoy verification, so that neither the answer nor its
time tells which accounts exist. Five failures for one email from one address, fifty for one
email, or twenty from one address, an IPv6 /64 counting as one, make the next try wait until the
oldest failure leaves a 15-minute window: 429 with `Retry-After`, the password not even checked.
One address alone thus cannot lock a person out, and a guesser spread over many addresses still
meets the account's limit. A login counts as a failure from the moment it is let through, in
the transaction that checked the counts, so that logins arriving at once cannot all go past it; a
success then takes its own count back and clears its email's failures from that address. The counts
are in the database, on its clock, under the SHA-256 of the email and the address: every replica of
the UI adds to the same ones, and a restart forgets none. The
address is the last entry of `--client-ip-header`, which the reverse proxy in front appends, or
the connection's when the request has no such header.

## Login providers

A login provider is a setting, none by default: `oidc`, which any OpenID Connect provider
answers, found through its issuer's discovery document; `github`, an OAuth App or a GitHub App;
and `gitlab`, through its OpenID Connect. Each asks for the identity and the email only:

```mermaid
sequenceDiagram
    participant B as Browser
    participant U as web UI
    participant P as Provider
    B->>U: POST /auth/{provider}/login, returnTo=/path, from a form of the UI
    U->>B: 303 to the provider, state and S256 challenge, login cookie
    B->>P: authorize
    P->>B: 303 to /auth/{provider}/callback with code and state
    B->>U: GET /auth/{provider}/callback, login cookie
    U->>P: code and PKCE verifier, client secret
    P->>U: the person's token
    U->>P: who is this token's account, and its verified email
    U->>B: 303 to /path, session cookie
```

A login starts only from a form the UI's own pages post, its `Origin` the public URL's: another
site cannot start one and sign a browser in to an account of its choosing. The login cookie
holds the provider, a random `state`, the PKCE verifier, `returnTo`, for a link the account
asking, and for a member invitation the SHA-256 of its secret, sealed and valid ten minutes; the callback refuses a `state` that does
not match it, compared in constant time, and drops it whatever the outcome. `returnTo` is a path
of the UI, one leading `/` and visible ASCII, which the callback puts after the public URL: the
login never sends a browser to another site. The person's token is used once, for the account's
subject, handle and verified email, and dropped: never stored, logged or put in a cookie. An
identity is the provider's id and the account's subject, linked to one account at most. Signing
in with a linked identity opens its account. An unlinked one creates an account only when the
provider verified its email, the allowlist names that email or its domain, and no account has
it yet: an account is never taken over by its email, even a matching one. A signed-in person
links an identity from *Account*, with `link=true`: the request must come from the UI's own
page, and the callback links it only to the account the session still proves, while that
account is active and on the same epoch; an identity linked elsewhere is refused. Unlinking keeps at least one way to sign in. A login started from a member
invitation link carries its secret in the form's body, never in a URL; the callback signs the
person in, joins the workspace with that invitation and opens it, or comes back to `/join` with
`?error=invalid-link`. A failure comes back as `?error=<code>` on `/login` or `/account`, never
as the provider's own message.

## Sessions

The session cookie holds a random id, the account's id, its `session_epoch` and when it expires,
eight hours after the login, signed, not encrypted, since it holds nothing its person may not
read. Every request reads the account again: a disabled account, or an epoch that is no longer
the account's, proves nothing. Changing or resetting a password, and disabling an account, add
one to the epoch, which drops every session of the account at once, on every instance and
across restarts; a password change signs its own browser in again with the new epoch. An update
stream is authorized for five minutes at most, then ends, and the browser reconnects with its
`Last-Event-ID` to be checked again. Before each batch it sends, a stream also reads the
caller's membership, role and the workspace's repositories again: it ends once the caller is no
member, and what it sends next follows a new role or a repository detached meanwhile.

Both cookies are `HttpOnly`, `SameSite=Lax` and `Path=/`, whatever path the public URL has. When
the public URL is `https`, they are `Secure` and named `__Host-fournil_session` and
`__Host-fournil_login`: the browser then refuses a cookie of that name set by a sibling
subdomain, which could otherwise sign a person in as someone else. Over plain `http` they are
`fournil_session` and `fournil_login`. Each is signed with HMAC-SHA256 under a key of its own,
derived with HKDF-SHA256 from the session key: the `--session-key-file`, at least 32 bytes, or 32
bytes drawn from the operating system at start-up, so that a restart then logs everyone out. A
tampered, foreign or expired cookie proves nothing. `DELETE /api/v1/session` drops the cookie and
revokes its id in the database until the cookie would have expired, so that a copy of it proves
nothing either, on any replica.

## API tokens

A script calls the API with an API token, `fournil_` and 32 bytes from the operating system in
URL-safe base64, whose prefix lets a secret scanner spot one that leaked. The database keeps its
SHA-256, a name, when it expires, 1 to 90 days after its creation, and when it was last used. A
person creates, lists and revokes their own tokens, from a browser session only: a request
carrying a token gets 403 `session-required`, so that no token renews itself. A request whose
`Authorization` header is `Bearer fournil_…` is read from its token alone, whatever cookie it
carries: an unknown, expired or revoked token, or one whose account is disabled, answers the same
401. Any other credential there, such as the `Basic` a reverse proxy passes along, is not
Fournil's: the request is read from its cookie, so the UI keeps working behind such a proxy. A
token belongs to an account and one workspace it is a member of: it reads that workspace under
the account's role there at the time of each request, no other workspace. One created with *May create
tickets* also [opens tickets](/use/api/#open-a-ticket) there, while that role is member or more; the
others get 403 `token-reads-only`. No token manages anything:
accounts, workspaces, invitations, resets, links and tokens all take a session. Leaving the
workspace, or being removed from it, deletes the account's tokens for it. A password change keeps the tokens and a reset deletes them;
disabling the account refuses them, until it is enabled again. A token is never logged; its id is, at the debug level.

## Browsers on other sites

Browsers on other origins may call `/api/v1` only from the exact origins of `--allowed-origin`,
which get credentialed CORS and `Vary: Origin`, to read; the login flow never answers CORS.
Everything that signs in, creates or redeems a credential, or changes an account, a token or an
identity, must come from the UI's own page: its `Origin` exactly the public URL's or, without
one, its `Sec-Fetch-Site` `same-origin`, else 403 `cross-site`. A page of an allowed origin
therefore reads with the person's session, but gets no credential that outlives it. Logging out
takes the UI's page or an allowed origin.
