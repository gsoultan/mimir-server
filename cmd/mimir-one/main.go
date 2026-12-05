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

// Command mimir-one answers with one model over HTTP, without the rest of
// the server: no database, no web app, no accounts. Download a model's
// pack from its page on the server (Where it runs > Run it on its own),
// then run this program in the pack's folder.
//
//	POST /predict  {"fields": {"column": "value"}} or {"input": [numbers]}
//	GET  /         what the model reads and answers
//	GET  /healthz  ok
package main

import (
	"context"
	"errors"
	"flag"
	"log/slog"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"syscall"
	"time"

	"github.com/gsoultan/mimir-server/internal/standalone"
)

func main() {
	addr := flag.String("addr", envOr("MIMIR_ONE_ADDR", ":8080"), "address to listen on ($MIMIR_ONE_ADDR)")
	dir := flag.String("dir", envOr("MIMIR_ONE_DIR", ""), "folder holding model.json and model.mim (default: this program's folder, else the current one) ($MIMIR_ONE_DIR)")
	token := flag.String("token", os.Getenv("MIMIR_ONE_TOKEN"), "when set, questions must send Authorization: Bearer <token> ($MIMIR_ONE_TOKEN)")
	flag.Parse()
	log := slog.New(slog.NewJSONHandler(os.Stderr, nil))

	info, weights, err := standalone.Read(findDir(*dir))
	if err != nil {
		log.Error("can't read the model", "err", err)
		os.Exit(1)
	}
	h, err := standalone.Handler(info, weights, *token)
	if err != nil {
		log.Error("can't load the model", "err", err)
		os.Exit(1)
	}
	srv := &http.Server{Addr: *addr, Handler: h, ReadHeaderTimeout: 10 * time.Second}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()
	go func() {
		<-ctx.Done()
		shut, cancel := context.WithTimeout(context.Background(), 10*time.Second)
		defer cancel()
		srv.Shutdown(shut)
	}()
	log.Info("answering", "model", info.Name, "addr", *addr)
	if err := srv.ListenAndServe(); err != nil && !errors.Is(err, http.ErrServerClosed) {
		log.Error("stopped", "err", err)
		os.Exit(1)
	}
}

func envOr(name, def string) string {
	if v := os.Getenv(name); v != "" {
		return v
	}
	return def
}

// findDir is the folder to read the model from: dir when set, else this
// program's own folder when it holds one, else the current folder.
func findDir(dir string) string {
	if dir != "" {
		return dir
	}
	if exe, err := os.Executable(); err == nil {
		d := filepath.Dir(exe)
		if _, err := os.Stat(filepath.Join(d, standalone.InfoFile)); err == nil {
			return d
		}
	}
	return "."
}
