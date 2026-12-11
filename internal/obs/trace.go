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
	"context"
	"errors"
	"net/http"
	"os"
	"strconv"
	"strings"
	"time"

	"go.opentelemetry.io/otel"
	"go.opentelemetry.io/otel/attribute"
	"go.opentelemetry.io/otel/codes"
	"go.opentelemetry.io/otel/exporters/otlp/otlptrace/otlptracehttp"
	"go.opentelemetry.io/otel/propagation"
	"go.opentelemetry.io/otel/sdk/resource"
	sdktrace "go.opentelemetry.io/otel/sdk/trace"
	semconv "go.opentelemetry.io/otel/semconv/v1.26.0"
	"go.opentelemetry.io/otel/trace"
)

// Tracing follows a request through the console, the workers it hands
// work to and rented GPUs, with OpenTelemetry. It is off until an OTLP
// endpoint is set with the standard variables:
//
//	OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318   (or ..._TRACES_ENDPOINT)
//	OTEL_EXPORTER_OTLP_HEADERS=authorization=Bearer ...  (optional)
//	OTEL_SERVICE_NAME=mimir-console                      (optional)
//	OTEL_TRACES_SAMPLER_ARG=0.1                          (optional, share kept)
//
// Spans go over OTLP/HTTP. OTEL_SDK_DISABLED=true or OTEL_TRACES_EXPORTER=none
// keep it off.

// tracerName names this package's tracer.
const tracerName = "github.com/gsoultan/mimir-server"

// TracingOn reports whether the environment asks for traces.
func TracingOn() bool {
	if strings.EqualFold(os.Getenv("OTEL_SDK_DISABLED"), "true") || strings.EqualFold(os.Getenv("OTEL_TRACES_EXPORTER"), "none") {
		return false
	}
	return os.Getenv("OTEL_EXPORTER_OTLP_ENDPOINT") != "" || os.Getenv("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT") != ""
}

// SetupTracing starts sending traces when TracingOn, naming this process
// service (unless OTEL_SERVICE_NAME does) with role and version, and
// returns what flushes and stops it. Off, it installs nothing and the
// spans made through Tracer cost next to nothing.
func SetupTracing(ctx context.Context, service, role, version string) (shutdown func(context.Context) error, err error) {
	// The trace context crosses processes either way, so a console that
	// doesn't trace still passes on a caller's trace to its workers.
	otel.SetTextMapPropagator(propagation.NewCompositeTextMapPropagator(propagation.TraceContext{}, propagation.Baggage{}))
	if !TracingOn() {
		return func(context.Context) error { return nil }, nil
	}
	exp, err := otlptracehttp.New(ctx)
	if err != nil {
		return nil, err
	}
	if version == "" {
		version = "dev"
	}
	res, err := resource.Merge(resource.Default(), resource.NewSchemaless(
		semconv.ServiceName(service),
		semconv.ServiceVersion(version),
		attribute.String("mimir.role", role),
	))
	if err != nil && !errors.Is(err, resource.ErrSchemaURLConflict) {
		return nil, err
	}
	// resource.Default reads OTEL_SERVICE_NAME and OTEL_RESOURCE_ATTRIBUTES;
	// what they say wins over the defaults above.
	if env, err2 := resource.New(ctx, resource.WithFromEnv()); err2 == nil {
		if merged, err3 := resource.Merge(res, env); err3 == nil {
			res = merged
		}
	}
	ratio := 1.0
	if v, err := strconv.ParseFloat(os.Getenv("OTEL_TRACES_SAMPLER_ARG"), 64); err == nil && v >= 0 && v <= 1 {
		ratio = v
	}
	tp := sdktrace.NewTracerProvider(
		sdktrace.WithBatcher(exp),
		sdktrace.WithResource(res),
		sdktrace.WithSampler(sdktrace.ParentBased(sdktrace.TraceIDRatioBased(ratio))),
	)
	otel.SetTracerProvider(tp)
	return tp.Shutdown, nil
}

// TracingEnv is the environment a machine this process starts needs to
// send its spans where this one does, such as a rented GPU: plain
// settings in env, and the headers, which may hold a key, in secrets.
// Both are empty when tracing is off.
func TracingEnv() (env, secrets map[string]string) {
	env, secrets = map[string]string{}, map[string]string{}
	if !TracingOn() {
		return env, secrets
	}
	for _, k := range []string{"OTEL_EXPORTER_OTLP_ENDPOINT", "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "OTEL_EXPORTER_OTLP_PROTOCOL", "OTEL_TRACES_SAMPLER_ARG", "OTEL_RESOURCE_ATTRIBUTES"} {
		if v := os.Getenv(k); v != "" {
			env[k] = v
		}
	}
	for _, k := range []string{"OTEL_EXPORTER_OTLP_HEADERS", "OTEL_EXPORTER_OTLP_TRACES_HEADERS"} {
		if v := os.Getenv(k); v != "" {
			secrets[k] = v
		}
	}
	return env, secrets
}

