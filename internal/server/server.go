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

// Package server wires the API and the web UI into one HTTP handler that
// speaks Connect, gRPC and gRPC-Web on the same port.
package server

import (
	"errors"
	"io/fs"
	"log/slog"
	"mime"
	"net/http"
	"os"
	"path"
	"path/filepath"
	"strconv"
	"strings"
	"time"

	"connectrpc.com/connect"
	"connectrpc.com/grpchealth"

	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/api"
	"github.com/gsoultan/mimir-server/internal/askdata"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/gpucloud"
	"github.com/gsoultan/mimir-server/internal/mcp"
	"github.com/gsoultan/mimir-server/internal/memguard"
	"github.com/gsoultan/mimir-server/internal/obs"
	"github.com/gsoultan/mimir-server/internal/openai"
	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir-server/internal/setup"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Request size limits. Models can be large; predictions are small. A
// server can take larger or only smaller models (see
// api.Service.MaxModelBytes).
const (
	maxModelBytes   = 256 << 20
	maxPredictBytes = 16 << 20
	// maxMediaBytes bounds a recording or a set of photos sent to ask a
	// speech or photo search model: about an hour of 16 kHz speech.
	maxMediaBytes = 128 << 20
)

// Option changes how Handler serves.
type Option func(*options)

type options struct {
	metricsToken string
}

// WithMetricsToken makes /metrics require "Authorization: Bearer <token>".
func WithMetricsToken(token string) Option {
	return func(o *options) { o.metricsToken = token }
}

// Handler returns the server's root handler.
func Handler(svc *api.Service, st *store.Store, ui fs.FS, log *slog.Logger, opts ...Option) http.Handler {
	var o options
	for _, opt := range opts {
		opt(&o)
	}
	mux := http.NewServeMux()
	metrics := obs.NewMetrics()
	svc.ObserveModels(metrics)
	metrics.WatchModelCache(svc.ModelCacheUsage)

	// Every RPC is counted and timed, then goes through the auth
	// interceptor, which signs callers in from their cookie or API key and
	// checks the procedure's permission. Answers under a kilobyte, such as
	// a prediction, go uncompressed: gzip costs more CPU than it saves.
	guard := connect.WithHandlerOptions(
		connect.WithInterceptors(metrics.Interceptor(), auth.Interceptor(st, svc.MustEnroll)),
		connect.WithCompressMinBytes(1024),
	)
	// Uploads take the configured limit, lower or higher than the default.
	// Workers fetch and send models already stored, which may predate a
	// lowered limit, so their link keeps at least the default.
	uploadBytes := maxModelBytes
	if svc.MaxModelBytes > 0 {
		uploadBytes = svc.MaxModelBytes
	}
	modelBytes := max(svc.MaxModelBytes, maxModelBytes)
	mux.Handle(mimirv1connect.NewModelServiceHandler(svc, guard, connect.WithReadMaxBytes(uploadBytes)))
	mux.Handle(mimirv1connect.NewPredictServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewMediaServiceHandler(svc, guard, connect.WithReadMaxBytes(maxMediaBytes)))
	mux.Handle(mimirv1connect.NewAuthServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewUserServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewApiKeyServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewAuditServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewWebhookServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewSettingsServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewDatasetServiceHandler(svc, guard, connect.WithReadMaxBytes(maxModelBytes)))
	mux.Handle(mimirv1connect.NewConnectionServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewTemplateServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes), connect.WithSendMaxBytes(maxModelBytes)))
	mux.Handle(mimirv1connect.NewTrainingServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewBenchmarkServiceHandler(svc, guard, connect.WithReadMaxBytes(maxModelBytes)))
	mux.Handle(mimirv1connect.NewScoringServiceHandler(svc, guard, connect.WithReadMaxBytes(maxModelBytes)))
	// Histories and solution lists come as uploaded files, as big as a
	// dataset's: a year of a chain's daily sales is easily over 16 MB.
	mux.Handle(mimirv1connect.NewVisitServiceHandler(svc, guard, connect.WithReadMaxBytes(maxModelBytes)))
	mux.Handle(mimirv1connect.NewDocumentServiceHandler(svc, guard, connect.WithReadMaxBytes(api.MaxDocumentBytes+maxPredictBytes)))
	mux.Handle(mimirv1connect.NewSolutionServiceHandler(svc, guard, connect.WithReadMaxBytes(maxModelBytes)))
	mux.Handle(mimirv1connect.NewTeamServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	mux.Handle(mimirv1connect.NewSignInServiceHandler(svc, guard, connect.WithReadMaxBytes(maxPredictBytes)))
	// Workers authenticate inside Link with their token; the interceptor
	// guards the unary calls as usual.
	mux.Handle(mimirv1connect.NewWorkerServiceHandler(svc, guard, connect.WithReadMaxBytes(modelBytes), connect.WithSendMaxBytes(modelBytes)))
	mux.Handle("GET /api/backup", backupHandler(st, log))
	mux.Handle("GET "+api.SSOPath, svc.SSOHandler())
	mux.Handle("POST /api/uploads", svc.UploadHandler(int64(uploadBytes)))
	mux.Handle("POST "+api.ExamplesPath, svc.ExamplesHandler(maxModelBytes))
	mux.Handle("GET "+api.ScoringPath, svc.ScoringResultsHandler())
	mux.Handle("GET "+api.SolutionPath, svc.SolutionResultsHandler())
	mux.Handle("GET "+api.SolutionKeyPath, svc.SolutionKeyHandler())
	mux.Handle("POST "+api.SolutionRunsPath, svc.SolutionRunsHandler())
	mux.Handle("GET "+api.SolutionRunPath, svc.SolutionRunHandler())
	mux.Handle("GET "+api.SolutionRunResultsPath, svc.SolutionRunResultsHandler())
	mux.Handle("GET "+api.SolutionFieldsV2Path, svc.SolutionFieldsV2Handler())
	mux.Handle("PUT "+api.SolutionFieldsV2Path, svc.SolutionFieldsV2Handler())
	mux.Handle("GET "+api.SolutionResultsV2Path, svc.SolutionResultsV2Handler())
	mux.Handle("GET "+api.SolutionKeyV2Path, svc.SolutionKeyV2Handler())
	mux.Handle("POST "+api.SolutionAnswersV2Path, svc.SolutionAnswersV2Handler())
	mux.Handle("GET "+api.SolutionRunResultsV2Path, svc.SolutionRunResultsV2Handler())
	mux.Handle("GET "+api.VisitPlanPath, svc.VisitPlanHandler())
	mux.Handle("GET "+api.StandalonePath, svc.StandaloneHandler())
	mux.Handle("GET "+gpucloud.ProgramPath, svc.ProgramHandler())
	mux.Handle("/v1/", openai.Handler(svc, st, log))
	mux.Handle(mcp.Path, mcp.Handler(svc, st, log))
	mux.Handle(askdata.Path, askdata.New(svc, st, log).Handler())
	// A health check is a few bytes; nothing bigger is read.
	mux.Handle(grpchealth.NewHandler(newHealthChecker(st.Ping), connect.WithInterceptors(metrics.Interceptor()), connect.WithReadMaxBytes(1<<10)))
	mux.Handle("GET /healthz", liveHandler())
	mux.Handle("GET /readyz", readyHandler(st.Ping, svc.Memory(), log))
	mux.Handle("GET /metrics", metrics.Handler(o.metricsToken))
	mux.Handle("/", uiHandler(ui))

	uploads := newUploadGate(svc.MaxUploads, smallUpload, int64(max(uploadBytes, maxModelBytes)))
	if g := svc.Memory(); g != nil {
		uploads.lowMemory = func() bool { return g.Level() == memguard.Critical }
		metrics.WatchMemory(g.Used, g.Limit, func() int { return int(g.Level()) })
	}
	metrics.WatchPanics(safe.Panics)
	// A handler that panics answers 500 and the server carries on; the
	// recovery sits inside the metrics, so the 500 is counted.
	return obs.RequestIDs(obs.TraceHTTP(metrics.HTTP(safe.HTTP(logRequests(harden(uploads.wrap(svc.WithConn(mux)), func() auth.Proxies { return svc.Proxies }), log), log), route), route))
}

