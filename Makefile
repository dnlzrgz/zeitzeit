.DEFAULT_GOAL := help
.PHONY: help run test migrate-new fmt fmt-check lint check build \
  dev-down dev-logs dev-db-up dev-db-stop dev-db-logs up down logs

COMPOSE := docker compose --project-directory . -f docker/compose.yml
DEV     := $(COMPOSE) -f docker/compose.dev.yml
# Its own project name, so a local prod stack gets its own database volume.
PROD    := $(COMPOSE) -f docker/compose.prod.yml -p zeitzeit-prod

help: ## List available targets
	@grep -hE '^[a-z-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN { FS = ":.*?## " }; { printf "  \033[36m%-12s\033[0m %s\n", $$1, $$2 }'

# --- Development: the API and the tests run in the dev container ------------

run: ## Dev: start the database and the API with auto-reload (foreground)
	$(DEV) --profile api up --build api

# -T because make may run without a terminal. The database keeps running.
test: ## Run the tests in the dev container
	$(DEV) --profile api run --rm --build -T api cargo test --locked

dev-down: ## Dev: stop and remove the containers (keeping the data)
	$(DEV) --profile api down

dev-logs: ## Dev: follow the API logs
	$(DEV) logs -f api

dev-db-up: ## Dev: start the database only
	$(DEV) up -d db

dev-db-stop: ## Dev: stop the database only (keeping the data)
	$(DEV) stop db

dev-db-logs: ## Dev: follow the database logs
	$(DEV) logs -f db

migrate-new: ## Create a migration: make migrate-new name=add_users
	@test -n "$(name)" || { echo "usage: make migrate-new name=<name>"; exit 1; }
	sqlx migrate add -r "$(name)"

# --- Checks (CI runs the same steps, with the tests outside Docker) ---------

fmt: ## Format the code
	cargo fmt --all

fmt-check: ## Check formatting
	cargo fmt --all --check

lint: ## Clippy warnings as errors
	cargo clippy --all-targets --locked -- -D warnings

check: fmt-check lint test ## Run everything CI runs

build: ## Release build with cargo (not a Docker build)
	cargo build --release --locked

# --- Production stack -------------------------------------------------------

up: ## Start the production stack
	$(PROD) up -d --build

down: ## Stop the production stack
	$(PROD) down

logs: ## Follow the production API logs
	$(PROD) logs -f api