// Tracer is the tracer the server's own spans come from.
func Tracer() trace.Tracer { return otel.Tracer(tracerName) }

// Start starts a span named name as a child of ctx's.
func Start(ctx context.Context, name string, attrs ...attribute.KeyValue) (context.Context, trace.Span) {
	return Tracer().Start(ctx, name, trace.WithAttributes(attrs...))
}

// End ends span, marking it failed when err is set.
func End(span trace.Span, err error) {
	if err != nil {
		span.RecordError(err)
		span.SetStatus(codes.Error, err.Error())
	}
	span.End()
}

// Fail marks span failed with msg, a reason sent as text; an empty msg
// leaves it be.
func Fail(span trace.Span, msg string) {
	if msg != "" {
		span.SetStatus(codes.Error, msg)
	}
}

// Inject writes ctx's trace context into a map, to ride in a message to
// another process; nil when ctx carries none.
func Inject(ctx context.Context) map[string]string {
	if !trace.SpanContextFromContext(ctx).IsValid() {
		return nil
	}
	c := propagation.MapCarrier{}
	otel.GetTextMapPropagator().Inject(ctx, c)
	return c
}

// Extract returns ctx with the trace context carrier holds, as Inject
// wrote it in another process.
func Extract(ctx context.Context, carrier map[string]string) context.Context {
	if len(carrier) == 0 {
		return ctx
	}
	return otel.GetTextMapPropagator().Extract(ctx, propagation.MapCarrier(carrier))
}

// TraceHTTP makes a server span for each request, named by its method and
// route (the same low-cardinality route the metrics use), continuing the
// caller's trace when it sends a traceparent header. The span's trace id
// goes back in the response's Traceresponse header.
func TraceHTTP(next http.Handler, route func(*http.Request) string) http.Handler {
	pass := passTraces(next)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !tracing() {
			pass.ServeHTTP(w, r)
			return
		}
		ctx := otel.GetTextMapPropagator().Extract(r.Context(), propagation.HeaderCarrier(r.Header))
		rt := route(r)
		ctx, span := Tracer().Start(ctx, methodLabel(r.Method)+" "+rt,
			trace.WithSpanKind(trace.SpanKindServer),
			trace.WithTimestamp(time.Now()),
			trace.WithAttributes(
				attribute.String("http.request.method", methodLabel(r.Method)),
				attribute.String("http.route", rt),
				attribute.String("url.path", r.URL.Path),
				attribute.String("user_agent.original", r.UserAgent()),
			))
		defer span.End()
		if id := RequestID(ctx); id != "" {
			span.SetAttributes(attribute.String("mimir.request_id", id))
		}
		if sc := span.SpanContext(); sc.IsValid() {
			w.Header().Set("Traceresponse", "00-"+sc.TraceID().String()+"-"+sc.SpanID().String()+"-"+sc.TraceFlags().String())
		}
		sw := &statusWriter{ResponseWriter: w}
		next.ServeHTTP(sw, r.WithContext(ctx))
		status := sw.status
		if status == 0 {
			status = http.StatusOK
		}
		span.SetAttributes(attribute.Int("http.response.status_code", status))
		if status >= 500 {
			span.SetStatus(codes.Error, http.StatusText(status))
		}
	})
}

// tracing reports whether spans are recorded: SetupTracing (or a test)
// installed the SDK's tracer provider. Otherwise every span is a no-op.
func tracing() bool {
	_, ok := otel.GetTracerProvider().(*sdktrace.TracerProvider)
	return ok
}

// passTraces is TraceHTTP when this server doesn't trace: no spans, which
// would only be thrown away, but a caller's trace still rides the
// request's context to the workers it reaches, and is named back in
// Traceresponse. A request without one passes straight through, at no
// cost.
func passTraces(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Traceparent") == "" && r.Header.Get("Baggage") == "" {
			next.ServeHTTP(w, r)
			return
		}
		ctx := otel.GetTextMapPropagator().Extract(r.Context(), propagation.HeaderCarrier(r.Header))
		if sc := trace.SpanContextFromContext(ctx); sc.IsValid() {
			w.Header().Set("Traceresponse", "00-"+sc.TraceID().String()+"-"+sc.SpanID().String()+"-"+sc.TraceFlags().String())
		}
		next.ServeHTTP(w, r.WithContext(ctx))
	})
}