// SetupHandler serves a console that has no configuration yet: the web UI,
// whose setup screen takes it from here, and the setup calls of
// AuthService. Every other call says the server isn't set up, and liveness
// probes pass while readiness ones fail.
func SetupHandler(s *setup.Server, proxies auth.Proxies, files fs.FS, log *slog.Logger) http.Handler {
	mux := http.NewServeMux()
	mux.Handle(mimirv1connect.NewAuthServiceHandler(s, connect.WithReadMaxBytes(1<<20)))
	notYet := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		// Connect's error shape, so the UI shows the message.
		msg := `{"code":"unavailable","message":"This server isn't set up yet. Finish setup first."}`
		if s.Finished() {
			msg = `{"code":"unavailable","message":"The server is starting. Try again in a moment."}`
		}
		w.Header().Set("Content-Type", "application/json")
		w.WriteHeader(http.StatusServiceUnavailable)
		w.Write([]byte(msg))
	})
	mux.Handle("/v1/", notYet)
	mux.Handle("GET /healthz", liveHandler())
	mux.Handle("GET /readyz", notYet)
	ui := uiHandler(files)
	mux.Handle("/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if p := r.URL.Path; strings.HasPrefix(p, "/mimir.v1.") || strings.HasPrefix(p, "/grpc.") || p == "/metrics" || p == "/api/backup" || p == "/api/uploads" {
			notYet(w, r)
			return
		}
		ui.ServeHTTP(w, r)
	}))
	return obs.RequestIDs(logRequests(harden(mux, func() auth.Proxies { return proxies }), log))
}

