---
title: Models and budgets
description: "A workspace's model providers, its defaults and profiles, and the budget a run counts against."
sidebar:
  order: 4
---

Each workspace brings its own models and pays for them: the operator's configuration only says
where an OpenAI-compatible endpoint may be and which key seals the credentials
([`[model_providers]`](/reference/configuration/#model_providers)). The workspace's owners and
admins add the providers and set the defaults and profiles in the UI
([Models and budgets](/use/models-and-budgets/)).

```mermaid
flowchart TD
  provider["model provider<br/>Anthropic API key, Claude subscription token<br/>or OpenAI-compatible endpoint"]
  defaults["defaults<br/>a model for each of the three roles,<br/>attempts, a budget or none"]
  profile["profile<br/>models for some of spec check, author, reviewer;<br/>attempts, a budget or none"]
  provider -->|"offers its models"| defaults
  provider -->|"offers its models"| profile
  profile -->|"follows for the other roles"| defaults
  label["fournil::profile::name<br/>applied by triage or more"] -->|"picks"| profile
  none["no counted label"] -->|"picks"| defaults
```

## Model providers

A workspace calls models through its own providers, kept in `model_providers` with the models an
OpenAI-compatible one declares in `provider_models`: an Anthropic API key, a Claude subscription
token, or an endpoint speaking the API of OpenAI. Owners and admins alone read and change them,
through `/api/v1/workspaces/{slug}/model-providers`; members and viewers get 403. A credential
enters through the API and never leaves it: answers say whether one is stored, a change without
one keeps it, and neither the logs nor the errors carry it. A stored key goes nowhere but the
base URL it came with: a change of an endpoint's base URL takes its key again, or is refused
with a 422 on `credential` before any request leaves.

## Proving a credential

Before a provider is saved, a new credential or base URL is proven with one call listing the
provider's models, which costs nothing: `GET /v1/models` on the Anthropic API, with `x-api-key`
or, for a subscription token, a bearer and the `oauth-2025-04-20` beta, and `GET {base URL}/models`
for an endpoint. The call follows no redirect and gives up after ten seconds; a refusal is a 422
on the field to fix, and nothing is saved. Each check is a call from the server's address with
a key someone typed, so the UI's limiter counts them as it counts failed logins, in memory: 10 per
account and 20 per workspace in 10 minutes, past which a creation or a change waits with a 429
`too-many-checks` and its `Retry-After`. An endpoint's base URL is refused before any request
unless it is `https://`, carries no user, query or fragment, and its host and port match
`allowed_hosts`: a workspace admin cannot point Fournil at an internal
service the operator did not name. The check sits behind the `ProviderCheck` trait of
[ui/src/models.rs](https://github.com/therealm-tech/fournil/blob/main/ui/src/models.rs), which the tests replace.

## Sealing a credential

A credential is sealed by [store-postgres/src/credentials.rs](https://github.com/therealm-tech/fournil/blob/main/store-postgres/src/credentials.rs)
with HPKE ([RFC 9180](https://www.rfc-editor.org/rfc/rfc9180)) in its base mode, with
DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and AES-256-GCM, to the public key of
`model_providers.public_key_file`: each seal draws an ephemeral key from the OS, and the info
`fournil model credentials v2` keeps it apart from any other use of the key pair. The web UI is
given only the public key, which seals and opens nothing; the loop of `fournil standalone` holds
the private key, which alone opens. A row keeps the public key its credential is sealed to beside the
encapsulated key and the ciphertext. The associated data binds the ciphertext to its row and to
where it goes: `fournil-provider`, the workspace's id, the provider's id, its kind and its base
URL, so a ciphertext copied to another row or workspace, or left on a row whose kind or base URL
changed, does not open. `fournil standalone` opens a credential with the kind and base URL it reads
in the same query, and the run reaches its provider with those. Without the public key file, the
web UI starts and every change to a provider answers 409 `no-credentials-key`; a file that holds
no X25519 public key in PEM, or a low-order point that seals nothing, stops it at start-up.
[Design decisions](/architecture/design-decisions/#credentials-are-sealed-to-a-public-key) say why.

Before each tick, `fournil standalone` seals again to its current public key every credential
sealed otherwise, which it opens with a key of `previous_private_key_files`, or with the symmetric
key of `legacy_key_file` under AES-256-GCM, derived with HKDF-SHA256 and the info
`fournil model credentials v1`. Only a row still holding what it read changes, so a credential
replaced meanwhile keeps its replacement. One that no configured key opens stays as it is, and
`fournil standalone` logs it once. [Deploy Fournil](/operate/deploy/#rotating-the-credentials-key-pair)
gives the steps of a rotation.

## Models and prices

The Anthropic kinds offer pi's Anthropic models with their prices, which the web UI reads once
at start-up with a placeholder key and pi offline, and keeps in memory: when pi cannot be read,
it serves with none and says so in its log. An endpoint offers the models declared on it, with
the prices given, if any.

## Defaults and profiles

`profiles` holds a workspace's defaults, the one row with no name, and its named profiles, each with
its attempts, 4 unless set, and the [budget](#budgets) it picks, if any; no profile takes the name
`defaults`, which the API's filters give the defaults; `profile_models` holds the model of each role
a row sets. The defaults set all three roles, the spec check, the author and the reviewer; a profile
sets some of them, follows the defaults for the others, and never their attempts or their budget. A
partial unique index keeps one defaults row per workspace. A profile's model references its provider
through `(workspace_id, provider_id)`, so it can name none of another workspace's, and the reference
is checked at commit: deleting a workspace cascades to both tables in no set order, while deleting a
provider still in use is refused, the API answering 409 `provider-in-use` with what uses it. The API
refuses a model its provider does not offer, and a budget on a model with no price, its own or one
it follows: a change to the defaults that would leave a profile with a budget on such a model
answers 409 `unpriced-profiles`, naming the profiles. The defaults and profiles, with their models,
are for owners and admins.

## Budgets

`budgets` holds a workspace's budgets, each a name and one amount in dollars at least: per ticket,
per day, or both. The defaults and any number of profiles pick one, through `(workspace_id,
budget_id)`, so none picks another workspace's; with none, their tickets spend without a limit in
dollars, and their attempts stop them. The per-ticket amount bounds each ticket apart. The day is
one amount for everything that picks the budget: what it caps is the sum of their runs, so two
profiles on one budget share it. Deleting a budget still picked is refused, the API answering 409
`budget-in-use` with what picks it.

Owners and admins change the budgets; every member and viewer reads `/budgets`, with what picks each
and what it spent today, and `/costs?groupBy=profile`, what each profile spent, since they say what
a ticket may spend.

## The models and budget of a run

A ticket runs under a plan
([scheduler/src/plan.rs](https://github.com/therealm-tech/fournil/blob/main/scheduler/src/plan.rs))
the scheduler resolves before each attempt, from its issue's `fournil::profile::<name>` labels. A
label counts only when the account that applied it last, as the forge's timeline or label events
report it, has triage access or more: issue templates apply labels for anyone. No counted label runs
the ticket on the defaults; one naming a profile of the workspace runs it on that profile's models
for the roles it sets and the defaults' for the others, under the profile's attempts and budget, or
without a budget when it picks none. Two counted labels, or one naming no profile, send the ticket
to `needs-human` with `profile_labels_conflict` or `unknown_profile`, and cancel its run still
going.

```mermaid
flowchart TD
  start["before each attempt"] --> labels{"counted fournil::profile labels"}
  labels -->|"none"| plan_d["the defaults' models, attempts and budget"]
  labels -->|"one, naming a profile"| plan_p["the profile's models for its roles,<br/>the defaults' for the others,<br/>the profile's attempts and budget"]
  labels -->|"two, or an unknown name"| human1["needs-human:<br/>profile_labels_conflict or unknown_profile"]
  plan_d --> open{"open the model's credential;<br/>a budget needs a price"}
  plan_p --> open
  open -->|"ok"| run["the run, with a lease for the model gateway:<br/>a token of its own, its budget if any"]
  open -->|"no private key, or it does not open"| human2["needs-human: model_unavailable"]
  open -->|"no price"| human3["needs-human: model_unpriced"]
```

Every run of a ticket, the reviewer's included, records in its manifest the workspace, the profile
and the budget it counts against. The amount per ticket counts all its runs, whatever plan each ran
under, so a label changed between two attempts applies from the next one and the spend so far still
counts: an amount below it stops the ticket, and a ticket one of whose runs has no price goes to a
person once it runs under a budget, since its spend has no dollar value.

A budget's day adds up the runs that recorded that budget and started since midnight UTC, whatever
profile each ran under; no day spans the whole workspace. A run starts with what is left of its
ticket's amount or of the day, whichever is less, and the
[model gateway](/architecture/model-gateway/#swapping-the-token-for-the-key) holds the runs that
share the day to it together, whichever starts first. Once the day is spent, the scheduler starts
no run that counts in it and, at its next pass, stops those going, the ones started the day before
included. A ticket the day
stops stays where it is, keeps its slot, and goes on in the same attempt the next day, or once the
budget is raised. A spec check or a review the day stops starts over instead, and goes to a person
once as many in a row as the ticket has attempts were stopped or crashed.

The model of each attempt is opened at its start. A provider with a credential needs
`[model_providers] private_key_file`: without it, or when no configured key opens the
credential, the ticket goes to a person with `model_unavailable`, and the log says which. A budget
needs the model's price at that moment: pi's catalogue for the Anthropic kinds, which
`fournil standalone` reads at start-up as the web UI does, the declared prices for an endpoint's model;
a model that lost its price sends the ticket to a person with `model_unpriced`.

## Where the credential goes

Fournil hands the credential to the [model gateway](/architecture/model-gateway/) and to nothing
else: it seals it to the gateway's own public key, in the
[run's lease](/architecture/model-gateway/#a-runs-lease), deleted when the run ends. The run gets its gateway token in place of the credential, in the environment
of its engine process alone: as `ANTHROPIC_API_KEY` for an Anthropic API key, as
`ANTHROPIC_OAUTH_TOKEN` for a subscription, as `FOURNIL_MODEL_API_KEY` for an endpoint, which the
`models.json` the runner writes in the run's engine state names by variable rather than by value.
The engine's invocation keeps these variables apart from the others, in a field its `Debug`
output redacts, so no log, event, error or file that Fournil writes carries the token. A run pod
takes it, as every variable of its engine, from the run's own Secret, deleted with the pod: never
from its spec, an annotation, a log line or an error. A run container takes it, as every variable
of its engine, from its own configuration, removed with the container: the engine's API and data
root hold it while the run lasts, and whoever reaches either controls every container anyway.

The agent runs its tools in that environment, so it reaches the token like anything else it can
read, and can print it, write it down or send it out. The token reaches the run's model alone,
through the gateway alone, until the run ends or spends its budget, if it has one. Under the local runner, a run
also reads the environment of every other run going on, whatever workspace it belongs to, and
what Fournil's account reads, the private key and the database included. `engines.pi.pass_env`
passes through only what Fournil's own environment holds, such as a proxy's address.

## What a run is charged

What a run used is a `Usage`
([`domain/src/budget.rs`](https://github.com/therealm-tech/fournil/blob/main/domain/src/budget.rs)):
its tokens, and its cost in dollars when its model has a price, none otherwise. The model gateway
counts it from the provider's answers; the runner follows it while the run goes on, stops the run
once it spends its budget, and records what the gateway counted when it closes the run. A run
without a budget is counted the same way, and nothing stops it. Nothing the run prints changes
it.
