.PHONY: build install install-hooks deploy dev run watch watch-server watch-test clean prune docker-usage docker-prune docker-clean check release draft publish promote audit lint lint-no-compile dup-check format format-check test test-changed ci-local coverage coverage-html coverage-touched coverage-badge coverage-badge-check cache-stats daemon-install daemon-uninstall kill-dev migrate up down init doctor unraid-install openapi \
  ci release-build release-build-host release-sdk-ts release-sdk-kotlin release-checksums release-stage release-publish release-clean

INSTALL_PATH := $(HOME)/.local/bin/orca
ENV_TPL      := .env.orca.tpl

-include .env.local
export

OP_RUN := op run --account $(OP_ACCOUNT) --env-file $(ENV_TPL) --

init:
	bash scripts/setup.sh

doctor:
	bash scripts/setup.sh --check

HOST_TARGET := $(shell rustc -vV | awk '/^host:/ {print $$2}')
RELEASE_PROFILE ?= release

CARGO_TARGET        = $(or $(shell bash scripts/target-dir.sh),$(error could not resolve the cargo target dir))
TARGET_DIR_IOS     := target/ios
TARGET_DIR_ANDROID := target/android

COVERAGE_FLOOR := $(shell cat .coverage-floor)

SCCACHE_WRAPPER := $(shell bash -c '. scripts/sccache-env.sh; echo "$${RUSTC_WRAPPER:-}"')
ifneq ($(SCCACHE_WRAPPER),)
export RUSTC_WRAPPER    ?= $(SCCACHE_WRAPPER)
export SCCACHE_DIR      ?= $(shell bash -c '. scripts/sccache-env.sh; echo "$$SCCACHE_DIR"')
export SCCACHE_BASEDIRS ?= $(shell bash -c '. scripts/sccache-env.sh; echo "$$SCCACHE_BASEDIRS"')
endif

build:
	bash scripts/build-host.sh

build-headless:
	bash scripts/build-host.sh --headless

sync:
	cargo build --manifest-path projects/server/Cargo.toml
	$(CARGO_TARGET)/debug/orca spec sync --all

specs:
	cargo build --manifest-path projects/server/Cargo.toml
	$(CARGO_TARGET)/debug/orca spec sync --all

openapi:
	@./scripts/openapi.sh

kill-dev:
	@echo "→ killing dev processes..."
	@pkill -f 'cargo-watch.*projects/server' 2>/dev/null || true
	@pkill -f 'op run --env-file .env.orca.tpl' 2>/dev/null || true
	@pkill -f 'scripts/dev.sh' 2>/dev/null || true
	@pkill -f 'orca serve --dev' 2>/dev/null || true
	@sleep 1
	@echo "→ dev processes cleared"