// route names a request's path for the HTTP metrics: one of a fixed set,
// so made-up URLs don't add series. RPCs are counted per procedure by the
// interceptor as well.
func route(r *http.Request) string {
	p := r.URL.Path
	switch {
	case p == "/healthz", p == "/readyz", p == "/metrics", p == "/api/backup", p == "/api/uploads":
		return p
	case strings.HasPrefix(p, "/mimir.v1."), strings.HasPrefix(p, "/grpc.health.v1."):
		return "rpc"
	case strings.HasPrefix(p, "/v1/"):
		return "openai"
	case p == mcp.Path:
		return "mcp"
	case p == "/api/ask-data":
		return "ask-data"
	case strings.HasPrefix(p, api.SSOPath):
		return "sso"
	}
	return "ui"
}

// harden refuses cross-site requests that carry a session cookie and adds
// the response headers that keep the UI from being framed or sniffed.
// Connect's JSON calls already need a CORS preflight that no other site
// passes; this is the second lock on the same door.
//
// HSTS goes out whenever the request came over HTTPS: TLS served here, or
// a trusted proxy's X-Forwarded-Proto.
func harden(next http.Handler, proxies func() auth.Proxies) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		h := w.Header()
		h.Set("X-Content-Type-Options", "nosniff")
		h.Set("X-Frame-Options", "DENY")
		h.Set("Referrer-Policy", "same-origin")
		h.Set("Permissions-Policy", "camera=(), microphone=(), geolocation=()")
		// No other site gets a handle on the UI's window, or embeds what
		// it serves.
		h.Set("Cross-Origin-Opener-Policy", "same-origin")
		h.Set("Cross-Origin-Resource-Policy", "same-origin")
		h.Set("Content-Security-Policy", "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; worker-src 'self' blob:; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'; object-src 'none'")
		https := proxies().HTTPS(r)
		if https {
			h.Set("Strict-Transport-Security", "max-age=31536000; includeSubDomains")
		}
		// Coming back from a sign-in provider is a cross-site navigation by
		// design; the callback checks its own state cookie instead.
		if auth.SessionTokenFor(r.Header, https) != "" && !auth.SameOrigin(r.Header, r.Host) && !ssoCallback(r) {
			http.Error(w, "Cross-site requests can't use your sign-in.", http.StatusForbidden)
			return
		}
		next.ServeHTTP(w, r)
	})
}

