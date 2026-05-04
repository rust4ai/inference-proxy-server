#!/usr/bin/env bash
set -euo pipefail

# ── Config (override via environment or .env file) ──
if [ -f .env ]; then
    set -a
    source .env
    set +a
fi

export DATABASE_URL="${DATABASE_URL:-postgres://proxy:proxy@localhost:5432/inference_proxy}"
export ADMIN_API_KEY="${ADMIN_API_KEY:-dev-admin-key}"
export BEDROCK_BEARER_TOKEN="${BEDROCK_BEARER_TOKEN:?Set BEDROCK_BEARER_TOKEN in .env or environment}"
export AWS_REGION="${AWS_REGION:-us-east-1}"
export DEFAULT_MODEL_ID="${DEFAULT_MODEL_ID:-openai.gpt-oss-20b-1:0}"
export BIND_ADDR="${BIND_ADDR:-0.0.0.0:3000}"
export RUST_LOG="${RUST_LOG:-info}"

# ── Postgres (local, no Docker) ��─
DB_NAME="inference_proxy"
DB_USER="proxy"

# Create user + db if they don't exist
if ! psql -U postgres -tAc "SELECT 1 FROM pg_roles WHERE rolname='${DB_USER}'" 2>/dev/null | grep -q 1; then
    echo "Creating postgres user '${DB_USER}'..."
    createuser -U postgres "${DB_USER}" 2>/dev/null || sudo -u postgres createuser "${DB_USER}"
    psql -U postgres -c "ALTER USER ${DB_USER} WITH PASSWORD 'proxy';" 2>/dev/null || \
        sudo -u postgres psql -c "ALTER USER ${DB_USER} WITH PASSWORD 'proxy';"
fi

if ! psql -U postgres -tAc "SELECT 1 FROM pg_database WHERE datname='${DB_NAME}'" 2>/dev/null | grep -q 1; then
    echo "Creating database '${DB_NAME}'..."
    createdb -U postgres -O "${DB_USER}" "${DB_NAME}" 2>/dev/null || \
        sudo -u postgres createdb -O "${DB_USER}" "${DB_NAME}"
fi

# Run migration
echo "Running migrations..."
psql "${DATABASE_URL}" -f migrations/001_init.sql 2>/dev/null || true

echo ""
echo "=== Inference Proxy Server ==="
echo "  Bind:    ${BIND_ADDR}"
echo "  Admin:   Bearer ${ADMIN_API_KEY}"
echo "  Model:   ${DEFAULT_MODEL_ID}"
echo "  Region:  ${AWS_REGION}"
echo ""

cargo run