deploy:
	@# Pin ORCA_RELEASE_VERSION before invoking build so build.rs bypasses
	@# the dirty/dev fallback (build.rs:32-65). Clean exact-tag deploys get
	@# the tag string; anything else (extra commits, modified tree) gets
	@# `git describe --tags --dirty --always` so the binary still reports a
	@# real identifier instead of a bare CARGO_PKG_VERSION. Either way the
	@# env var is set, so list/detail/ping versions are stable across the
	@# deployed binary lifetime.
	@set -e; \
	if git diff-index --quiet HEAD -- 2>/dev/null && tag=$$(git describe --tags --exact-match HEAD 2>/dev/null); then \
	  ver=$${tag#v}; \
	else \
	  ver=$$(git describe --tags --dirty --always); \
	fi; \
	echo "→ ORCA_RELEASE_VERSION=$$ver"; \
	ORCA_RELEASE_VERSION=$$ver $(MAKE) build
	@$(MAKE) kill-dev
	bash scripts/install-binary.sh $(CARGO_TARGET)/$(HOST_TARGET)/$(RELEASE_PROFILE)/orca $(INSTALL_PATH)
	$(INSTALL_PATH) system install --execute
	@echo "daemon installed"

HOST ?=
ARCH ?= x86_64
unraid-install:
	@[ -n "$(HOST)" ] || { echo "usage: make unraid-install HOST=<host> [ARCH=x86_64|aarch64]"; exit 2; }
	bash scripts/unraid-install-plg.sh $(HOST) --arch $(ARCH)

install-dev:
	cargo build --manifest-path projects/server/Cargo.toml
	bash scripts/install-binary.sh $(CARGO_TARGET)/debug/orca $(INSTALL_PATH)

watch: watch-server

watch-server:
	cargo watch -C projects/server -x 'build' \
	  -s 'bash $(CURDIR)/scripts/install-binary.sh $(CARGO_TARGET)/debug/orca $(INSTALL_PATH)'

watch-test:
	cargo watch -x 'nextest run --workspace --all-features --no-fail-fast'

check:
	cargo check --workspace --all-features

cache-stats:
	@sccache --show-stats

SERVE_BINARY ?=

dev:
	$(OP_RUN) bash scripts/dev.sh $(if $(SERVE_BINARY),--serve-binary,)

run:
	$(OP_RUN) $(INSTALL_PATH) serve

daemon-install: deploy
	$(INSTALL_PATH) system install --execute
	@echo "daemon installed — check status with: orca system detail"

daemon-uninstall:
	$(INSTALL_PATH) system uninstall --execute

MIGRATIONS_DIR := projects/db/migrations
MIGRATION_VERBS := up down status
MIGRATION_GOAL := $(filter-out migration,$(MAKECMDGOALS))
MIGRATION_SUB  := $(filter $(MIGRATION_VERBS),$(MIGRATION_GOAL))
MIGRATION_SLUG := $(filter-out $(MIGRATION_VERBS),$(MIGRATION_GOAL))

migration:
ifeq ($(MIGRATION_SUB),up)
	@$(INSTALL_PATH) db up
else ifeq ($(MIGRATION_SUB),down)
	@$(INSTALL_PATH) db down
else ifeq ($(MIGRATION_SUB),status)
	@$(INSTALL_PATH) db status
else ifneq ($(MIGRATION_SLUG),)
	@ts=$$(date -u +"%Y%m%d%H%M%S"); \
	  slug="$(MIGRATION_SLUG)"; \
	  base="$(MIGRATIONS_DIR)/$${ts}__$${slug}"; \
	  mkdir -p "$(MIGRATIONS_DIR)"; \
	  : > "$${base}.up.sql"; \
	  : > "$${base}.down.sql"; \
	  echo "✓ created $${base}.up.sql"; \
	  echo "✓ created $${base}.down.sql"
else
	@$(INSTALL_PATH) db migrate
endif

$(MIGRATION_VERBS):
	@:

ifneq ($(filter migration,$(MAKECMDGOALS)),)
$(MIGRATION_SLUG):
	@:
endif

clean:
	cargo clean --manifest-path projects/server/Cargo.toml
	rm -rf target/native target/wasm target/ios target/android
	@sccache --zero-stats 2>/dev/null || true

prune:
	@echo "→ removing incremental artifacts..."
	@find target -type d -name incremental -exec rm -rf {} + 2>/dev/null || true
	@echo "→ removing stale .d dependency files..."
	@find target -name "*.d" -mtime +7 -delete 2>/dev/null || true
	@echo "→ removing orphaned .rmeta files older than 7 days..."
	@find target -name "*.rmeta" -mtime +7 -delete 2>/dev/null || true
	@echo "→ removing debug objects for deps older than 7 days..."
	@find target -path "*/deps/*.o" -mtime +7 -delete 2>/dev/null || true
	@du -sh target/ 2>/dev/null || true

DOCKER      := docker $(if $(DOCKER_CTX),--context $(DOCKER_CTX),)
DOCKER_HOST_LABEL = $(if $(DOCKER_CTX),context '$(DOCKER_CTX)',current context)

DOCKER_GUARD = if ! command -v docker >/dev/null 2>&1; then echo "→ docker not installed — skipping"; exit 0; fi; \
	if ! $(DOCKER) info >/dev/null 2>&1; then echo "→ no reachable docker daemon ($(DOCKER_HOST_LABEL)) — skipping"; exit 0; fi

docker-usage:
	@$(DOCKER_GUARD); \
	echo "→ docker disk usage ($(DOCKER_HOST_LABEL)):"; \
	$(DOCKER) system df

docker-prune:
	@$(DOCKER_GUARD); \
	echo "→ pruning docker ($(DOCKER_HOST_LABEL)) — keeping tagged images and volumes"; \
	$(DOCKER) system df; \
	echo "→ removing stopped containers, dangling images, unused networks..."; \
	$(DOCKER) system prune --force; \
	echo "→ removing dangling build cache..."; \
	$(DOCKER) builder prune --force; \
	echo "→ after:"; \
	$(DOCKER) system df

docker-clean:
	@$(DOCKER_GUARD); \
	echo "→ CLEANING docker ($(DOCKER_HOST_LABEL)) — removing all unused images + full build cache"; \
	$(if $(PRUNE_VOLUMES),echo "→ PRUNE_VOLUMES set — unused VOLUMES will be DELETED";,) \
	$(DOCKER) system df; \
	$(DOCKER) system prune --all --force $(if $(PRUNE_VOLUMES),--volumes,); \
	echo "→ removing all build cache..."; \
	$(DOCKER) builder prune --all --force; \
	echo "→ after:"; \
	$(DOCKER) system df

audit:
	@echo "→ cargo deny..."
	@./scripts/cargo-deny.sh

lint:
	@echo "→ lint ratchet..."
	@cargo run --locked -q -p orca-lint-ratchet -- check --root . --baseline .config/lint-baseline.json

format:
	@echo "→ rustfmt (workspace)..."
	@cargo fmt --all
	@scripts/install-lint-tools.sh --check taplo
	@echo "→ taplo (TOML)..."
	@taplo fmt

format-check:
	@scripts/install-lint-tools.sh --check taplo
	@echo "→ rustfmt --check..."
	@cargo fmt --all -- --check
	@echo "→ taplo --check..."
	@taplo fmt --check

lint-no-compile:
	@./scripts/check-no-compile.sh

dup-check:
	@./scripts/check-dup-crates.sh

test:
	@echo "→ cargo nextest..."
	@cargo nextest run --workspace --all-features --no-fail-fast
	@echo "→ doctests..."
	@cargo test --workspace --all-features --doc --no-fail-fast

coverage:
	@cargo llvm-cov --workspace --all-features --no-fail-fast --fail-under-lines $(COVERAGE_FLOOR)

coverage-html:
	@cargo llvm-cov --workspace --all-features --no-fail-fast --html
	@echo "→ open $(CARGO_TARGET)/llvm-cov/html/index.html"

coverage-touched:
	@cargo llvm-cov --workspace --all-features --no-fail-fast --summary-only > target/.cov-summary.txt
	@files=$$(git diff --name-only origin/main...HEAD -- '*.rs'; \
	          git status --porcelain | awk '{print $$2}' | grep -E '\.rs$$'); \
	files=$$(echo "$$files" | sort -u | grep -v '^$$'); \
	if [ -z "$$files" ]; then \
	  echo "no touched .rs files"; \
	else \
	  echo "touched files (line-coverage):"; \
	  for f in $$files; do \
	    short=$$(echo "$$f" | sed -E 's|^projects/||'); \
	    line=$$(grep -E "^$$short[[:space:]]" target/.cov-summary.txt || true); \
	    [ -n "$$line" ] && echo "  $$line" || echo "  $$short  (no coverage row — generated / not in workspace)"; \
	  done; \
	fi

COVERAGE_BADGE = [![Coverage](https://img.shields.io/badge/coverage-%E2%89%A5$(COVERAGE_FLOOR)%25%20%E2%86%92%20100%25-blue)](docs/coverage-baseline.md)
coverage-badge:
	@sed -i.bak -E 's|^\[!\[Coverage\].*|$(COVERAGE_BADGE)|' README.md && rm -f README.md.bak
	@echo "README coverage badge set to floor $(COVERAGE_FLOOR)%"

coverage-badge-check:
	@grep -qF 'badge/coverage-%E2%89%A5$(COVERAGE_FLOOR)%25' README.md \
	  || { echo "README coverage badge does not match .coverage-floor ($(COVERAGE_FLOOR)%). Run 'make coverage-badge'."; exit 1; }

test-changed:
	@bash scripts/test-changed.sh $(ARGS)

ci-local: format-check lint test coverage

BUMP ?= patch
RELEASE_VERB := $(filter draft publish promote,$(MAKECMDGOALS))
RELEASE_DRY := $(if $(DRY),--dry-run,)

release:
ifeq ($(RELEASE_VERB),draft)
	bash scripts/release-local.sh draft $(BUMP) $(RELEASE_DRY)
else ifneq ($(filter publish promote,$(RELEASE_VERB)),)
	@if [ -z "$(VER)" ]; then echo "usage: make release $(RELEASE_VERB) VER=<x.y.z> [DRY=1]"; exit 1; fi
	bash scripts/release-local.sh $(RELEASE_VERB) $(VER) $(RELEASE_DRY)
else
	@echo "usage: make release draft [BUMP=patch|minor|major] [DRY=1]"; \
	echo "       make release publish VER=<x.y.z> [DRY=1]"; \
	echo "       make release promote VER=<x.y.z> [DRY=1]"; \
	exit 1
endif

draft publish promote:
	@:

RUST_VERSION := $(shell cat rust-toolchain.toml | grep channel | sed 's/.*"\(.*\)"/\1/')
NODE_VERSION := $(shell cat .nvmrc | tr -d '[:space:]')

install-hooks:
	git config core.hooksPath .githooks
	@chmod +x .githooks/pre-commit .githooks/pre-push 2>/dev/null || true
	@echo "git hooks → .githooks (pre-commit auto-formats, pre-push runs static checks; CI builds and tests)"

install: install-hooks
	@echo "→ rust $(RUST_VERSION)..."
	@command -v rustup >/dev/null 2>&1 || \
	  (echo "  installing rustup..." && \
	   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none && \
	   . $$HOME/.cargo/env)
	@rustup toolchain install $(RUST_VERSION) --no-self-update 2>/dev/null
	@rustup override set $(RUST_VERSION)
	@echo "→ node $(NODE_VERSION)..."
	@if ! command -v nvm >/dev/null 2>&1 && [ ! -f "$$HOME/.nvm/nvm.sh" ]; then \
	  echo "  installing nvm..."; \
	  curl -o- https://raw.githubusercontent.com/nvm-sh/nvm/v0.40.3/install.sh | bash; \
	fi
	@. $$HOME/.nvm/nvm.sh && nvm install $(NODE_VERSION) --no-progress && nvm use $(NODE_VERSION) && nvm alias default $(NODE_VERSION)
	@echo "→ cargo-watch..."
	@cargo install --list 2>/dev/null | grep -q "^cargo-watch" || cargo install cargo-watch
	@echo "→ sccache..."
	@cargo install --list 2>/dev/null | grep -q "^sccache" || cargo install sccache --locked
	@echo "→ cargo-nextest..."
	@cargo install --list 2>/dev/null | grep -q "^cargo-nextest" || cargo install cargo-nextest --locked
	@echo "→ shopify admin graphql schema (2026-04)..."
	@mkdir -p "$(HOME)/.orca/openapi"
	@npx --yes get-graphql-schema https://shopify.dev/admin-graphql-direct-proxy/2026-04 2>/dev/null \
	  | grep -v "^npm " > "$(HOME)/.orca/openapi/shopify-admin.graphql"
	@echo "  updated → ~/.orca/openapi/shopify-admin.graphql"
	@echo ""
	@echo "ready — run 'make dev' to start, 'make deploy' to build and install"