// ssoCallback reports whether r is a sign-in provider sending the browser
// back.
func ssoCallback(r *http.Request) bool {
	return r.Method == http.MethodGet && strings.HasPrefix(r.URL.Path, api.SSOPath) && strings.HasSuffix(r.URL.Path, "/callback")
}

// backupHandler sends an admin a pg_dump of the server's database, in
// pg_dump's custom format (restore it with pg_restore). It's a plain
// download rather than an RPC so the browser can save it. The dump goes to
// a temporary file first, so a pg_dump that fails half way is an error
// rather than a truncated download.
func backupHandler(st *store.Store, log *slog.Logger) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p, err := auth.Authenticate(r.Context(), st, r.Header, r.RemoteAddr)
		if err != nil || p == nil || p.Session == nil || p.Session.Pending || !p.Can(auth.SettingsManage) {
			http.Error(w, "Sign in as an admin to download a backup.", http.StatusForbidden)
			return
		}
		dir, err := os.MkdirTemp("", "mimir-backup-*")
		if err != nil {
			http.Error(w, "Couldn't make the backup.", http.StatusInternalServerError)
			return
		}
		defer os.RemoveAll(dir)
		path := filepath.Join(dir, "mimir.dump")
		if err := st.Backup(r.Context(), path); err != nil {
			if errors.Is(err, store.ErrBackupUnavailable) {
				http.Error(w, "This server can't make backups because pg_dump isn't installed where it runs. Back up the database with pg_dump --format=custom instead, or install the PostgreSQL client tools on the server.", http.StatusNotImplemented)
				return
			}
			log.ErrorContext(r.Context(), "backup", "error", err)
			http.Error(w, "Couldn't make the backup.", http.StatusInternalServerError)
			return
		}
		f, err := os.Open(path)
		if err != nil {
			http.Error(w, "Couldn't make the backup.", http.StatusInternalServerError)
			return
		}
		defer f.Close()
		w.Header().Set("Content-Type", "application/octet-stream")
		w.Header().Set("Content-Disposition", `attachment; filename="mimir-`+time.Now().UTC().Format("2006-01-02-150405")+`.dump"`)
		w.Header().Set("Cache-Control", "no-store")
		http.ServeContent(w, r, "mimir.dump", time.Now(), f)
	})
}

// Protocols enables HTTP/1.1 and HTTP/2, with TLS or without, so gRPC
// clients can connect either way. In production serve TLS (-tls-cert, or
// -tls-auto) or put a TLS-terminating proxy in front.
func Protocols() *http.Protocols {
	p := new(http.Protocols)
	p.SetHTTP1(true)
	p.SetHTTP2(true)
	p.SetUnencryptedHTTP2(true)
	return p
}

// uiHandler serves the single-page app. Unknown paths fall back to
// index.html so client-side routes survive a reload.
func uiHandler(ui fs.FS) http.Handler {
	files := http.FileServerFS(ui)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet && r.Method != http.MethodHead {
			http.Error(w, "method not allowed", http.StatusMethodNotAllowed)
			return
		}
		name := strings.TrimPrefix(path.Clean(r.URL.Path), "/")
		if name == "" {
			name = "index.html"
		}
		if _, err := fs.Stat(ui, name); errors.Is(err, fs.ErrNotExist) {
			if path.Ext(name) != "" {
				http.NotFound(w, r)
				return
			}
			name = "index.html"
		}
		if _, err := fs.Stat(ui, "index.html"); err != nil {
			http.Error(w, "The web UI isn't built. Run `make web`, or use the API directly.", http.StatusNotFound)
			return
		}
		switch {
		case strings.HasPrefix(name, "assets/"),
			strings.HasPrefix(name, "wasm/") && name != "wasm/runtime.json":
			// Vite and scripts/wasm.sh fingerprint these, so they never
			// change.
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		default:
			w.Header().Set("Cache-Control", "no-cache")
		}
		// The build stores Brotli and gzip copies of the app's scripts and
		// styles (web/scripts/compress.ts) and of the browser runtime
		// (scripts/wasm.sh). Send the smallest copy the browser takes.
		if name != "index.html" {
			name = precompressed(ui, w, r, name)
		}
		r2 := r.Clone(r.Context())
		r2.URL.Path = "/" + name
		if name == "index.html" {
			r2.URL.Path = "/"
		}
		files.ServeHTTP(w, r2)
	})
}

