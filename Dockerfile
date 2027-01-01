# syntax=docker/dockerfile:1

# mimir-server on distroless, running as a non-root user. Build with:
#
#   docker build --build-arg VERSION=$(git describe --tags --always) \
#     --build-arg COMMIT=$(git rev-parse HEAD) -t mimir-server .
#
# and run with the database URL and a volume for the data folder:
#
#   docker run -p 8080:8080 -v mimir-data:/data --stop-timeout 60 \
#     -e MIMIR_DATABASE_URL=postgres://... mimir-server
#
# The image doesn't have pg_dump, so Settings > Database > Download a
# backup answers 501 here; back up with pg_dump from elsewhere.

# The web app, which goes inside the server.
FROM --platform=$BUILDPLATFORM oven/bun:1.4.5 AS web
WORKDIR /src/web
COPY web/package.json web/bun.lock ./
RUN bun install --frozen-lockfile
COPY web/ ./
RUN bun run build

# Everything is built on the machine that builds, for whichever system it
# is to run on: Zig links it.
FROM --platform=$BUILDPLATFORM rust:1-bookworm AS build
RUN apt-get update -q \
 && apt-get install -yq --no-install-recommends python3-venv \
 && python3 -m venv /opt/zig \
 && /opt/zig/bin/pip install -q cargo-zigbuild==0.25.1 ziglang==0.17.1 \
 && rustup target add wasm32-unknown-unknown \
      x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu \
      x86_64-unknown-linux-musl aarch64-unknown-linux-musl \
      x86_64-apple-darwin aarch64-apple-darwin x86_64-pc-windows-gnu
ENV PATH=/opt/zig/bin:$PATH
WORKDIR /src
COPY . .
COPY --from=web /src/web/dist ./web/dist
# The browser runtime, for models people run on their own devices.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/rust/target \
    ./scripts/wasm.sh web/dist/wasm
# mimir-one for each system, so a model's page can hand out a model that
# runs on its own (Where it runs > Run it on its own).
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/rust/target \
    set -e; mkdir -p /out/one; cd rust; \
    for t in linux_amd64=x86_64-unknown-linux-musl linux_arm64=aarch64-unknown-linux-musl \
             darwin_amd64=x86_64-apple-darwin darwin_arm64=aarch64-apple-darwin \
             windows_amd64=x86_64-pc-windows-gnu; do \
      target=${t#*=}; ext=; case $t in windows_*) ext=.exe ;; esac; \
      cargo zigbuild --release --locked -p mimir-one --target "$target"; \
      cp "target/$target/release/mimir-one$ext" "/out/one/mimir-one_${t%%=*}$ext"; \
    done
ARG VERSION=dev
# The commit and when it was made, for Settings > About.
ARG COMMIT=
ARG COMMIT_TIME=
ARG TARGETARCH
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/rust/target \
    set -e; mkdir -p /out/data; cd rust; \
    case ${TARGETARCH:-$(dpkg --print-architecture)} in \
      amd64) target=x86_64-unknown-linux-gnu ;; \
      arm64) target=aarch64-unknown-linux-gnu ;; \
      *) echo "no build for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    MIMIR_VERSION=$VERSION MIMIR_COMMIT=$COMMIT MIMIR_COMMIT_TIME=$COMMIT_TIME \
      cargo zigbuild --release --locked -p mimir-server --target "$target.2.36"; \
    cp "target/$target/release/mimir-server" /out/

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /out/mimir-server /out/one/ /usr/local/bin/
# The data folder: model weights, datasets, checkpoints, the TLS
# certificate made by -tls-auto and the secret key (unless MIMIR_SECRET_KEY
# is set). Owned by the image's nonroot user (65532).
COPY --from=build --chown=65532:65532 /out/data /data
USER 65532:65532
VOLUME ["/data"]
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/mimir-server"]
CMD ["-addr", ":8080", "-data", "/data"]
