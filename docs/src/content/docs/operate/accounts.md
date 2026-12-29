---
title: Accounts and sign-in
description: "The super admin, invitations, quotas, login providers and the email allowlist."
sidebar:
  order: 3
---

Everyone who uses the web UI has an account, and reads the workspaces they are a member of. The
first account is the super admin, set in the configuration file and written to the database at every
start: its password is the file's content, which a restart restores.

## The super admin

```toml
[auth]
super_admin = { email = "ops@example.com", password_file = "/run/secrets/fournil-admin" }
```

## Invitations and resets

The super admin and the admins it names, under *Admin*, create invitation links: whoever opens
one creates a local account, with any email and a password of 12 characters or more. The link
works once, for 7 days, while its creator stays an active admin and keeps their password. Fournil sends no mail and
verifies no email: hand the link over yourself. An admin also disables an account, which logs it
out everywhere and voids its API tokens, and creates a link to reset its password, which
recovers the account: it logs it out everywhere, revokes its API tokens and unlinks its login
providers. Make sure no account has the super admin's email before you set it: that account
becomes the super admin, stripped of its tokens and linked providers.

## Quotas

Each account has two quotas over all the workspaces it created together: the most runs at once, and
the longest a run may last. The [configuration](/reference/configuration/#quotas) sets them for
everyone. Under *Admin*, *Quotas* sets an exception for one account, above or below: a field left
empty follows the configuration, and emptying both deletes the exception. An admin may set their own.

An exception applies from the scheduler's next pass, to the runs going too: a shorter duration
stops those already past it. Fewer runs at once stop none, and hold the next ones back.

A workspace counts for the account that created it, even once that person left it or was disabled,
and a run goes on counting there when its workspace is deleted under it.

## Login providers

People can also sign in through a login provider: none by default. Its callback URL is
`<public URL>/auth/<id>/callback`.

```toml
[[auth.login_providers]]
id = "sso"
kind = "oidc"
name = "Acme SSO"
issuer = "https://sso.example.com/realms/acme"
client_id = "fournil"
client_secret_file = "/run/secrets/sso-client"

[[auth.login_providers]]
id = "github"
kind = "github" # an OAuth App, or a GitHub App with the Email addresses read permission
client_id = "Iv23li..."
client_secret_file = "/run/secrets/github-oauth"

[[auth.login_providers]]
id = "corp"
kind = "gitlab" # an OAuth application with the openid, email and profile scopes
url = "https://gitlab.example.com"
client_id = "8f2c..."
client_secret_file = "/run/secrets/gitlab-oauth"
```

A first sign-in through a provider creates an account only when the provider verified the
email and the allowlist names it, or its domain. With no allowlist, nobody signs up that way.
Someone who already has an account links the provider under *Account*, then signs in with
either.

```toml
[auth]
email_allowlist = ["ada@example.com", "@acme.example"]
```

Every key of these sections is in the [configuration reference](/reference/configuration/#auth),
and how sign-in works in [Sign-in and tokens](/security/sign-in/).
