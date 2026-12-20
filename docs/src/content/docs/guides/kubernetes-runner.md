---
title: Isolate the runs in Kubernetes
description: "Start each run in a pod of its own."
sidebar:
  order: 2
---

The agents run as the account Fournil runs as, unless `[runner.kubernetes]` starts each run in a
pod of its own, with no Secret but its own, no service account token, and a network limited to
DNS, the broker and the internet. Fournil runs beside the cluster with a kubeconfig, or in it
under a service account of its own; either way the cluster needs a CNI that enforces
NetworkPolicies.

An instance that several teams share uses the Kubernetes runner, or the
[Docker runner](/guides/docker-runner/) without a cluster: under the local one, an agent of any
workspace reads what Fournil's account reads, the other workspaces' runs, transcripts and
credentials included ([Run sandbox](/architecture/sandbox/)).

From a clone of the repository:

1. Build the run image, which holds pi, Node.js, git and mise, and push it where the cluster
   pulls from. The runs launch the image's pi; Fournil still starts the one of
   `[runner.local.pi]` once, to list the models and their prices:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag registry.example.com/fournil-run:1.10.0 .
   ```

2. Apply the run namespace, the role Fournil's service account `fournil/fournil` gets there, the
   default limits of a run pod and the NetworkPolicies, after adjusting the broker's port and the labels of Fournil's pod,
   `app.kubernetes.io/name: fournil` and `app.kubernetes.io/component: reconciler`, to your
   deployment:

   ```sh
   kubectl apply --filename runner-kubernetes/manifests/namespace.yaml --filename runner-kubernetes/manifests
   ```

   `kubectl` applies the files of a directory alphabetically, so the namespace is applied first on
   its own: the other manifests need it to exist.

3. With the broker on, give run pods a Service in front of Fournil's pod on the broker's port,
   and set its URL in `runner.kubernetes.broker`.

4. Set [`[runner.kubernetes]`](/reference/configuration/#runnerkubernetes) in the configuration,
   and start `fournil run` in the cluster, or beside it with `kubeconfig`.

`fournil run` refuses to start when no NetworkPolicy of the namespace isolates the run pods, or
when a run pod it starts there reaches the API server, its node or a cloud's metadata endpoint.
A run namespace serves one Fournil instance: each deletes, at start, the run pods it finds there.
