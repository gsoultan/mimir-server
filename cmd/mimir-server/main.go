// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

// Command mimir-server serves mimir models over Connect, gRPC and a web UI.
package main

import (
	"cmp"
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io/fs"
	"log/slog"
	"net"
	"net/http"
	"os"
	"os/signal"
	goruntime "runtime"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"time"

	mim "github.com/gsoultan/mimir-model"
	"github.com/gsoultan/mimir/backend/cpu"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/api"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/cluster"
	"github.com/gsoultan/mimir-server/internal/config"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/gpucloud"
	"github.com/gsoultan/mimir-server/internal/memguard"
	"github.com/gsoultan/mimir-server/internal/obs"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir-server/internal/secret"
	"github.com/gsoultan/mimir-server/internal/server"
	"github.com/gsoultan/mimir-server/internal/setup"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
	"github.com/gsoultan/mimir-server/internal/update"
	"github.com/gsoultan/mimir-server/internal/webhook"
	builtin "github.com/gsoultan/mimir-server/internal/worker"
	"github.com/gsoultan/mimir-server/web"
	"github.com/gsoultan/mimir-server/worker"
)

// version is reported by workers; set with -ldflags "-X main.version=...".
var version = "dev"

// restart is set when an update is ready: once run returns, main starts
// the new version in this process's place.
var restart atomic.Bool

func main() {
	// A newer version an update kept in the data folder runs in place of
	// this one.
	data := update.DataDir(os.Args[1:])
	if bin := update.Launch(data, version, os.Stderr); bin != "" {
		if err := update.Exec(bin); err != nil {
			fmt.Fprintln(os.Stderr, "mimir-server: couldn't start the updated version:", err)
		}
	}
	if len(os.Args) > 1 {
		if cmd, ok := commands[os.Args[1]]; ok {
			if err := cmd(os.Args[2:]); err != nil {
				fmt.Fprintf(os.Stderr, "mimir-server %s: %v\n", os.Args[1], err)
				os.Exit(1)
			}
			return
		}
	}
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, "mimir-server:", err)
		os.Exit(1)
	}
	if restart.Load() {
		bin := update.Launch(data, version, os.Stderr)
		if bin == "" {
			// Exit with an error so the service manager starts it again.
			fmt.Fprintln(os.Stderr, "mimir-server: the update isn't there any more; exiting to be started again")
			os.Exit(1)
		}
		if err := update.Exec(bin); err != nil {
			fmt.Fprintln(os.Stderr, "mimir-server: couldn't start the updated version:", err)
			os.Exit(1)
		}
	}
}

// commands are the ways to run mimir-server other than serving.
var commands = map[string]func(args []string) error{
	"setup":   runSetup,
	"backup":  runBackup,
	"restore": runRestore,
	"migrate": runMigrate,
}

