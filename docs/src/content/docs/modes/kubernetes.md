---
title: Kubernetes
description: "Each run in a pod of its own, with the model gateway in the cluster."
sidebar:
  order: 3
---

In this mode `[runner.kubernetes]` starts each run in a pod of its own, with no Secret but its own, no service account token, and a network limited to
DNS, the model gateway, the broker and the internet. Fournil runs beside the cluster with a kubeconfig, or in it
under a service account of its own; either way the cluster needs a CNI that enforces
NetworkPolicies.

An instance that several teams share uses this mode, or [Docker Compose](/modes/docker-compose/)
without a cluster: in the [standalone](/modes/standalone/) mode, an agent of any workspace reads
what Fournil's account reads, the other workspaces' runs, transcripts and credentials included
([Run sandbox](/security/sandbox/)).

From a clone of the repository:

1. Build the run image, which holds pi, Node.js, git and mise, and Fournil's, and push them
   where the cluster pulls from. The runs launch the image's pi; Fournil still starts the one of
   `[runner.local.pi]` once, to list the models and their prices:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag registry.example.com/fournil-run:1.10.0 .
   ```

   ```sh
   docker build --file fournil/Dockerfile --tag registry.example.com/fournil:1.10.0 .
   ```

2. Apply the run namespace, the role Fournil's service account `fournil/fournil` gets there, the
   default limits of a run pod and the NetworkPolicies, after adjusting the ports of the broker
   and the model gateway, the labels of Fournil's pod, `app.kubernetes.io/name: fournil` and
   `app.kubernetes.io/component: reconciler`, and those of the gateway's,
   `app.kubernetes.io/component: gateway`, to your deployment:

   ```sh
   kubectl apply --filename runner-kubernetes/manifests/namespace.yaml --filename runner-kubernetes/manifests
   ```

   `kubectl` applies the files of a directory alphabetically, so the namespace is applied first on
   its own: the other manifests need it to exist.

3. Draw the control token `fournil standalone` drives the gateway with, and keep it in a Secret that
   both pods mount:

   ```sh
   openssl rand -hex -out fournil-gateway-token 32
   ```

   ```sh
   kubectl create secret generic fournil-gateway --namespace fournil --from-file=token=fournil-gateway-token
   ```

4. Run [`fournil gateway`](/reference/command-line/#fournil-gateway), the
   [model gateway](/architecture/model-gateway/) the run pods reach their model through, in a pod
   of the `fournil` namespace with the gateway's labels, from Fournil's image, the Secret mounted under `/run/secrets/fournil-gateway`, behind a Service
   `fournil-gateway` on its two ports:

   ```sh
   fournil gateway --url http://fournil-gateway.fournil.svc:7080 --control-token-file /run/secrets/fournil-gateway/token
   ```

   Set the control URL and the token's path in `runner.kubernetes.gateway`. Beside the cluster,
   Fournil reaches the control port through a way of yours that only it takes, such as
   `kubectl port-forward service/fournil-gateway 7081 --namespace fournil` and
   `url = "http://127.0.0.1:7081"`.

5. With the broker on, give run pods a Service in front of Fournil's pod on the broker's port,
   and set its URL in `runner.kubernetes.broker`.

6. Keep the database owner's password and each role's in Secrets of their own, and run
   [`fournil migrate`](/operate/deploy/#migrating-the-database) once, as a Job from Fournil's
   image that mounts the owner's Secret and the roles', or beside the cluster, before
   `fournil standalone` starts, and again after each upgrade. Fournil's pod mounts the
   scheduler's and the UI's Secrets, never the owner's.

   ```sh
   for role in scheduler ui; do openssl rand -base64 -out "postgres-$role-password" 24; done
   ```

   ```sh
   kubectl create secret generic fournil-postgres-scheduler --namespace fournil --from-file=password=postgres-scheduler-password
   ```

   ```sh
   kubectl create secret generic fournil-postgres-ui --namespace fournil --from-file=password=postgres-ui-password
   ```

7. Set [`[runner.kubernetes]`](/reference/configuration/#runnerkubernetes) in the configuration,
   and start `fournil standalone` in the cluster, or beside it with `kubeconfig`.

:::note[What Fournil checks]
`fournil standalone` refuses to start when no NetworkPolicy of the namespace isolates the run pods, or
when a run pod it starts there reaches the API server, its node or a cloud's metadata endpoint.
A run namespace serves one Fournil instance: each deletes, at start, the run pods it finds there.
:::
