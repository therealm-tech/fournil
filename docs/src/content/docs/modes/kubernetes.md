---
title: Kubernetes
description: "Each component in pods of its own, as many of each as you choose, and each run in a pod of its own."
sidebar:
  order: 3
---

In this mode every [component](/architecture/what-runs-where/#kubernetes) of Fournil runs in pods of
its own, as many replicas of each as you choose, and `fournil runner` starts each run in a pod of its
own too, with no Secret but its own, no service account token, and a network limited to
DNS, the model gateway, the broker and the internet.

An instance that several teams share uses this mode, or [Docker Compose](/modes/docker-compose/)
without a cluster: in the [standalone](/modes/standalone/) mode, an agent of any workspace reads
what Fournil's account reads, the other workspaces' runs, transcripts and credentials included
([Run sandbox](/security/sandbox/)).

It needs:

- a cluster of Kubernetes 1.33 or later, whose nodes give a pod a user namespace of its own and whose
  CNI enforces NetworkPolicies;
- a PostgreSQL database, 16 or later, that the pods reach and the runs do not, and the account that
  owns it ([Prerequisites](/operate/deploy/#prerequisites));
- a registry the cluster pulls from.

The manifests are for [Kustomize](https://kustomize.io/), which `kubectl` includes, in
[deploy/kubernetes/](https://github.com/therealm-tech/fournil/tree/main/deploy/kubernetes): `base`
holds the components, and `example` an instance to copy.

## Set it up

From a clone of the repository:

1. Build the image pi runs in, the [tools image](/security/sandbox/#the-tools-image) the authors'
   commands run in and Fournil's, and push them to your registry:

   ```sh
   docker build --file runner-kubernetes/Dockerfile --tag registry.example.com/fournil-run:1.10.0 .
   ```

   ```sh
   docker build --tag registry.example.com/fournil-tools:1.10.0 tools-image
   ```

   ```sh
   docker build --file fournil/Dockerfile --tag registry.example.com/fournil:1.10.0 .
   ```

   ```sh
   for image in fournil-run fournil-tools fournil; do docker push "registry.example.com/$image:1.10.0"; done
   ```

   The images may also be [published ones](#the-published-images).

2. Copy the example to `instance`, which git ignores:

   ```sh
   cp -R deploy/kubernetes/example deploy/kubernetes/instance
   ```

   ```sh
   cd deploy/kubernetes/instance
   ```

   In `kustomization.yaml`, set Fournil's image, the web UI's public URL and the namespace of your
   ingress controller. In `fournil.toml`, set the database's URL, the images of the runs, the super
   admin's email, and [`allowed_hosts`](/reference/configuration/#allowed_hosts) for a GitLab instance
   or a model endpoint workspaces may connect to, or a registry their tools images may come from.

3. Put the secrets in `secrets/`: three key pairs, for the workspaces' credentials, the model gateway
   and the runners, the session key, and the passwords, all drawn at random:

   ```sh
   mkdir -m 0700 secrets
   ```

   ```sh
   for pair in model-credentials gateway runner; do openssl genpkey -algorithm X25519 -out "secrets/$pair.pem" && openssl pkey -in "secrets/$pair.pem" -pubout -out "secrets/$pair.pub"; done
   ```

   ```sh
   openssl rand -out secrets/ui-session.key 32
   ```

   ```sh
   for password in postgres-puller-password postgres-scheduler-password postgres-publisher-password postgres-runner-password postgres-broker-password postgres-gateway-password postgres-ui-password super-admin-password; do openssl rand -base64 -out "secrets/$password" 24; done
   ```

   Write the password of the database's owner in `secrets/postgres-password`.

   `kustomization.yaml` makes a Secret per component from these files, with those it reads and no
   other. A secret the configuration adds goes there too, such as a login provider's client secret in
   `fournil-ui`. When the cluster takes its Secrets from elsewhere, such as an external secret store,
   give them the same names and drop `secretGenerator`.

4. Apply it:

   ```sh
   kubectl apply --kustomize .
   ```

   The Job `fournil-migrate` brings the database to the schema of the image and gives each component
   its role. Until it has, the other pods refuse to start, and the cluster starts them again.

5. Send your ingress to the Service `fournil-ui`, port 8080, with TLS. Then sign in as the super admin,
   with the password in `secrets/super-admin-password`, and create a [workspace](/use/workspaces/).

:::caution[The ingress says who is calling]
The failed-login limits count per address, which the web UI reads in the last entry of
`X-Forwarded-For`. The ingress controller must write there the address it sees, and see the client's
own: behind a load balancer that hides it, everyone shares one address, and a few wrong passwords
refuse everyone's. The web UI takes connections from the ingress controller's namespace alone. One on
the nodes' network takes another rule in the patch of `fournil-ui`, an `ipBlock` of the nodes, or a
policy of Cilium's own there, which applies no `ipBlock` to a node.
:::

:::note[What the runner checks]
`fournil runner` refuses to start when no NetworkPolicy of the run namespace isolates the run pods, or
when a run pod it starts there reaches the API server, its node or a cloud's metadata endpoint.
A run namespace serves one Fournil instance: its runners delete the run pods there that none of them
follows.
:::

## The published images

Each [release `v<version>`](https://github.com/therealm-tech/fournil/releases) publishes Fournil's
images under that version, for amd64 and arm64:

| Image | What it holds |
| --- | --- |
| `ghcr.io/therealm-tech/fournil` | every component, with the web UI |
| `ghcr.io/therealm-tech/fournil-run` | the image each run's engine starts in, with pi |
| `ghcr.io/therealm-tech/fournil-tools` | the default [tools image](/security/sandbox/#the-tools-image) |
| `ghcr.io/therealm-tech/fournil-firewall` | the firewall of the [Docker Compose](/modes/docker-compose/) mode |

Deploy the images of one release together: Fournil and its run image change in step.

GitHub attests which commit and which workflow built each one. With the
[GitHub CLI](https://cli.github.com/), check an image before you deploy it:

```sh
gh attestation verify oci://ghcr.io/therealm-tech/fournil-run:<version> --repo therealm-tech/fournil --signer-workflow therealm-tech/fournil/.github/workflows/release.yaml --source-ref refs/tags/v<version>
```

It prints the digest it checked. Name the image by that digest, `ghcr.io/therealm-tech/fournil-run@sha256:…`
in `fournil.toml` for the runs, and likewise for the others. The image of each architecture has an
attested SBOM too, on its own digest, of the type `https://cyclonedx.org/bom`.

An image is not published with a vulnerability of high or critical severity that is known and has a
fix, in its Debian and npm packages ([Limitations](/security/limitations/)). A release never replaces
an image already published: a fix comes under a new version.

## Choose the replicas

`base` runs two replicas of each component. Set another number in your `kustomization.yaml`:

```yaml
replicas:
  - name: fournil-runner
    count: 4
```

[The roles apart](/architecture/what-runs-where/#the-roles-apart) says how the replicas of
each share the work: a second scheduler only waits for the first to stop.

The broker takes at most 64 connections from one address, so that a run keeps none from the others:
let it see the pods' own addresses, with no network that rewrites them and no sidecar proxy in front
of it.

## Adapt the network

The run pods alone reach the model gateway and the broker, the ingress controller's namespace alone the
web UI, and nothing the other components. What each component calls is limited too:

| Component | Reaches |
| --- | --- |
| broker | the cluster's DNS, and port 5432 of any address |
| model gateway | the cluster's DNS, and ports 5432 and 443 of any address but a cloud's metadata endpoints |
| the others | any address but a cloud's metadata endpoints, where DNS, 443 and 6443 alone are open |

Adapt these NetworkPolicies in your `kustomization.yaml`:

- for a database on another port than 5432, or a model endpoint on another than 443, patch
  `fournil-broker-egress` and `fournil-gateway-egress`;
- on nodes that run a DNS cache of their own, NodeLocal DNSCache, let these two reach its address too;
- a run reaches every public address: when the database has one, add it to the exceptions of the
  policy `fournil-runs`, or let the database take connections from Fournil's pods alone.

## Upgrade

A component goes on with the schema it started on, so stop them all before the new image migrates. A
Job never changes, so the former one goes too:

```sh
kubectl scale deployment --namespace fournil --selector app.kubernetes.io/name=fournil --replicas 0
```

```sh
kubectl delete job fournil-migrate --namespace fournil
```

```sh
kubectl wait pod --namespace fournil --selector app.kubernetes.io/name=fournil --for delete --timeout 11m
```

```sh
kubectl apply --kustomize .
```

A change of the configuration or of a password takes no stop: delete the Job, then apply. Kustomize names
each ConfigMap and Secret after its content, so the pods that read it are replaced; restart them
yourself when the Secrets come from elsewhere. The former ones stay in the cluster: delete them, after
a password leaked above all. A key pair is not replaced this way but
[rotated](/operate/deploy/#rotating-the-credentials-key-pair): the credentials sealed to the former one
would no longer open.
