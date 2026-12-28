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
which no provider can be added or changed; only the puller, the scheduler and the publisher hold the private key, without
which no run on a provider with a credential can start: the scheduler opens the credential at the start of each
run, and seals it for that run's model gateway alone.

The operator sets the key pair in [`model_providers`](/reference/configuration/#model_providers),
and the hosts an OpenAI-compatible endpoint may be on in
[`allowed_hosts`](/reference/configuration/#allowed_hosts). A rotation of
the key pair seals the stored credentials again: nobody enters them again.

## Defaults and profiles

Under *Profiles*, owners and admins set the workspace defaults: the model of each role, the spec
check, the author and the reviewer, among their providers' models, the
attempts a ticket gets, 4 unless changed, and the budget it counts in, or *Unlimited*. A workspace
starts from Haiku for the spec check, and Opus to write and review. Below them, they create
profiles: each changes the model of some roles, and has its own attempts and its own choice of
budget, *Unlimited* unless they pick one. A profile's name, never `defaults`, is fixed once created and gives it the label
`fournil::profile::<name>`. A profile with a budget takes no model without a
price, its own or one it follows from the defaults: add the price to the provider, or leave the
profile unlimited.

## Budgets

Under *Budgets*, owners and admins name budgets in dollars: an amount per ticket, an amount per day,
or both. Everything that picks a budget shares its day: once it is spent, none of their tickets goes
on until the next day, UTC, or until the budget is raised. Every member and viewer sees each budget,
what it spent today and what picks it, and below them what each profile spent today and over the
last 30 days, with or without a budget. A budget still in use cannot be deleted.

:::caution[Without a budget, nothing caps the spending]
Any account that can start a ticket then spends the workspace's credit with no limit in dollars: a
ticket stops at its attempts alone.
:::

## What a ticket spends

Every run of a ticket, its review included, counts against the budget of the ticket's profile, or
the defaults' for a ticket without one, and is counted and shown without a budget too, in tokens
when its model has no price. A budget needs a price for each model at the start of every attempt: pi's catalogue for
Anthropic's models, the declared prices for an OpenAI-compatible endpoint's; a model that lost its
price hands the ticket to a person.

How a run's plan is resolved, and where its credential goes, is in
[Models and budgets](/workflow/models-and-budgets/).