func run() error {
	addr := flag.String("addr", envOr("MIMIR_ADDR", ":8080"), "address to listen on, such as :8080 for every interface or 127.0.0.1:8080 for this machine only ($MIMIR_ADDR)")
	data := flag.String("data", "./data", "directory for model weights, datasets and training checkpoints")
	databaseURL := flag.String("database-url", os.Getenv("MIMIR_DATABASE_URL"), "console: the PostgreSQL database for the server's own records, such as postgres://mimir:secret@localhost:5432/mimir ($MIMIR_DATABASE_URL); without it the configuration file's is used, and without that the console opens first-run setup")
	logDatabaseURL := flag.String("log-database-url", os.Getenv("MIMIR_LOG_DATABASE_URL"), "console: a second PostgreSQL database for the audit log; empty keeps it in the main one ($MIMIR_LOG_DATABASE_URL)")
	configFile := flag.String("config", os.Getenv(config.Env), "console: the configuration file first-run setup writes and later starts read ($MIMIR_CONFIG); default <data>/mimir.json. Flags and environment variables come first")
	allowPrivate := flag.Bool("allow-private-webhooks", false, "let webhooks point at local and private addresses (for development)")
	role := flag.String("role", "standalone", "standalone (the console and a worker in one), console (the web app and API; workers run the models) or worker (runs models for a console)")
	tasks := flag.String("tasks", os.Getenv("MIMIR_WORKER_TASKS"), "worker: the work it takes: all (predictions and training, the default), serve (predictions only) or train (training runs only), so training machines and serving machines stay apart ($MIMIR_WORKER_TASKS)")
	tlsCert := flag.String("tls-cert", "", "console: serve TLS with this certificate file")
	tlsKey := flag.String("tls-key", "", "console: the key for -tls-cert")
	tlsAuto := flag.Bool("tls-auto", false, "console: serve TLS with a certificate made in the data folder; workers check it by fingerprint")
	plainWorkers := flag.Bool("allow-plain-workers", false, "console: let workers on other machines connect without encryption (a private network you trust)")
	serverURL := flag.String("server", "", "worker: the console to join, such as https://mimir.example.com")
	token := flag.String("token", os.Getenv("MIMIR_WORKER_TOKEN"), "worker: the token made under Settings → Workers ($MIMIR_WORKER_TOKEN)")
	name := flag.String("name", "", "worker: a name for the logs")
	capacity := flag.Int("capacity", 0, "worker: how many tasks to run at once (default: the CPU count)")
	gpus := flag.Int("gpus", 0, "how many GPUs one training run uses together, each taking a share of every batch (default: every GPU)")
	maxModelMB := flag.Int("max-model-mb", 256, "console: the largest model file an upload may be, in MB; a GGUF language model is often larger. The console streams uploads to disk, so their size takes disk rather than memory")
	trustedProxies := flag.String("trusted-proxies", os.Getenv("MIMIR_TRUSTED_PROXIES"), "console: comma-separated addresses and CIDR ranges of reverse proxies whose X-Forwarded-For and X-Forwarded-Proto headers to believe, such as 10.0.0.0/8,127.0.0.1; by default no one's are ($MIMIR_TRUSTED_PROXIES)")
	secretKeyFile := flag.String("secret-key-file", os.Getenv("MIMIR_SECRET_KEY_FILE"), "console: file holding the key stored secrets are encrypted with, 32 bytes as base64 or hex ($MIMIR_SECRET_KEY_FILE); $MIMIR_SECRET_KEY, the key itself, comes first; with neither, the key is <data>/secret.key, made on first start")
	metricsToken := flag.String("metrics-token", os.Getenv("MIMIR_METRICS_TOKEN"), "console: require this bearer token to read /metrics ($MIMIR_METRICS_TOKEN); empty serves it to anyone who can reach the port")
	insecure := flag.Bool("insecure", false, "worker: allow an http:// console on another machine (a private network you trust)")
	env := envDefaults{}
	exitWhenIdle := flag.Duration("exit-when-idle", env.duration("MIMIR_WORKER_EXIT_WHEN_IDLE", 0), "worker: stop once nothing has run for this long, such as 5m, for a machine rented by the minute; 0 keeps it running ($MIMIR_WORKER_EXIT_WHEN_IDLE). $"+worker.KeyEnv+", when set, is the worker's key, in place of the key file in -data")
	predictTimeout := flag.Duration("predict-timeout", env.duration("MIMIR_PREDICT_TIMEOUT", api.DefaultPredictTimeout), "console: the longest one prediction may take, loading the model included, here or on a worker ($MIMIR_PREDICT_TIMEOUT)")
	helperModels := flag.String("helper-models", envOr("MIMIR_HELPER_MODELS", string(api.HelpersAuto)), "console: whether a language model answers with a much smaller one of its team that writes with the same tokens guessing ahead: auto (on a GPU, where it is faster), on or off ($MIMIR_HELPER_MODELS)")
	predictBatch := flag.Int("predict-batch", env.int("MIMIR_PREDICT_BATCH", runtime.DefaultBatching.Max), "console and worker: the most predictions to one model to run together as one batch when they queue up; 1 runs each alone ($MIMIR_PREDICT_BATCH)")
	predictBatchWait := flag.Duration("predict-batch-wait", env.duration("MIMIR_PREDICT_BATCH_WAIT", runtime.DefaultBatching.Wait), "console and worker: how long a runner that found fewer than -predict-batch predictions waiting holds them for more before it runs; 0 runs at once ($MIMIR_PREDICT_BATCH_WAIT)")
	workerIdle := flag.Duration("worker-idle-timeout", env.duration("MIMIR_WORKER_IDLE_TIMEOUT", cluster.DefaultIdleTimeout), "console: how long a worker may go silent (it heartbeats every 15s) before its link is dropped and its tasks fail ($MIMIR_WORKER_IDLE_TIMEOUT)")
	cacheMB := flag.Int("model-cache-mb", env.int("MIMIR_MODEL_CACHE_MB", api.DefaultModelCacheBytes>>20), "console and worker: how many MB of models to keep loaded, by file size; the least recently used are dropped first, and the last one loaded always stays; 0 for no limit ($MIMIR_MODEL_CACHE_MB)")
	maxUploads := flag.Int("max-uploads", env.int("MIMIR_MAX_UPLOADS", server.DefaultMaxUploads), "console: how many model and dataset uploads to take at once; each is held in memory, so more are refused until one finishes ($MIMIR_MAX_UPLOADS)")
	trainingJobs := flag.Int("training-jobs", env.int("MIMIR_TRAINING_JOBS", 0), "console: how many training jobs run at once (default: one per training slot of the connected workers, plus one for a standalone server that trains here, at least 2) ($MIMIR_TRAINING_JOBS)")
	readData := flag.Bool("read-data", env.bool("MIMIR_WORKER_READ_DATA", false), "worker: read PostgreSQL and MySQL databases on this machine's network for the console, for connections that name this worker, when the console can't reach them itself ($MIMIR_WORKER_READ_DATA)")
	trainHere := flag.Bool("train-here", env.bool("MIMIR_TRAIN_HERE", true), "standalone: train runs in this process when no worker takes them, until Settings → Workers says otherwise; false leaves every run to workers, so training never slows the API served here ($MIMIR_TRAIN_HERE)")
	webhookWorkers := flag.Int("webhook-workers", env.int("MIMIR_WEBHOOK_WORKERS", 0), "console: how many webhooks are sent to at once; each webhook still gets its events one at a time, in order (default 8) ($MIMIR_WEBHOOK_WORKERS)")
	memoryLimit := flag.String("memory-limit", os.Getenv("MIMIR_MEMORY_LIMIT"), "console and worker: the most memory this process lets itself use, such as 6GiB or 75% (of the container's or machine's memory), or off; as it nears it, loaded models are let go, training here waits or stops and goes back in the queue, and new model loads and uploads are turned away, so the process slows down instead of running out. Default: $GOMEMLIMIT, else 85% of the container's memory limit, else of the machine's ($MIMIR_MEMORY_LIMIT)")
	updates := flag.Bool("updates", env.bool("MIMIR_UPDATES", true), "console: let admins check for new versions and install them from the About page, by hand or automatically; the server asks GitHub only when someone checks or automatic updates are on. false turns both off, for a server whose upgrades come from a package manager or a new image only ($MIMIR_UPDATES)")
	bf16 := flag.Bool("bf16", env.bool("MIMIR_BF16", false), "console and worker: train and run models with bfloat16 matrix products on CPUs with Intel AMX (Xeon from Sapphire Rapids on), about 1.6 times faster training of deep table models for a tenth of a point of accuracy or less; elsewhere it changes nothing ($MIMIR_BF16)")
	modelKeys := flag.String("trusted-model-keys", os.Getenv("MIMIR_TRUSTED_MODEL_KEYS"), "console: file of the public keys whose signed .mim files uploads may be, as mim-sign -keygen writes them (PEM, or one base64 key per line); a signed file by any other key, or one changed since it was signed, is refused ($MIMIR_TRUSTED_MODEL_KEYS)")
	requireSigned := flag.Bool("require-signed-models", env.bool("MIMIR_REQUIRE_SIGNED_MODELS", false), "console: refuse every uploaded model that isn't a .mim file signed by one of -trusted-model-keys ($MIMIR_REQUIRE_SIGNED_MODELS)")
	flag.Parse()
	if err := env.err(); err != nil {
		return err
	}
	signing := api.ModelSigning{Required: *requireSigned}
	if *modelKeys != "" {
		b, err := os.ReadFile(*modelKeys)
		if err != nil {
			return fmt.Errorf("-trusted-model-keys: %w", err)
		}
		if signing.Keys, err = mim.ParsePublicKeys(b); err != nil {
			return fmt.Errorf("-trusted-model-keys: %w", err)
		}
		if len(signing.Keys) == 0 {
			return fmt.Errorf("-trusted-model-keys: %s holds no keys", *modelKeys)
		}
	}
	if err := signing.Validate(); err != nil {
		return fmt.Errorf("-require-signed-models: %w", err)
	}
	if *trainingJobs < 0 || *webhookWorkers < 0 {
		return errors.New("-training-jobs and -webhook-workers can't be negative")
	}
	memLimit, err := memguard.Parse(*memoryLimit)
	if err != nil {
		return fmt.Errorf("-memory-limit: %w", err)
	}

	// Lines logged with a request's context carry its request id.
	log := slog.New(obs.NewLogHandler(slog.NewJSONHandler(os.Stderr, nil)))
	slog.SetDefault(log) // for what logs without a logger of its own, such as a recovered panic
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	if *bf16 {
		if cpu.SetMatMulBFloat16(true) {
			log.Info("bf16: matrix products in bfloat16 on AMX")
		} else {
			log.Warn("bf16: this CPU has no AMX, so matrix products stay in float32")
		}
	}

	spread := useGPUs(*gpus, log)

	// Traces go to an OpenTelemetry collector when OTEL_EXPORTER_OTLP_ENDPOINT
	// names one; see package obs.
	endTracing, err := obs.SetupTracing(ctx, "mimir-"+*role, *role, version)
	if err != nil {
		return fmt.Errorf("tracing: %w", err)
	}
	defer func() {
		flush, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		if err := endTracing(flush); err != nil {
			log.Warn("tracing: couldn't send the last spans", "error", err)
		}
	}()
	if obs.TracingOn() {
		log.Info("tracing: sending spans over OTLP", "service", "mimir-"+*role)
	}

	switch *role {
	case "worker":
		if *serverURL == "" || *token == "" {
			return errors.New("a worker needs -server and -token (or $MIMIR_WORKER_TOKEN)")
		}
		log.Info("worker: starting", "server", *serverURL, "data", *data, "tasks", cmp.Or(*tasks, "all"), "version", version)
		if err := os.MkdirAll(*data, 0o700); err != nil {
			return err
		}
		cacheBytes := int64(*cacheMB) << 20
		if cacheBytes <= 0 {
			cacheBytes = -1 // no limit
		}
		kind, err := worker.ParseTasks(*tasks)
		if err != nil {
			return fmt.Errorf("-tasks: %w", err)
		}
		memory := memguard.New(memguard.Config{Limit: memLimit, Log: log, Name: "worker"})
		runtime.ThrottleCompute(memory, computeShare(memory.Limit()))
		var key ed25519.PrivateKey
		if v := os.Getenv(worker.KeyEnv); v != "" {
			if key, err = worker.ParseKey(v); err != nil {
				return fmt.Errorf("$%s: %w", worker.KeyEnv, err)
			}
		}
		// The console shows the device, so a GPU in use is plain to see.
		device := goruntime.GOOS + "/" + goruntime.GOARCH
		if dev := tensor.DefaultDevice(); dev.Name() != "cpu" {
			device += ", " + dev.String()
		}
		cfg := worker.Config{Server: *serverURL, Token: *token, Name: *name, Device: device, Capacity: *capacity, Tasks: kind, Version: version, Log: log, DataDir: *data, Insecure: *insecure, CacheBytes: cacheBytes, Key: key, ExitWhenIdle: *exitWhenIdle, MemoryLimit: memLimit, Memory: memory, GPUs: spread}
		if *readData {
			cfg.Reader = dataReader{}
			log.Info("worker: reads databases for the console")
		}
		err = worker.Run(ctx, cfg, builtin.Builtin(*data, memory.Limit()))
		if errors.Is(err, context.Canceled) {
			return nil
		}
		return err
	case "server": // the old name
		*role = "console"
	case "standalone", "console":
	default:
		return fmt.Errorf("unknown -role %q: use standalone, console or worker", *role)
	}
	local := *role == "standalone"
	// A standalone console answers predictions itself; whether it also
	// trains here is a setting (Settings → Workers), -train-here being
	// its default, so training can be kept off the machine that serves
	// the API.

	// Where to listen and whose forwarded headers to believe: -addr and
	// $MIMIR_ADDR come first, then what setup saved in the configuration
	// file; proxies from both are trusted.
	cfgPath := config.Path(*configFile, *data)
	addrFixed := os.Getenv("MIMIR_ADDR") != ""
	flag.Visit(func(f *flag.Flag) { addrFixed = addrFixed || f.Name == "addr" })
	if f, err := config.Read(cfgPath); err == nil {
		if f.Listen != "" && !addrFixed {
			*addr = f.Listen
		}
		*trustedProxies = joinList(*trustedProxies, f.TrustedProxies)
	}
	proxies, err := auth.ParseProxies(*trustedProxies)
	if err != nil {
		return fmt.Errorf("-trusted-proxies: %w", err)
	}

	tlsConfig, pin, err := server.TLS(*tlsCert, *tlsKey, *tlsAuto, *data)
	if err != nil {
		return err
	}
	// The listener starts early when first-run setup needs it, and the full
	// handler takes its place once setup is done, on the same port.
	var handler atomic.Pointer[http.Handler]
	newServer := func() *http.Server {
		return &http.Server{
			Addr:              *addr,
			Handler:           http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { (*handler.Load()).ServeHTTP(w, r) }),
			Protocols:         server.Protocols(),
			TLSConfig:         tlsConfig,
			ReadHeaderTimeout: 10 * time.Second,
			IdleTimeout:       2 * time.Minute,
		}
	}
	srv := newServer()
	errc := make(chan error, 1)
	listening := new(sync.Once)
	listen := func() {
		listening.Do(func() {
			go func() {
				log.Info("listening", "addr", *addr, "data", *data, "role", *role, "tls", tlsConfig != nil, "version", version)
				if tlsConfig != nil {
					errc <- srv.ListenAndServeTLS("", "")
					return
				}
				errc <- srv.ListenAndServe()
			}()
		})
	}

	// Flags and the environment come first, then the configuration file;
	// with neither the console has no database yet and opens setup.
	cfg := config.File{DatabaseURL: *databaseURL, LogDatabaseURL: *logDatabaseURL, SecretKeyFile: *secretKeyFile}
	if cfg.DatabaseURL == "" {
		f, err := config.Read(cfgPath)
		switch {
		case err == nil:
			log.Info("configuration: loaded", "path", cfgPath)
			cfg.DatabaseURL = f.DatabaseURL
			cfg.LogDatabaseURL = cmp.Or(cfg.LogDatabaseURL, f.LogDatabaseURL)
			cfg.SecretKeyFile = cmp.Or(cfg.SecretKeyFile, f.SecretKeyFile)
		case errors.Is(err, fs.ErrNotExist):
			done, err := firstRun(ctx, log, &handler, listen, errc, cfgPath, *data, *secretKeyFile, proxies, *addr, addrFixed)
			if err != nil {
				return err
			}
			if done == nil { // stopped before setup finished
				srv.Close()
				return nil
			}
			cfg = *done
			if done.TrustedProxies != "" {
				*trustedProxies = joinList(*trustedProxies, done.TrustedProxies)
				if proxies, err = auth.ParseProxies(*trustedProxies); err != nil {
					return fmt.Errorf("-trusted-proxies: %w", err)
				}
			}
			// Setup moved the console: stop listening where setup was
			// and listen at the new address, where the full console
			// starts. The address was checked as setup finished.
			if done.Listen != "" && done.Listen != *addr {
				log.Info("setup: moving to the new listen address", "from", *addr, "to", done.Listen)
				srv.Close()
				<-errc
				*addr = done.Listen
				srv = newServer()
				listening = new(sync.Once)
			}
		default:
			return err
		}
	}
	key, keySource, err := secret.Load(os.Getenv(secret.Env), cfg.SecretKeyFile, *data)
	if err != nil {
		return err
	}
	if keySource.Generated {
		log.Warn("secret key: made a new key for encrypting stored secrets; back it up with the database, which cannot be read without it", "path", keySource.Where)
	} else {
		log.Info("secret key: loaded", "from", keySource.Where)
	}
	box, err := secret.New(key)
	if err != nil {
		return err
	}
	if cfg, err = cfg.Open(box); err != nil {
		return err
	}
	storeOpts := []store.Option{store.WithSecretKey(key)}
	if cfg.LogDatabaseURL != "" && cfg.LogDatabaseURL != cfg.DatabaseURL {
		storeOpts = append(storeOpts, store.WithLogDatabase(cfg.LogDatabaseURL))
	}
	st, err := store.Open(ctx, cfg.DatabaseURL, *data, storeOpts...)
	if err != nil {
		return err
	}
	defer st.Close()
	log.Info("database ready", "database", store.Redact(cfg.DatabaseURL), "log_database", redactOrNone(cfg.LogDatabaseURL), "migration_steps", st.Applied(), "secrets_encrypted", st.Sealed())

	if *predictBatch < 1 || *predictBatchWait < 0 {
		log.Error("-predict-batch must be at least 1 and -predict-batch-wait not negative")
		os.Exit(2)
	}
	runtime.SetDefaultBatching(runtime.Batching{Max: *predictBatch, Wait: *predictBatchWait})
	if err := api.SetHelperModels(api.HelperModels(*helperModels)); err != nil {
		log.Error("-helper-models: " + err.Error())
		os.Exit(2)
	}
	// The console keeps within a memory budget, so it slows down and sheds
	// work rather than running out (see memguard).
	memory := memguard.New(memguard.Config{Limit: memLimit, Log: log, Name: "console"})
	// Training here keeps going in smaller pieces while memory is
	// critical, rather than being stopped.
	runtime.ThrottleCompute(memory, computeShare(memory.Limit()))
	svc := api.New(st, log)
	// Scores are worked out in memory; any a stopped server left
	// unfinished are marked failed, so none waits forever.
	if err := st.FailUnfinishedScores(ctx); err != nil {
		log.Warn("couldn't close unfinished benchmark scores", "error", err)
	}
	// Scorings a stopped server left running start over.
	if err := st.ResetRunningScorings(ctx); err != nil {
		log.Warn("couldn't queue unfinished scorings again", "error", err)
	}
	if err := st.ResetRunningSolutionRuns(ctx); err != nil {
		log.Warn("couldn't queue unfinished solutions again", "error", err)
	}
	// Visit plans a stopped server left half made are made again.
	if err := st.ResetRunningVisitPlans(ctx); err != nil {
		log.Warn("couldn't queue unfinished visit plans again", "error", err)
	}
	// Documents a stopped server left half read are read again.
	if err := st.ResetRunningDocuments(ctx); err != nil {
		log.Warn("couldn't queue unfinished documents again", "error", err)
	}
	if err := svc.LoadArchitectures(ctx); err != nil {
		log.Error("couldn't read the described model types", "error", err)
		os.Exit(1)
	}
	svc.AllowPrivateWebhooks = *allowPrivate
	svc.Pool = cluster.New(log)
	// Connections that name workers to read them are read through them.
	dbsource.SetRemote(cluster.Reader{Pool: svc.Pool})
	svc.Version = version
	svc.Pool.IdleTimeout = *workerIdle
	svc.PredictTimeout = *predictTimeout
	svc.MaxUploads = *maxUploads
	svc.ModelSigning = signing
	svc.SetModelCacheBytes(int64(max(*cacheMB, 0)) << 20)
	svc.WatchMemory(memory)
	svc.Pool.OnSample = svc.KeepSample
	svc.Pool.OnLink = svc.WorkerLinked
	svc.Local = local
	svc.TrainHereDefault = *trainHere
	if err := svc.LoadTrainingSetting(ctx); err != nil {
		return fmt.Errorf("training setting: %w", err)
	}
	if *updates {
		// An update, once ready, stops the server the way a signal does;
		// main then starts the new version.
		svc.Updater = &update.Updater{Current: version, DataDir: *data, Log: log, Restart: func() {
			restart.Store(true)
			stop()
		}}
	}
	if err := svc.LoadUpdatesSetting(ctx); err != nil {
		return fmt.Errorf("update setting: %w", err)
	}
	svc.MaxModelBytes = *maxModelMB << 20
	svc.AllowPlainWorkers = *plainWorkers
	svc.Proxies = proxies
	if proxies.Any() {
		log.Info("trusting forwarded headers", "proxies", proxies.String())
	}
	svc.ConsolePin = pin
	// With no accounts yet, the first owner needs a one-time token that
	// only someone who can read this log (or set the environment) knows.
	presetSetup := os.Getenv("MIMIR_SETUP_TOKEN")
	setupToken, err := svc.PrepareSetup(ctx, presetSetup)
	if err != nil {
		return fmt.Errorf("$MIMIR_SETUP_TOKEN: %w", err)
	}
	switch {
	case setupToken == "":
	case presetSetup != "":
		log.Info("no accounts yet: open the console and set it up with the token in $MIMIR_SETUP_TOKEN")
	default:
		log.Info("no accounts yet: open the console and set it up with this one-time setup token", "setup_token", setupToken)
	}

	// Webhook deliveries and housekeeping run in the background until the
	// server stops.
	var bg sync.WaitGroup
	bgCtx, stopBg := context.WithCancel(context.Background())
	// Deferred after st.Close, so it runs first: on every way out the
	// background work stops and finishes, including the last usage flush,
	// before the database closes under it.
	defer func() {
		stopBg()
		bg.Wait()
	}()
	dispatcher := webhook.New(st, log, *allowPrivate)
	dispatcher.OnGiveUp = func(ctx context.Context, w store.Webhook, d store.Delivery) {
		svc.Notifier.Notify(ctx, "Webhook "+w.Name+" is failing",
			fmt.Sprintf("mimir gave up sending a %s event to %s after %d tries.\nLast error: %s\n\nCheck the endpoint, then use Send again under Connect your apps.", d.EventType, w.URL, d.Attempts, d.Error))
	}
	dispatcher.Workers = *webhookWorkers
	svc.Kick = dispatcher.Kick
	// Each background loop starts again if it panics; none takes the
	// process with it.
	bg.Go(func() { memory.Run(bgCtx) })
	bg.Go(func() { safe.Loop(bgCtx, log, "webhook dispatcher", func() { dispatcher.Run(bgCtx, 5*time.Second) }) })
	bg.Go(func() { safe.Loop(bgCtx, log, "janitor", func() { janitor(bgCtx, st, log) }) })
	// Models doing worse in use than when trained, or asked questions
	// unlike their examples, are flagged once an hour.
	bg.Go(func() {
		t := time.NewTicker(time.Hour)
		defer t.Stop()
		safe.Loop(bgCtx, log, "quality check", func() {
			for {
				select {
				case <-bgCtx.Done():
					return
				case <-t.C:
					if err := svc.CheckQuality(bgCtx); err != nil {
						log.Error("quality: check", "error", err)
					}
					// Questions that stop looking like the examples, which
					// needs no feedback.
					if err := svc.CheckData(bgCtx); err != nil {
						log.Error("data: check", "error", err)
					}
				}
			}
		})
	})
	// Prediction counts and answers are written in batches, and once more
	// on the way out.
	bg.Go(func() {
		t := time.NewTicker(5 * time.Second)
		defer t.Stop()
		safe.Loop(bgCtx, log, "usage flush", func() {
			for {
				select {
				case <-bgCtx.Done():
					if err := svc.FlushUsage(context.Background()); err != nil {
						log.Error("usage: flush", "error", err)
					}
					if err := svc.FlushAnswers(context.Background()); err != nil {
						log.Error("answers: flush", "error", err)
					}
					return
				case <-t.C:
					if err := svc.FlushUsage(bgCtx); err != nil {
						log.Error("usage: flush", "error", err)
					}
					if err := svc.FlushAnswers(bgCtx); err != nil {
						log.Error("answers: flush", "error", err)
					}
				}
			}
		})
	})

	// Training runs several jobs at once; shutdown waits for them. A job cut
	// short by shutdown goes back in the queue and resumes from its
	// checkpoint.
	runner := training.New(st, log)
	runner.Jobs = *trainingJobs
	runner.Local = local
	runner.TrainHere = svc.TrainsHere
	runner.GroupWorkers = svc.GroupWorkers
	runner.Remote = svc.Pool
	runner.OnDone = svc.TrainingDone
	runner.WatchMemory(memory)

	// A GPU rented when training waits, if set up under
	// Settings → Workers.
	gpu := gpucloud.NewFleet(map[string]gpucloud.Cloud{
		gpucloud.ProviderModal:  gpucloud.NewModal(log),
		gpucloud.ProviderAWS:    gpucloud.NewAWS(),
		gpucloud.ProviderGCP:    gpucloud.NewGCP(),
		gpucloud.ProviderRunPod: gpucloud.NewRunPod(),
		gpucloud.ProviderLambda: gpucloud.NewLambda(),
		gpucloud.ProviderVast:   gpucloud.NewVast(),
	}, log)
	gpu.Wanted = svc.CloudGPUWanted
	gpu.Online = svc.Pool.Online
	gpu.ServesProgram = api.CanServeProgram()
	svc.GPU = gpu
	if err := svc.LoadCloudGPU(ctx); err != nil {
		return err
	}
	svc.KickTraining = func() {
		runner.Kick()
		gpu.Kick()
	}
	bg.Go(func() { safe.Loop(bgCtx, log, "GPU launcher", func() { gpu.Run(bgCtx) }) })
	svc.CancelTraining = runner.Cancel
	bg.Go(func() { safe.Loop(bgCtx, log, "training runner", func() { runner.Run(bgCtx) }) })
	bg.Go(func() { safe.Loop(bgCtx, log, "scoring runner", func() { svc.RunScorings(bgCtx, 30*time.Second) }) })
	bg.Go(func() { safe.Loop(bgCtx, log, "solution runner", func() { svc.RunSolutions(bgCtx, 30*time.Second) }) })
	bg.Go(func() {
		safe.Loop(bgCtx, log, "visit plan runner", func() { svc.RunVisitPlans(bgCtx, 30*time.Second) })
	})
	bg.Go(func() { safe.Loop(bgCtx, log, "document reader", func() { svc.RunDocuments(bgCtx, 30*time.Second) }) })
	bg.Go(func() {
		safe.Loop(bgCtx, log, "file reminders", func() { svc.RunFileReminders(bgCtx, 15*time.Minute) })
	})
	bg.Go(func() { safe.Loop(bgCtx, log, "automatic updates", func() { svc.RunUpdates(bgCtx, 6*time.Hour) }) })
	// A version an update kept is kept for good once it has served for a
	// minute; until then, one that keeps failing to start is set aside.
	bg.Go(func() {
		select {
		case <-bgCtx.Done():
			return
		case <-time.After(time.Minute):
		}
		from, err := update.Confirm(*data, version)
		switch {
		case err != nil:
			log.Warn("update: couldn't record that this version started", "error", err)
		case from != "":
			log.Info("update: now running the new version", "version", version, "from", from)
			svc.Updated(bgCtx, from)
		}
	})

	if *metricsToken == "" && !loopbackOnly(*addr) {
		log.Warn("/metrics is open to anyone who can reach this address; set -metrics-token ($MIMIR_METRICS_TOKEN) to require a token", "addr", *addr)
	}
	full := server.Handler(svc, st, web.Dist(), log, server.WithMetricsToken(*metricsToken))
	handler.Store(&full)
	listen()

	select {
	case err := <-errc:
		return err
	case <-ctx.Done():
	}
	log.Info("shutting down")
	shutdown, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	// A connected worker's link never ends on its own; end them all as
	// Shutdown starts, so it only waits for ordinary requests. Anything
	// still open when it runs out of time is closed.
	srv.RegisterOnShutdown(svc.Pool.Close)
	if err := srv.Shutdown(shutdown); err != nil && !errors.Is(err, http.ErrServerClosed) {
		log.Warn("shutdown: closing connections still open", "error", err)
		srv.Close()
	}
	return nil
}

