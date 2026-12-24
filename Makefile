CARGO  ?= cargo
PREFIX ?= /usr/local
DIR    ?= ./wiki
ADDR   ?= 127.0.0.1:6926
ARGS   ?=

.DEFAULT_GOAL := build

.PHONY: build release run run-release test check lint fmt fmt-check install clean help

build: ## Build debug binary
	$(CARGO) build

release: ## Build optimized release binary
	$(CARGO) build --release

run: ## Run debug binary (override DIR, ADDR, ARGS)
	$(CARGO) run -- --dir $(DIR) --addr $(ADDR) $(ARGS)

run-release: release ## Build and run release binary (override DIR, ADDR, ARGS)
	./target/release/myco --dir $(DIR) --addr $(ADDR) $(ARGS)

test: ## Run test suite
	$(CARGO) test

check: ## Type-check all targets
	$(CARGO) check --all-targets

lint: ## Run clippy linter
	$(CARGO) clippy --all-targets -- -D warnings

fmt: ## Format source code
	$(CARGO) fmt

fmt-check: ## Check formatting without modifying files
	$(CARGO) fmt --check

install: release ## Install release binary to $(PREFIX)/bin/myco
	install -Dm755 target/release/myco $(DESTDIR)$(PREFIX)/bin/myco

clean: ## Remove build artifacts
	$(CARGO) clean

help: ## Show available targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  %-14s %s\n", $$1, $$2}' $(MAKEFILE_LIST)
