ARG BASE
FROM ${BASE} AS chef
ARG CARGO_CHEF_VERSION=0.1.73
RUN cargo install --locked "cargo-chef@${CARGO_CHEF_VERSION}"
WORKDIR /src

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path /recipe.json

FROM chef AS cook
COPY --from=planner /recipe.json /recipe.json
COPY rust-toolchain.toml /src/
COPY .cargo /src/.cargo
COPY .github/ci-deps/checksum-bootstrap.sh /usr/local/bin/checksum-bootstrap
ENV CARGO_TARGET_DIR=/opt/orca-deps-target \
    RUSTC_WRAPPER=/usr/local/bin/checksum-bootstrap \
    CARGO_INCREMENTAL=0 \
    CARGO_PROFILE_DEV_DEBUG=0 \
    CARGO_PROFILE_TEST_DEBUG=0 \
    OPENSSL_NO_VENDOR=1 \
    ORCA_RELEASE_VERSION=0.0.0-dev+gci \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=clang \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    CARGO_UNSTABLE_CHECKSUM_FRESHNESS=true \
    __CARGO_TEST_CHANNEL_OVERRIDE_DO_NOT_USE_THIS=nightly \
    CARGO_NET_GIT_FETCH_WITH_CLI=true \
    CARGO_HTTP_MULTIPLEXING=false \
    CARGO_NET_RETRY=10
RUN cargo chef cook --locked --all-features --tests --recipe-path /recipe.json

FROM ${BASE}
COPY --from=cook /usr/local/cargo/registry /usr/local/cargo/registry
COPY --from=cook /opt/orca-deps-target /opt/orca-deps-target
ENV CI_PREBUILT_TARGET=/opt/orca-deps-target
