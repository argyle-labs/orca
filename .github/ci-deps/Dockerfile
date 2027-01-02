ARG BASE=gitea.scottkey.me/argyle-labs/ci-rust:1.95.0
ARG COOK=cook
ARG SEED
FROM ${BASE} AS chef
ARG CARGO_CHEF_VERSION=0.1.73
ADD --checksum=sha256:893a5737c9de98e18a001476d9900f916565088201b2f589b69ae51853c40445 \
    https://github.com/LukeMathWalker/cargo-chef/releases/download/v${CARGO_CHEF_VERSION}/cargo-chef-x86_64-unknown-linux-musl.tar.gz /tmp/cargo-chef.tgz
RUN tar -xzf /tmp/cargo-chef.tgz -C /usr/local/cargo/bin cargo-chef && rm /tmp/cargo-chef.tgz
WORKDIR /src

FROM scratch AS unseeded
COPY .github/ci-deps/unseeded /opt/orca-deps-target

FROM ${SEED:-unseeded} AS seed

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path /recipe.json

FROM scratch AS recipe-json
COPY --from=planner /recipe.json /recipe.json

FROM chef AS deps-key-build
COPY . .
RUN --mount=type=cache,from=chef,source=/usr/local/cargo/registry,target=/usr/local/cargo/registry \
    --mount=type=bind,from=deps-image-action,target=/deps-image-action \
    bash /deps-image-action/deps-key.sh \
      "--target x86_64-unknown-linux-gnu" \
      "--target x86_64-unknown-linux-musl" > /deps-key.txt

FROM scratch AS deps-key
COPY --from=deps-key-build /deps-key.txt /deps-key.txt

FROM chef AS recipe
ARG BASE
COPY --from=planner /recipe.json /recipe.json
COPY rust-toolchain.toml /src/
COPY .cargo /src/.cargo
COPY --from=seed /opt/orca-deps-target /opt/orca-deps-target
COPY .github/ci-deps/seeded-cook.sh /usr/local/bin/seeded-cook
COPY .github/ci-deps/prune-units.sh /usr/local/bin/prune-units
ENV ORCA_DEPS_BASE=${BASE} \
    CARGO_TARGET_DIR=/opt/orca-deps-target \
    CARGO_INCREMENTAL=0 \
    CARGO_NET_GIT_FETCH_WITH_CLI=true \
    CARGO_HTTP_MULTIPLEXING=false \
    CARGO_NET_RETRY=10

FROM recipe AS cook
COPY .github/ci-deps/checksum-bootstrap.sh /usr/local/bin/checksum-bootstrap
ENV RUSTC_WRAPPER=/usr/local/bin/checksum-bootstrap \
    CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_PROFILE_TEST_DEBUG=0 \
    OPENSSL_NO_VENDOR=1 \
    ORCA_BUILD_SHA=ci \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    CARGO_UNSTABLE_CHECKSUM_FRESHNESS=true \
    __CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS=nightly
RUN seeded-cook --locked --all-features --tests

FROM recipe AS release-cook
ARG TRIPLE
ENV HOME=/root \
    XDG_CACHE_HOME=/root/.cache
RUN set -eu; \
    rustup target add "$TRIPLE"; \
    builder=--zigbuild; \
    RUSTFLAGS=; \
    case "$TRIPLE" in \
      x86_64-unknown-linux-gnu) builder= ;; \
      *-musl) RUSTFLAGS="-C target-feature=+crt-static" ;; \
    esac; \
    export RUSTFLAGS CARGO_BUILD_TARGET="$TRIPLE"; \
    seeded-cook --release --locked --target "$TRIPLE" --bin orca $builder

FROM ${COOK} AS cooked

FROM ${BASE}
ARG DEPS_TAG
COPY --from=cooked /usr/local/cargo/registry /usr/local/cargo/registry
COPY --from=cooked /opt/orca-deps-target /opt/orca-deps-target
RUN printf '%s\n' "${DEPS_TAG:?}" > /opt/orca-deps-target/.complete
ENV CI_PREBUILT_TARGET=/opt/orca-deps-target