// firstRun serves first-run setup until it finishes, then returns the
// configuration it wrote. It returns nil when the server is stopped first.
func firstRun(ctx context.Context, log *slog.Logger, handler *atomic.Pointer[http.Handler], listen func(), errc <-chan error, cfgPath, dataDir, keyFile string, proxies auth.Proxies, addr string, addrFixed bool) (*config.File, error) {
	key, err := setup.FindKey(os.Getenv(secret.Env), keyFile, dataDir)
	if err != nil {
		return nil, err
	}
	token := strings.TrimSpace(os.Getenv("MIMIR_SETUP_TOKEN"))
	preset := token != ""
	switch {
	case !preset:
		token = rand.Text()
	case len(token) < api.MinSetupToken:
		return nil, fmt.Errorf("$MIMIR_SETUP_TOKEN: the setup token needs at least %d characters", api.MinSetupToken)
	}
	s := setup.NewServer(token)
	s.DataDir, s.ConfigPath, s.Key, s.Proxies, s.Log = dataDir, cfgPath, key, proxies, log
	s.Listen, s.ListenFixed = addr, addrFixed
	h := server.SetupHandler(s, proxies, web.Dist(), log)
	handler.Store(&h)
	listen()
	if preset {
		log.Info("no configuration yet: open the console to set it up, with the token in $MIMIR_SETUP_TOKEN, or run `mimir-server setup`", "config", cfgPath)
	} else {
		log.Info("no configuration yet: open the console to set it up, with this one-time setup token, or run `mimir-server setup`", "config", cfgPath, "setup_token", token)
	}
	select {
	case f := <-s.Done:
		return &f, nil
	case err := <-errc:
		return nil, err
	case <-ctx.Done():
		return nil, nil
	}
}

