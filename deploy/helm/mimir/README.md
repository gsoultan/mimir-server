# mimir on Kubernetes

A Helm chart for mimir-server: one **console** (the web app and the API)
and pools of **workers** that run and teach the models, scaled on CPU.

```sh
docker build --build-arg VERSION=v0.4.1 -t registry.example.com/mimir-server:0.4.1 .
docker push registry.example.com/mimir-server:0.4.1

helm install mimir deploy/helm/mimir \
  --set image.repository=registry.example.com/mimir-server \
  --set database.url='postgres://mimir:secret@postgres:5432/mimir'
```

The console needs a PostgreSQL database (`database.url`, or
`database.existingSecret` naming a Secret with `MIMIR_DATABASE_URL`).
Open it (the install notes say how) and set it up with the one-time
setup token it logs as `setup_token`.

## Workers

Until there is a worker token the console runs as `standalone` and
answers and teaches models itself. Make a token under **Settings →
Workers → Add a worker**, then:

```sh
helm upgrade mimir deploy/helm/mimir --reuse-values --set workers.token=mimirw_...
```

The console then runs as `console` and each pool in `workers.pools`
becomes a Deployment of workers:

| pool    | `-tasks` | scaling                               |
|---------|----------|---------------------------------------|
| `serve` | `serve`  | 2 to 10 pods, at 70% CPU (an HPA)     |
| `train` | `train`  | 1 pod; turn `autoscaling.enabled` on  |

Every worker pod presents the same key (`workers.key`, made at the first
install and kept), so all pods share the one token: the console ties a
token to the first key that uses it. A pool scales down slowly (ten
minutes), since a worker that goes loses the models it loaded; a training
run on a worker that stops goes back to the queue.

For GPU training, give the `train` pool `nvidia.com/gpu` limits and a
node selector, and an image built with the GPU backends: the
repository's Dockerfile builds one without them.

## The Rust server

The server is moving from Go to Rust a call at a time
(docs/rust-port.md). The image holds both, and with

```sh
helm upgrade mimir deploy/helm/mimir --reuse-values --set console.rust.enabled=true
```

the console pod runs the Rust server (`mimir-server-rs`) in front of the
Go one. Rust takes the service's port and serves the web app and the
calls moved to it. Every other request, including the worker link, goes
on to the Go server, which then listens on port 8081 and trusts only the
Rust server's forwarding headers. Both read and write the same data
volume. The Rust server is ready once the database and the Go server
answer. It reads at most `console.rust.maxUploads` uploads at once (4)
and holds each in memory up to 256 MiB, so its memory limit is 2Gi.
Setting it back to `false` returns to the Go server alone; nothing is
stored differently.

## Keys and data

- `MIMIR_SECRET_KEY` encrypts the connection passwords and webhook
  secrets stored in the database. The chart makes one and keeps it in
  its Secret (also after `helm uninstall`); copy it somewhere safe, or
  set `secretKey` / `existingSecretKeySecret` yourself.
- The console's data volume (`console.persistence`) holds uploads,
  datasets and training checkpoints, so there is one console pod and it
  is replaced, not rolled.
- Updates come with a new image tag; the About page's updater is off.

## Tracing and metrics

Set `env.OTEL_EXPORTER_OTLP_ENDPOINT` to an OpenTelemetry collector to
get traces from the console and every worker (see the repository README,
Tracing). `serviceMonitor.enabled` adds a Prometheus Operator
ServiceMonitor for `/metrics`, using `console.metricsToken` when set.
