---
title: Models and budgets
description: "Add a workspace's model providers, and set its default models, profiles and budgets."
sidebar:
  order: 2
---

## Model providers

A workspace's owners and admins add its model providers under *Model providers*: an Anthropic
API key, a Claude subscription token as `claude setup-token` makes, or an endpoint speaking the
OpenAI API with the models it serves and, optionally, their prices. Fournil proves a credential
with one call listing the provider's models, which costs nothing, before it saves it; it stores
it encrypted and never shows it again, in the UI or the API. An account makes 10 such checks
in 10 minutes, and a workspace's admins 20 together; past that, adding a provider or changing
its credential or base URL waits, and the answer says how long. A new base URL takes the
endpoint's key again. A provider's credential is sealed to the operator's public key, without
which no provider can be added or changed; only `fournil standalone` holds the private key, without
which no run on a provider with a credential can start: it opens the credential at the start of each
run, and hands it to that run's model gateway alone.

The operator sets the key pair in [`model_providers`](/reference/configuration/#model_providers),
and the hosts an OpenAI-compatible endpoint may be on in
[`allowed_hosts`](/reference/configuration/#allowed_hosts). A rotation of
the key pair seals the stored credentials again: nobody enters them again.

## Defaults and profiles

Under *Profiles*, owners and admins set the workspace defaults: the model of each role, the
spec check, the author, the reviewer and the releaser, among their providers' models, and the
default budget: per ticket, attempts, per day, per milestone and per release. A workspace starts
from Haiku for the spec check, Opus to write and review, Sonnet to release, $10 a ticket over 4
attempts and $80 a day. Below them, they create profiles: each changes the model of some roles,
never the releaser's, and has a budget of its own, the defaults' unless they set another. A
profile's name, never `defaults`, is fixed once created and gives it the label
`fournil::profile::<name>`. A budget
in dollars refuses a model with no price, its own or one it follows from the defaults. *Budget*
shows every member and viewer the budget of the defaults and of each profile, and which models
without a price keep a profile in tokens.

## What a ticket spends

Every run of a ticket, its review included, counts against the budget of the ticket's profile,
or the defaults' for a ticket without one; each profile's daily and per-milestone caps count its
own tickets alone. A release run takes the defaults' releaser and `per_release`. A budget in
dollars needs a price for each model at the start of every attempt: pi's catalogue for
Anthropic's models, the declared prices for an OpenAI-compatible endpoint's; a model that lost
its price hands the ticket to a person.

How a run's plan is resolved, and where its credential goes, is in
[Models and budgets](/workflow/models-and-budgets/).
