.DEFAULT_GOAL := help

CARGO ?= cargo

.PHONY: help setup build build-release run check test fmt fmt-check clippy doc clean

help: ## Show available development commands
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z0-9_-]+:.*## / { printf "  %-18s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

setup: ## Install Git pre-commit hooks via hk
	hk install

build: ## Build the debug binary
	$(CARGO) build --locked

build-release: ## Build the optimized release binary
	$(CARGO) build --locked --release

run: ## Build and run coord
	$(CARGO) run --locked --

check: fmt-check clippy doc ## Run all read-only lint, format, and doc checks

test: ## Run unit, integration, and TUI snapshot tests
	$(CARGO) test --locked

fmt: ## Format Rust code with pinned rustfmt
	$(CARGO) fmt --all

fmt-check: ## Check Rust formatting without modifying files
	$(CARGO) fmt --all -- --check

clippy: ## Lint all targets with warnings denied
	$(CARGO) clippy --locked --all-targets -- -D warnings

doc: ## Generate documentation with warnings denied
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --locked --no-deps

clean: ## Remove Cargo build artifacts
	$(CARGO) clean
