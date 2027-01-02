# mimir on Kubernetes

A Helm chart for mimir-server: one **console** (the web app and the API)
and pools of **workers** that run and teach the models, scaled on CPU.

```sh
docker build --build-arg VERSION=v0.8.0 -t registry.example.com/mimir-server:0.8.0 .
docker push registry.example.com/mimir-server:0.8.0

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

## Keys and data

- `MIMIR_SECRET_KEY` encrypts the connection passwords and webhook
  secrets stored in the database. The chart makes one and keeps it in
  its Secret (also after `helm uninstall`); copy it somewhere safe, or
  set `secretKey` / `existingSecretKeySecret` yourself.
- The console's data volume (`console.persistence`) holds uploads,
  datasets and training checkpoints, so there is one console pod and it
  is replaced, not rolled.
- Updates come with a new image tag; the About page's updater is off.

## Updating

Make a backup first (**Settings → Database**), build and push the image of the
new version, and then:

```sh
helm upgrade mimir deploy/helm/mimir --reset-then-reuse-values
```

It keeps the values you gave and the keys the chart made, and takes the rest
from the new chart, the version of the image too (if you gave `image.tag`
yourself, add `--set image.tag=0.8.0`). The console's pod is replaced on the
same volume: everybody stays signed in and every model stays. Until the new pod
is ready nobody is answered, and how long that takes is up to how soon your
cluster starts it. The workers are replaced bit by bit, and work with a console
of the version before or after.

## Tracing and metrics

Set `env.OTEL_EXPORTER_OTLP_ENDPOINT` to an OpenTelemetry collector to
get traces from the console and every worker (see the repository README,
Tracing). `serviceMonitor.enabled` adds a Prometheus Operator
ServiceMonitor for `/metrics`, using `console.metricsToken` when set.