func redactOrNone(u string) string {
	if u == "" {
		return ""
	}
	return store.Redact(u)
}

// janitor trims old history once an hour, by the retention settings.
func janitor(ctx context.Context, st *store.Store, log *slog.Logger) {
	t := time.NewTicker(time.Hour)
	defer t.Stop()
	for {
		r, err := api.LoadRetention(ctx, st)
		if err != nil {
			log.ErrorContext(ctx, "janitor: retention", "error", err)
		} else {
			audit := time.Duration(r.AuditDays) * 24 * time.Hour
			if r.AuditDays == 0 {
				audit = 100 * 365 * 24 * time.Hour // forever, as far as anyone cares
			}
			n, err := st.Trim(ctx, audit, time.Duration(r.DeliveryDays)*24*time.Hour)
			if err != nil {
				log.ErrorContext(ctx, "janitor: trim", "error", err)
			} else {
				rec, _ := json.Marshal(api.TrimRecord{Time: time.Now().UTC(), Rows: n})
				st.SetSetting(ctx, api.KeyTrim, string(rec))
				log.InfoContext(ctx, "janitor: trimmed", "rows", n)
			}
		}
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		}
	}
}

// envDefaults reads flag defaults from the environment, remembering the
// first value it couldn't parse.
type envDefaults struct{ bad error }

