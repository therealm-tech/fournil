---
title: Kubernetes
description: "Each run in a pod of its own, with the model gateway in the cluster."
sidebar:
  order: 3
---

In this mode `[runner.kubernetes]` starts each run in a pod of its own, with no Secret but its own, no service account token, and a network limited to
DNS, the model gateway, the broker and the internet. Fournil runs in the same cluster, under a
service account of its own, and the cluster needs a CNI that enforces NetworkPolicies.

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

3. Write the gateway's own key pair, which seals the credentials of the runs in flight, apart from
   the one of `model_providers`, which `fournil standalone` refuses here. The gateway's pods get the private key alone, and Fournil's the
   public key alone:

   ```sh
   fournil key-pair --private-key-file fournil-gateway.pem --public-key-file fournil-gateway.pub
   ```

   ```sh
   kubectl create secret generic fournil-gateway-private-key --namespace fournil --from-file=fournil-gateway.pem
   ```

   ```sh
   kubectl create configmap fournil-gateway-public-key --namespace fournil --from-file=fournil-gateway.pub
   ```

4. Run [`fournil gateway`](/reference/command-line/#fournil-gateway), the
   [model gateway](/architecture/model-gateway/) the run pods reach their model through, in one pod
   or several of the `fournil` namespace with the gateway's labels, from Fournil's image, behind a
   Service `fournil-gateway` on port 7080. Mount the private key and the password of the gateway's
   database role there, and the configuration, of which it reads `[database]`:

   ```sh
   fournil gateway --private-key-file /run/secrets/fournil-gateway/fournil-gateway.pem
   ```

   Set the URL the run pods reach the Service at and the public key's path in
   `runner.kubernetes.gateway`. Give the pods 90 seconds to stop
   (`terminationGracePeriodSeconds`): a replica ends its calls under way for up to a minute.

5. Give run pods a Service in front of Fournil's pod on the port of the
   [broker](/architecture/broker/), and set its URL in `runner.kubernetes.broker`. To run the broker in
   pods of its own, leave `listen` out of that section, run
   [`fournil broker`](/reference/command-line/#fournil-broker) from Fournil's image in one pod or several of the
   `fournil` namespace, labelled `app.kubernetes.io/name: fournil` and `app.kubernetes.io/component: broker`,
   and put the Service in front of them. Mount the configuration and the password of the broker's database role there, and no other secret.
   A replica holds at most 64 connections from one address, so that a run keeps none from the others: let it
   see the pods' own addresses, with no network that rewrites them and no sidecar proxy in front of it.

6. Keep the database owner's password and each role's in Secrets of their own, and run
   [`fournil migrate`](/operate/deploy/#migrating-the-database) once, as a Job from Fournil's
   image that mounts the owner's Secret and the roles', before
   `fournil standalone` and `fournil gateway` start, and again after each upgrade. Fournil's pod
   mounts the scheduler's and the UI's Secrets, the gateway's pods the gateway's, and neither the
   owner's.

   ```sh
   for role in scheduler ui gateway; do openssl rand -base64 -out "postgres-$role-password" 24; done
   ```

   ```sh
   kubectl create secret generic fournil-postgres-scheduler --namespace fournil --from-file=password=postgres-scheduler-password
   ```

   ```sh
   kubectl create secret generic fournil-postgres-ui --namespace fournil --from-file=password=postgres-ui-password
   ```

   ```sh
   kubectl create secret generic fournil-postgres-gateway --namespace fournil --from-file=password=postgres-gateway-password
   ```

7. Set [`[runner.kubernetes]`](/reference/configuration/#runnerkubernetes) in the configuration,
   and start `fournil standalone` in the cluster, from Fournil's image and under the service account
   `fournil/fournil`.

:::note[What Fournil checks]
`fournil standalone` refuses to start when no NetworkPolicy of the namespace isolates the run pods, or
when a run pod it starts there reaches the API server, its node or a cloud's metadata endpoint.
A run namespace serves one Fournil instance: each deletes, at start, the run pods it finds there.
:::
