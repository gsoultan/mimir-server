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

package obs

import (
	"bytes"
	"context"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"go.opentelemetry.io/otel"
	"go.opentelemetry.io/otel/codes"
	"go.opentelemetry.io/otel/propagation"
	sdktrace "go.opentelemetry.io/otel/sdk/trace"
	"go.opentelemetry.io/otel/sdk/trace/tracetest"
)

func recordSpans(t *testing.T) *tracetest.SpanRecorder {
	t.Helper()
	rec := tracetest.NewSpanRecorder()
	tp := sdktrace.NewTracerProvider(sdktrace.WithSpanProcessor(rec))
	prev, prevProp := otel.GetTracerProvider(), otel.GetTextMapPropagator()
	otel.SetTracerProvider(tp)
	otel.SetTextMapPropagator(propagation.TraceContext{})
	t.Cleanup(func() { otel.SetTracerProvider(prev); otel.SetTextMapPropagator(prevProp) })
	return rec
}

// TestTraceHTTP continues a caller's trace, names the span by route, and
// carries it into what the request does, a worker's task included.
func TestTraceHTTP(t *testing.T) {
	rec := recordSpans(t)
	var carried map[string]string
	h := TraceHTTP(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, span := Start(r.Context(), "worker predict")
		carried = Inject(ctx)
		span.End()
		w.WriteHeader(http.StatusBadGateway)
	}), func(*http.Request) string { return "/mimir.v1.PredictService/Predict" })

	const caller = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
	req := httptest.NewRequest("POST", "/mimir.v1.PredictService/Predict", nil)
	req.Header.Set("traceparent", caller)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)

	spans := rec.Ended()
	if len(spans) != 2 {
		t.Fatalf("%d spans", len(spans))
	}
	child, server := spans[0], spans[1]
	if server.Name() != "POST /mimir.v1.PredictService/Predict" || server.Status().Code != codes.Error {
		t.Errorf("server span %q, status %v", server.Name(), server.Status())
	}
	if got := server.SpanContext().TraceID().String(); got != "4bf92f3577b34da6a3ce929d0e0e4736" {
		t.Errorf("trace %s, want the caller's", got)
	}
	if child.Parent().SpanID() != server.SpanContext().SpanID() {
		t.Error("the worker span is not the request's child")
	}
	if !strings.Contains(w.Header().Get("Traceresponse"), "4bf92f3577b34da6a3ce929d0e0e4736") {
		t.Errorf("Traceresponse %q", w.Header().Get("Traceresponse"))
	}

	// A worker reading the task's trace context continues the same trace.
	ctx := Extract(context.Background(), carried)
	_, span := Start(ctx, "predict on worker")
	span.End()
	last := rec.Ended()[2]
	if last.SpanContext().TraceID() != server.SpanContext().TraceID() || last.Parent().SpanID() != child.SpanContext().SpanID() {
		t.Error("the worker's span left the trace")
	}

	// Log lines written in a traced request name the trace.
	var buf bytes.Buffer
	log := slog.New(NewLogHandler(slog.NewJSONHandler(&buf, nil)))
	log.InfoContext(ctx, "hello")
	if !strings.Contains(buf.String(), `"trace_id":"4bf92f3577b34da6a3ce929d0e0e4736"`) {
		t.Errorf("log line %s", buf.String())
	}
}

func TestTracingOff(t *testing.T) {
	t.Setenv("OTEL_EXPORTER_OTLP_ENDPOINT", "")
	t.Setenv("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "")
	if TracingOn() {
		t.Fatal("on with no endpoint")
	}
	if env, secrets := TracingEnv(); len(env)+len(secrets) != 0 {
		t.Fatalf("TracingEnv = %v, %v", env, secrets)
	}
	if Inject(context.Background()) != nil {
		t.Fatal("a context with no trace injects one")
	}
	t.Setenv("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318")
	t.Setenv("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer x")
	if !TracingOn() {
		t.Fatal("off with an endpoint")
	}
	env, secrets := TracingEnv()
	if env["OTEL_EXPORTER_OTLP_ENDPOINT"] != "http://collector:4318" || secrets["OTEL_EXPORTER_OTLP_HEADERS"] != "authorization=Bearer x" || env["OTEL_EXPORTER_OTLP_HEADERS"] != "" {
		t.Fatalf("TracingEnv = %v, %v", env, secrets)
	}
	t.Setenv("OTEL_SDK_DISABLED", "true")
	if TracingOn() {
		t.Fatal("on while disabled")
	}
}

// TestSetupTracingSends sends a span to an OTLP/HTTP collector.
func TestSetupTracingSends(t *testing.T) {
	got := make(chan string, 4)
	col := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		got <- r.Method + " " + r.URL.Path
		w.WriteHeader(http.StatusOK)
	}))
	defer col.Close()
	t.Setenv("OTEL_EXPORTER_OTLP_ENDPOINT", col.URL)
	prev, prevProp := otel.GetTracerProvider(), otel.GetTextMapPropagator()
	t.Cleanup(func() { otel.SetTracerProvider(prev); otel.SetTextMapPropagator(prevProp) })
	shutdown, err := SetupTracing(context.Background(), "mimir-test", "console", "")
	if err != nil {
		t.Fatal(err)
	}
	_, span := Start(context.Background(), "hello")
	span.End()
	if err := shutdown(context.Background()); err != nil {
		t.Fatal(err)
	}
	if req := <-got; req != "POST /v1/traces" {
		t.Fatalf("collector got %s", req)
	}
}

// TestTraceHTTPNotTracing passes a caller's trace on to what the request
// does when this server records no spans, and leaves a request without
// one as it is.
func TestTraceHTTPNotTracing(t *testing.T) {
	prevProp := otel.GetTextMapPropagator()
	otel.SetTextMapPropagator(propagation.TraceContext{})
	t.Cleanup(func() { otel.SetTextMapPropagator(prevProp) })
	var carried map[string]string
	var same bool
	h := TraceHTTP(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		carried = Inject(r.Context())
	}), func(*http.Request) string { return "/x" })

	const caller = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
	req := httptest.NewRequest("POST", "/x", nil)
	req.Header.Set("traceparent", caller)
	w := httptest.NewRecorder()
	h.ServeHTTP(w, req)
	if carried["traceparent"] != caller {
		t.Errorf("carried %v, want the caller's trace", carried)
	}
	if !strings.Contains(w.Header().Get("Traceresponse"), "4bf92f3577b34da6a3ce929d0e0e4736") {
		t.Errorf("Traceresponse %q", w.Header().Get("Traceresponse"))
	}

	plain := httptest.NewRequest("POST", "/x", nil)
	h = TraceHTTP(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { same = r == plain }), func(*http.Request) string { return "/x" })
	w = httptest.NewRecorder()
	h.ServeHTTP(w, plain)
	if !same || w.Header().Get("Traceresponse") != "" {
		t.Errorf("a request with no trace was changed: same request %v, Traceresponse %q", same, w.Header().Get("Traceresponse"))
	}
}