func (e *envDefaults) duration(name string, def time.Duration) time.Duration {
	v := os.Getenv(name)
	if v == "" {
		return def
	}
	d, err := time.ParseDuration(v)
	if err != nil || d <= 0 {
		e.fail(fmt.Errorf("$%s=%q: want a duration such as 30s or 2m", name, v))
		return def
	}
	return d
}

func (e *envDefaults) int(name string, def int) int {
	v := os.Getenv(name)
	if v == "" {
		return def
	}
	n, err := strconv.Atoi(v)
	if err != nil || n < 0 {
		e.fail(fmt.Errorf("$%s=%q: want a whole number", name, v))
		return def
	}
	return n
}

func (e *envDefaults) bool(name string, def bool) bool {
	v := os.Getenv(name)
	if v == "" {
		return def
	}
	b, err := strconv.ParseBool(v)
	if err != nil {
		e.fail(fmt.Errorf("$%s=%q: want true or false", name, v))
		return def
	}
	return b
}

func (e *envDefaults) fail(err error) {
	if e.bad == nil {
		e.bad = err
	}
}

func (e *envDefaults) err() error { return e.bad }

// computeShare is the part of a memory budget that computations may hold
// at once (see runtime.SetComputeBudget); the rest is for loaded models,
// requests and the runtime itself. 0 for no budget.
func computeShare(limit int64) int64 {
	if limit <= 0 {
		return 0
	}
	return limit / 4 * 3
}

// loopbackOnly reports whether addr listens only on this machine's
// loopback, where an open /metrics reaches no one else.
func loopbackOnly(addr string) bool {
	host, _, err := net.SplitHostPort(addr)
	if err != nil {
		return false
	}
	if host == "localhost" {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

// useGPUs has a training run take up to n GPUs together, every GPU for 0,
// when the default device is a GPU and there are several, and returns how
// many it takes (1 for one device).
func useGPUs(n int, log *slog.Logger) int {
	if tensor.DefaultDevice().Name() == "cpu" {
		return 1
	}
	devs := tensor.GPUs()
	if n > 0 && n < len(devs) {
		devs = devs[:n]
	}
	training.UseDevices(devs)
	if k := training.Devices(); k > 1 {
		log.Info("training: each run trains on several GPUs at once", "gpus", k)
	}
	return training.Devices()
}

// envOr returns the environment variable name, or def when it is empty.
func envOr(name, def string) string {
	if v := os.Getenv(name); v != "" {
		return v
	}
	return def
}

// joinList joins two comma-separated lists, either of which may be empty.
func joinList(a, b string) string {
	a, b = strings.TrimSpace(a), strings.TrimSpace(b)
	if a == "" || b == "" {
		return a + b
	}
	return a + "," + b
}