type statusWriter struct {
	http.ResponseWriter
	status int
}

func (w *statusWriter) WriteHeader(code int) {
	if w.status == 0 {
		w.status = code
	}
	w.ResponseWriter.WriteHeader(code)
}

func (w *statusWriter) Write(b []byte) (int, error) {
	if w.status == 0 {
		w.status = http.StatusOK
	}
	return w.ResponseWriter.Write(b)
}

// Flush passes through so gRPC and Connect streams, which connect-go
// checks for http.Flusher directly, can send as they go.
func (w *statusWriter) Flush() {
	if w.status == 0 {
		w.status = http.StatusOK
	}
	if f, ok := w.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

// Unwrap lets http.ResponseController reach the rest.
func (w *statusWriter) Unwrap() http.ResponseWriter { return w.ResponseWriter }

// logRequests logs each request, with its request id from the context.
// Successful probes and scrapes are left out: they come every few seconds
// and say nothing.
func logRequests(next http.Handler, log *slog.Logger) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		start := time.Now()
		sw := &statusWriter{ResponseWriter: w}
		next.ServeHTTP(sw, r)
		if quiet[r.URL.Path] && sw.status < 400 {
			return
		}
		log.LogAttrs(r.Context(), slog.LevelInfo, "request",
			slog.String("method", r.Method),
			slog.String("path", r.URL.Path),
			slog.String("proto", r.Proto),
			slog.Int("status", sw.status),
			slog.Int64("duration_ms", time.Since(start).Milliseconds()),
		)
	})
}

// encodings lists the stored copies uiHandler can send, smallest first.
var encodings = []struct{ token, ext string }{{"br", ".br"}, {"gzip", ".gz"}}

// precompressed returns the stored copy of name the request accepts, with
// its encoding headers set, or name itself when there is none.
func precompressed(ui fs.FS, w http.ResponseWriter, r *http.Request, name string) string {
	accepted := acceptedEncodings(r.Header.Get("Accept-Encoding"))
	stored := false
	for _, e := range encodings {
		if _, err := fs.Stat(ui, name+e.ext); err != nil {
			continue
		}
		stored = true
		if !accepted[e.token] {
			continue
		}
		ctype := mime.TypeByExtension(path.Ext(name))
		if ctype == "" {
			ctype = "application/octet-stream"
		}
		w.Header().Set("Content-Type", ctype)
		w.Header().Set("Content-Encoding", e.token)
		w.Header().Add("Vary", "Accept-Encoding")
		return name + e.ext
	}
	// With a stored copy, the answer depends on Accept-Encoding even when
	// the plain file goes out.
	if stored {
		w.Header().Add("Vary", "Accept-Encoding")
	}
	return name
}

// acceptedEncodings reads an Accept-Encoding header into the codings it
// allows, leaving out any it refuses with q=0.
func acceptedEncodings(header string) map[string]bool {
	out := map[string]bool{}
	for part := range strings.SplitSeq(header, ",") {
		token, params, _ := strings.Cut(part, ";")
		token = strings.ToLower(strings.TrimSpace(token))
		if token == "" {
			continue
		}
		if v, ok := strings.CutPrefix(strings.ToLower(strings.TrimSpace(params)), "q="); ok {
			if q, err := strconv.ParseFloat(strings.TrimSpace(v), 64); err == nil && q == 0 {
				continue
			}
		}
		out[token] = true
	}
	return out
}
