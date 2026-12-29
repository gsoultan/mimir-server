# Reported by workers and the console; tags give v1.2.3, other commits the
# nearest tag plus the commit.
VERSION ?= $(shell git describe --tags --always --dirty 2>/dev/null || echo dev)

.PHONY: all gen web wasm build test run dev dev-reset clean

all: web build

# Regenerate the web app's TypeScript from proto/. Needs `bun install` in
# web/. The Rust code is made from the same files whenever it is built.
gen:
	web/node_modules/.bin/buf lint
	web/node_modules/.bin/buf generate

web:
	cd web && bun install --frozen-lockfile && bun run build
	./scripts/wasm.sh web/dist/wasm

# The browser runtime alone, into the built web app.
wasm:
	./scripts/wasm.sh web/dist/wasm

# The server, with the web app in web/dist inside it.
build:
	cd rust && MIMIR_VERSION=$(VERSION) cargo build --release --locked -p mimir-server -p mimir-one
	mkdir -p bin && cp rust/target/release/mimir-server rust/target/release/mimir-one bin/

test:
	cd rust && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
	cd web && bun run typecheck && bun run test

run: all
	./bin/mimir-server

# The server rebuilds on changes, the web app hot-reloads; open :5173.
dev:
	./scripts/dev.sh

# Deletes data/dev and the dev PostgreSQL container's database.
dev-reset:
	./scripts/dev.sh reset

clean:
	rm -rf bin web/dist/assets web/dist/wasm web/dist/*.html web/dist/*.js web/dist/*.webmanifest
	cd rust && cargo clean
