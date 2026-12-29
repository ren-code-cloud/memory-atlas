#!/usr/bin/env bash
# Memory Atlas local development startup (WSL/Linux side).
#
# Codifies the sequence in docs/implementation/MVP-03B-OPERATIONAL-GUIDE.md
# and docs/operations/LOCAL-DEVELOPMENT-STARTUP.md:
#   Ollama relay (optional) -> Python AI worker -> ma-auth serve,
# waiting on /healthz, /health and /ready at each step. The frontend is
# skipped by default; pass --with-frontend to also start `pnpm dev` after
# the backend is healthy and ready.
#
# Stop with Ctrl-C or `--stop`. Shutdown runs in reverse order: frontend
# (if started), server (up to 12s graceful drain), Python worker, relay.
#
# The script never builds by default. Pass --build to run the mandated
# one-job build for both ma-auth and ma-mcp with --features vector-index
# (WSL-native target directory, debug off, incremental off).

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

DATA_ROOT="${MA_DATA_ROOT:-}"
DATA_ROOT_EXPLICIT=0
[ -n "$DATA_ROOT" ] && DATA_ROOT_EXPLICIT=1

SERVER_PORT="${MA_SERVER_PORT:-9013}"
ORIGIN="${MA_ORIGIN:-http://127.0.0.1:9003}"
ORIGIN_EXPLICIT=0
FRONTEND_PORT_OVERRIDE=""
AI_LOCAL_PORT="${MA_AI_PORT:-14320}"
AI_VENV="${MA_AI_VENV:-$HOME/.cache/memory-atlas/ai-venv}"
PYTHON_BIN="${MA_PYTHON:-$AI_VENV/bin/python}"
LOG_DIR="${MA_LOG_DIR:-$HOME/.cache/memory-atlas/logs}"
CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/memory-atlas/cargo-target}"
TOKEN="${AI_INTERNAL_TOKEN:-local-dev-token}"
RELAY_LISTEN_PORT="${MA_OLLAMA_RELAY_PORT:-11435}"
RELAY_TARGET_PORT="${MA_OLLAMA_PORT:-11434}"
MA_AUTH_BIN="${MA_AUTH_BIN:-}"

BUILD=0
WITH_FRONTEND=0
NO_RELAY=0
NO_AI=0
ACTION="start"

usage() {
    cat <<'EOF'
Usage: tools/start-dev.sh [options]

  --build              Build ma-auth and ma-mcp with --features vector-index (one-job, WSL-native target dir)
  --stop               Stop the tracked stack on --backend-port/--port and wait for port release
  --restart            Stop the tracked stack on --backend-port/--port, then start cleanly
  --with-frontend      Also start the Vite dev server after backend is ready
  --skip-frontend      Default: do not start the frontend
  --no-relay           Do not start the Ollama relay (assume it is reachable)
  --no-ai              Do not start the Python worker or the relay
  --data-root DIR      Deployment root (default $MA_DATA_ROOT, ~/.memory-atlas/dev, or ~/.memory-atlas/dev3)
  --backend-port N     Server port (default 9013; alias: --port)
  --port N             Alias for --backend-port
  --frontend-port N    Frontend Vite port (default from --origin or 9003)
  --worker-port N      Python AI worker port (default 14320; alias: --ai-port)
  --relay-port N       Ollama relay port (default 11435)
  --origin URL         Allowed browser origin (default http://127.0.0.1:<frontend-port>)
  -h, --help           Show this help

Environment: MA_AUTH_BIN, MA_PYTHON, MA_AI_VENV, MA_OLLAMA_GATEWAY,
AI_INTERNAL_TOKEN (default local-dev-token), AI_TIMEOUT_MS (default 120000),
AI_ENVIRONMENT (default test).
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --build) BUILD=1 ;;
        --stop) ACTION="stop" ;;
        --restart) ACTION="restart" ;;
        --with-frontend) WITH_FRONTEND=1 ;;
        --skip-frontend) WITH_FRONTEND=0 ;;
        --no-relay) NO_RELAY=1 ;;
        --no-ai) NO_AI=1 ;;
        --data-root) shift; DATA_ROOT="${1:?--data-root needs a value}"; DATA_ROOT_EXPLICIT=1 ;;
        --port|--backend-port) shift; SERVER_PORT="${1:?--backend-port needs a value}" ;;
        --frontend-port) shift; FRONTEND_PORT_OVERRIDE="${1:?--frontend-port needs a value}" ;;
        --worker-port|--ai-port) shift; AI_LOCAL_PORT="${1:?--worker-port needs a value}" ;;
        --relay-port) shift; RELAY_LISTEN_PORT="${1:?--relay-port needs a value}" ;;
        --origin) shift; ORIGIN="${1:?--origin needs a value}"; ORIGIN_EXPLICIT=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "start-dev.sh: unknown option $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done

if [ -n "$FRONTEND_PORT_OVERRIDE" ]; then
    FRONTEND_PORT="$FRONTEND_PORT_OVERRIDE"
    if [ "$ORIGIN_EXPLICIT" = 0 ]; then
        ORIGIN="http://127.0.0.1:$FRONTEND_PORT"
    fi
else
    FRONTEND_PORT="$(printf '%s' "$ORIGIN" | sed -nE 's|^https?://[^/:]+:([0-9]+).*|\1|p')"
    FRONTEND_PORT="${FRONTEND_PORT:-9003}"
fi

if [ -z "$DATA_ROOT" ]; then
    if [ -f "$HOME/.memory-atlas/dev/accounts.sqlite3" ]; then
        DATA_ROOT="$HOME/.memory-atlas/dev"
    elif [ -f "$HOME/.memory-atlas/dev3/accounts.sqlite3" ]; then
        DATA_ROOT="$HOME/.memory-atlas/dev3"
    else
        DATA_ROOT="$HOME/.memory-atlas/dev"
    fi
fi

die() {
    echo "start-dev.sh: $*" >&2
    exit 1
}

canonical_path() {
    local raw="$1"
    [ -n "$raw" ] || return 0
    if command -v realpath >/dev/null 2>&1; then
        realpath -m "$raw" 2>/dev/null || printf '%s' "${raw%/}"
    elif [ -d "$raw" ]; then
        (cd "$raw" && pwd -P)
    else
        printf '%s' "${raw%/}"
    fi
}

CANONICAL_DATA_ROOT="$(canonical_path "$DATA_ROOT")"
STATE_FILE="$LOG_DIR/state-${SERVER_PORT}.env"
SERVER_LOG="$LOG_DIR/server-${SERVER_PORT}.log"
WORKER_LOG="$LOG_DIR/ai-worker-${AI_LOCAL_PORT}.log"
RELAY_LOG="$LOG_DIR/ollama-relay-${RELAY_LISTEN_PORT}.log"
FRONTEND_LOG="$LOG_DIR/frontend-${FRONTEND_PORT}.log"

print_build_commands() {
    cat <<EOF
Build the standalone server and stdio bridge (one job, from the repo core/ directory):

  source ~/.cargo/env
  export CARGO_BUILD_JOBS=1
  export CARGO_TARGET_DIR="$HOME/.cache/memory-atlas/cargo-target"
  export CARGO_PROFILE_DEV_DEBUG=0
  export CARGO_PROFILE_TEST_DEBUG=0
  export CARGO_INCREMENTAL=0
  cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index

or re-run this script with --build.
EOF
}

find_binary() {
    if [ -n "$MA_AUTH_BIN" ] && [ -x "$MA_AUTH_BIN" ]; then
        echo "$MA_AUTH_BIN"
        return 0
    fi
    for candidate in \
        "$CARGO_TARGET_DIR/debug/ma-auth" \
        "$REPO_ROOT/core/target/debug/ma-auth" \
        "$REPO_ROOT/core/target/release/ma-auth"; do
        if [ -x "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

verify_vector_index_support() {
    local bin="$1"
    [ "$NO_AI" = 1 ] && return 0
    if command -v strings >/dev/null 2>&1; then
        if strings "$bin" 2>/dev/null | grep -qi 'lancedb'; then
            return 0
        fi
    elif grep -a -qi 'lancedb' "$bin" 2>/dev/null; then
        return 0
    fi
    die "server binary $bin does not include --features vector-index (no lancedb symbols found); rebuild both binaries with --build (cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index) or pass --no-ai for keyword-only mode"
}

run_build() {
    [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    command -v cargo >/dev/null 2>&1 || die "cargo not found on PATH; install Rust via rustup (https://rustup.rs)"
    echo "Building ma-auth and ma-mcp with --features vector-index (one job; this can take a while) ..."
    (
        cd "$REPO_ROOT/core" || exit 1
        CARGO_BUILD_JOBS=1 \
        CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
        CARGO_PROFILE_DEV_DEBUG=0 \
        CARGO_PROFILE_TEST_DEBUG=0 \
        CARGO_INCREMENTAL=0 \
        cargo build --locked -p ma-server --bin ma-auth --bin ma-mcp --features vector-index
    ) || die "cargo build failed"
}

read_state_key() {
    local file="$1" key="$2"
    [ -f "$file" ] || return 1
    awk -F= -v k="$key" '$1 == k { print substr($0, index($0, "=") + 1); exit }' "$file"
}

write_state_file() {
    mkdir -p "$LOG_DIR"
    local tmp_file="${STATE_FILE}.tmp.$$"
    cat >"$tmp_file" <<EOF
PORT=$SERVER_PORT
DATA_ROOT=$CANONICAL_DATA_ROOT
BIN=${BIN:-}
SCRIPT_PID=$$
SERVER_PID=$SERVER_PID
WORKER_PID=$WORKER_PID
RELAY_PID=$RELAY_PID
FRONTEND_PID=$FRONTEND_PID
WORKER_PORT=$AI_LOCAL_PORT
FRONTEND_PORT=$FRONTEND_PORT
RELAY_PORT=$RELAY_LISTEN_PORT
ORIGIN=$ORIGIN
EOF
    mv -f "$tmp_file" "$STATE_FILE"
    STATE_OWNED=1
}

port_in_use() {
    # $1 = port. Succeeds when something accepts a loopback connection.
    (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

wait_port_free() {
    local port="$1" timeout_sec="${2:-15}" waited=0
    local ticks=$((timeout_sec * 10))
    while [ "$waited" -lt "$ticks" ]; do
        if ! port_in_use "$port"; then
            return 0
        fi
        sleep 0.1
        waited=$((waited + 1))
    done
    return 1
}

backend_is_ready() {
    local health_body ready_body
    health_body="$(curl -fsS --max-time 2 "$SERVER_HEALTH_URL" 2>/dev/null || true)"
    case "$health_body" in
        *memory-atlas*) ;;
        *) return 1 ;;
    esac
    ready_body="$(curl -fsS --max-time 2 "$SERVER_READY_URL" 2>/dev/null || true)"
    case "$ready_body" in
        *ready*) return 0 ;;
        *) return 1 ;;
    esac
}

detect_running_data_root() {
    local port="$1"
    if [ -f "$STATE_FILE" ]; then
        local from_state
        from_state="$(read_state_key "$STATE_FILE" DATA_ROOT || true)"
        if [ -n "$from_state" ]; then
            printf '%s' "$from_state"
            return 0
        fi
    fi
    ps -eo args 2>/dev/null | awk -v pat="127\\.0\\.0\\.1:${port}([[:space:]]|$)" '
        /ma-auth/ && /serve/ && $0 ~ pat {
            for (i = 1; i < NF; i++) {
                if ($i == "--data-root") { print $(i + 1); exit }
            }
        }
    ' || true
}

frontend_proxy_ready() {
    local base="${ORIGIN%/}" html_code auth_code
    html_code="$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' "$base/" 2>/dev/null || echo 000)"
    [ "$html_code" = "200" ] || return 1
    auth_code="$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' "$base/api/auth/me" 2>/dev/null || echo 000)"
    [ "$auth_code" = "200" ] || [ "$auth_code" = "401" ]
}

stop_pid() {
    local pid="$1"
    local timeout_sec="${2:-12}"
    [ -n "$pid" ] || return 0
    kill -0 "$pid" 2>/dev/null || return 0
    # Signal both the process group (for setsid children such as WORKER_PID and
    # FRONTEND_PID) and the direct PID (for non-group-leader children such as SERVER_PID).
    kill -TERM -- "-$pid" 2>/dev/null || true
    kill -TERM "$pid" 2>/dev/null || true
    local ticks=$((timeout_sec * 10))
    local i=0
    while [ "$i" -lt "$ticks" ]; do
        kill -0 "$pid" 2>/dev/null || return 0
        sleep 0.1
        i=$((i + 1))
    done
    kill -KILL -- "-$pid" 2>/dev/null || true
    kill -KILL "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}

stop_tracked_stack() {
    if [ ! -f "$STATE_FILE" ]; then
        if port_in_use "$SERVER_PORT"; then
            die "stage=stop port=$SERVER_PORT logs=$LOG_DIR : port $SERVER_PORT is in use, but no tracked state file ($STATE_FILE) exists; refusing to kill an untracked process"
        fi
        echo "No tracked Memory Atlas stack is running on port $SERVER_PORT."
        return 0
    fi

    local st_frontend st_server st_worker st_relay st_script
    st_frontend="$(read_state_key "$STATE_FILE" FRONTEND_PID || true)"
    st_server="$(read_state_key "$STATE_FILE" SERVER_PID || true)"
    st_worker="$(read_state_key "$STATE_FILE" WORKER_PID || true)"
    st_relay="$(read_state_key "$STATE_FILE" RELAY_PID || true)"
    st_script="$(read_state_key "$STATE_FILE" SCRIPT_PID || true)"

    echo "Stopping tracked Memory Atlas stack on port $SERVER_PORT (state: $STATE_FILE) ..."
    if [ -n "$st_script" ] && [ "$st_script" != "$$" ] && kill -0 "$st_script" 2>/dev/null; then
        kill -TERM "$st_script" 2>/dev/null || true
        local waited=0
        while [ "$waited" -lt 150 ]; do
            kill -0 "$st_script" 2>/dev/null || break
            sleep 0.1
            waited=$((waited + 1))
        done
    fi

    # Ensure every tracked child stopped cleanly even if the parent exited earlier.
    stop_pid "$st_frontend" 12
    stop_pid "$st_server" 12
    stop_pid "$st_worker" 12
    stop_pid "$st_relay" 5
    if [ -n "$st_script" ] && [ "$st_script" != "$$" ]; then
        stop_pid "$st_script" 5
    fi

    if ! wait_port_free "$SERVER_PORT" 15; then
        die "stage=stop port=$SERVER_PORT logs=$LOG_DIR : port $SERVER_PORT remained in use after stopping tracked PIDs"
    fi

    rm -f "$STATE_FILE"
    echo "Stopped tracked Memory Atlas stack on port $SERVER_PORT (port released)."
}

FRONTEND_PID=""
SERVER_PID=""
WORKER_PID=""
RELAY_PID=""
BIN=""
STATE_OWNED=0
CLEANED=0

cleanup() {
    [ "$CLEANED" = 1 ] && return 0
    CLEANED=1
    echo
    echo "Stopping (reverse order): frontend, server (up to 12s graceful drain), Python worker, relay ..."
    trap - EXIT INT TERM
    stop_pid "$FRONTEND_PID" 12
    stop_pid "$SERVER_PID" 12
    stop_pid "$WORKER_PID" 12
    stop_pid "$RELAY_PID" 5
    if [ "$STATE_OWNED" = 1 ]; then
        rm -f "$STATE_FILE"
    fi
    echo "Stopped."
}

if [ "$ACTION" = "stop" ]; then
    stop_tracked_stack
    exit 0
fi

if [ "$ACTION" = "restart" ]; then
    stop_tracked_stack
fi

trap cleanup EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

wait_http() {
    # $1 = label, $2 = url, $3 = timeout seconds, $4 = optional pid, $5 = optional log file
    local label="$1" url="$2" timeout="$3" watch_pid="${4:-}" log_file="${5:-}" waited=0
    while [ "$waited" -lt "$timeout" ]; do
        if [ -n "$watch_pid" ] && ! kill -0 "$watch_pid" 2>/dev/null; then
            local detail=""
            if [ -n "$log_file" ] && [ -f "$log_file" ]; then
                detail="$(tail -n 5 "$log_file" 2>/dev/null | tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g')"
            fi
            die "$label failed: process $watch_pid exited early${detail:+ ($detail)} (see logs in $LOG_DIR)"
        fi
        if curl -fsS --max-time 2 "$url" >/dev/null 2>&1; then
            echo "$label is up: $url"
            return 0
        fi
        sleep 1
        waited=$((waited + 1))
    done
    local detail=""
    if [ -n "$log_file" ] && [ -f "$log_file" ]; then
        detail="$(tail -n 5 "$log_file" 2>/dev/null | tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g')"
    fi
    die "$label did not become healthy within ${timeout}s: $url${detail:+ ($detail)} (see logs in $LOG_DIR)"
}

wait_frontend() {
    local timeout="$1" watch_pid="${2:-}" log_file="${3:-}" waited=0
    while [ "$waited" -lt "$timeout" ]; do
        if [ -n "$watch_pid" ] && ! kill -0 "$watch_pid" 2>/dev/null; then
            local detail=""
            if [ -n "$log_file" ] && [ -f "$log_file" ]; then
                detail="$(tail -n 5 "$log_file" 2>/dev/null | tr '\n' ' ' | sed -E 's/[[:space:]]+/ /g')"
            fi
            die "Frontend exited early${detail:+ ($detail)} (see logs in $LOG_DIR)"
        fi
        if frontend_proxy_ready; then
            echo "Frontend is up and proxy-verified: $ORIGIN"
            return 0
        fi
        sleep 1
        waited=$((waited + 1))
    done
    die "Frontend did not become ready with working /api/auth/me proxy within ${timeout}s: $ORIGIN (see logs in $LOG_DIR)"
}

# --- prerequisites -------------------------------------------------------

command -v curl >/dev/null 2>&1 || die "curl is required for health checks"

# --- port prechecks (before starting anything, including a build) --------
# Health + readiness probe first: a healthy and ready deployment serving the
# SAME data root converges to exit 0 without starting duplicate processes.
# A server serving a DIFFERENT data root fails closed.

SERVER_HEALTH_URL="http://127.0.0.1:$SERVER_PORT/health"
SERVER_READY_URL="http://127.0.0.1:$SERVER_PORT/ready"
AI_HEALTH_URL="http://127.0.0.1:$AI_LOCAL_PORT/healthz"
SERVER_REUSED=0
AI_REUSED=0
FRONTEND_REUSED=0

if backend_is_ready; then
    RUNNING_DATA_ROOT="$(detect_running_data_root "$SERVER_PORT")"
    if [ -n "$RUNNING_DATA_ROOT" ]; then
        CANONICAL_RUNNING_ROOT="$(canonical_path "$RUNNING_DATA_ROOT")"
        if [ "$CANONICAL_RUNNING_ROOT" != "$CANONICAL_DATA_ROOT" ]; then
            die "stage=precheck port=$SERVER_PORT url=$SERVER_HEALTH_URL logs=$LOG_DIR : port $SERVER_PORT is already serving a DIFFERENT data root ($CANONICAL_RUNNING_ROOT), requested $CANONICAL_DATA_ROOT; refusing to reuse. Stop it with --stop --backend-port $SERVER_PORT or choose a different --backend-port"
        fi
    elif [ "$DATA_ROOT_EXPLICIT" = 1 ]; then
        die "stage=precheck port=$SERVER_PORT url=$SERVER_HEALTH_URL logs=$LOG_DIR : port $SERVER_PORT is already serving Memory Atlas, but its data root could not be verified against requested $CANONICAL_DATA_ROOT (no state file $STATE_FILE); refusing to reuse"
    fi

    if [ "$BUILD" = 1 ]; then
        die "stage=precheck port=$SERVER_PORT url=$SERVER_HEALTH_URL logs=$LOG_DIR : server already running; stop it (--stop or --restart) before --build"
    fi
    SERVER_REUSED=1
    if [ "$WITH_FRONTEND" = 0 ]; then
        trap - EXIT INT TERM
        echo "Memory Atlas backend is already running and ready for $CANONICAL_DATA_ROOT: $SERVER_HEALTH_URL (ready: $SERVER_READY_URL, logs: $LOG_DIR)"
        exit 0
    fi
    if frontend_proxy_ready; then
        trap - EXIT INT TERM
        echo "Memory Atlas is already running and ready for $CANONICAL_DATA_ROOT: frontend=$ORIGIN backend=$SERVER_HEALTH_URL (logs: $LOG_DIR)"
        exit 0
    fi
    if port_in_use "$FRONTEND_PORT"; then
        die "stage=precheck port=$FRONTEND_PORT url=$ORIGIN logs=$LOG_DIR : port is in use, but frontend proxy check ($ORIGIN/api/auth/me) failed; refusing to kill it"
    fi
else
    if port_in_use "$SERVER_PORT"; then
        die "stage=precheck port=$SERVER_PORT url=$SERVER_HEALTH_URL logs=$LOG_DIR : port is in use by a process that did not answer both /health and /ready for Memory Atlas; refusing to start and not killing it"
    fi
    if [ "$NO_AI" = 0 ]; then
        if curl -fsS --max-time 2 "$AI_HEALTH_URL" >/dev/null 2>&1; then
            AI_REUSED=1
            echo "Reusing the Python AI worker already healthy at $AI_HEALTH_URL"
        elif port_in_use "$AI_LOCAL_PORT"; then
            die "stage=precheck port=$AI_LOCAL_PORT url=$AI_HEALTH_URL logs=$LOG_DIR : port is in use by a process that did not answer the AI worker health endpoint; refusing to start and not killing it"
        fi
    fi
fi

mkdir -p "$LOG_DIR"

if [ "$SERVER_REUSED" = 0 ]; then
    if [ "$BUILD" = 1 ]; then
        run_build
    fi
    if ! BIN="$(find_binary)"; then
        print_build_commands
        die "ma-auth binary not found (looked in CARGO_TARGET_DIR, core/target/debug and core/target/release)"
    fi
    echo "Using server binary: $BIN"
    verify_vector_index_support "$BIN"

    [ -d "$DATA_ROOT" ] || die "data root does not exist: $DATA_ROOT (run ma-auth init first or pass --data-root; see docs/operations/LOCAL-INSTALL.md)"
    [ -f "$DATA_ROOT/accounts.sqlite3" ] || die "no accounts.sqlite3 under $DATA_ROOT; point --data-root at the deployment root or run ma-auth init (see docs/operations/LOCAL-INSTALL.md)"

    # --- Ollama relay + Python AI worker ------------------------------------

    GATEWAY="${MA_OLLAMA_GATEWAY:-}"
    if [ "$NO_AI" = 0 ] && [ -z "$GATEWAY" ]; then
        GATEWAY="$(ip route 2>/dev/null | awk '/^default/ {print $3; exit}')"
    fi

    if [ "$NO_AI" = 0 ] && [ "$NO_RELAY" = 0 ] && [ "$AI_REUSED" = 0 ]; then
        if command -v node >/dev/null 2>&1 && [ -n "$GATEWAY" ]; then
            echo "Starting Ollama relay on $GATEWAY:$RELAY_LISTEN_PORT -> 127.0.0.1:$RELAY_TARGET_PORT ..."
            node "$REPO_ROOT/tools/ollama-relay.mjs" "$GATEWAY" "$RELAY_LISTEN_PORT" "$RELAY_TARGET_PORT" \
                >>"$RELAY_LOG" 2>&1 &
            RELAY_PID=$!
        else
            echo "Relay not started (node or gateway unavailable). Start it on Windows with:"
            echo "  node tools\\ollama-relay.mjs <gateway> $RELAY_LISTEN_PORT $RELAY_TARGET_PORT"
            echo "or with tools/start-dev.ps1. Continuing; embeddings need the relay."
        fi
    elif [ "$AI_REUSED" = 1 ]; then
        echo "Relay not started: the existing AI worker is reused, so its relay is left alone."
    fi

    if [ "$NO_AI" = 0 ] && [ "$AI_REUSED" = 0 ]; then
        [ -x "$PYTHON_BIN" ] || die "Python worker environment not found: $PYTHON_BIN
Create it with:
  uv venv ~/.cache/memory-atlas/ai-venv --python 3.12
  uv pip install --python ~/.cache/memory-atlas/ai-venv/bin/python -e \"$REPO_ROOT/ai\""
        echo "Starting Python AI worker on 127.0.0.1:$AI_LOCAL_PORT ..."
        setsid env \
            AI_INTERNAL_TOKEN="$TOKEN" \
            AI_EMBEDDING_PROVIDER=ollama \
            AI_OLLAMA_BASE_URL="http://${GATEWAY:-127.0.0.1}:$RELAY_LISTEN_PORT" \
            AI_OLLAMA_EMBEDDING_MODEL=nomic-embed-text \
            AI_EMBEDDING_TIMEOUT_MS=60000 \
            AI_HOST=127.0.0.1 \
            AI_PORT="$AI_LOCAL_PORT" \
            AI_ENVIRONMENT="${AI_ENVIRONMENT:-test}" \
            PYTHONPATH="$REPO_ROOT/ai/src" \
            "$PYTHON_BIN" -m memory_atlas_ai \
            </dev/null >>"$WORKER_LOG" 2>&1 &
        WORKER_PID=$!
        write_state_file
        # 27 to 35 s measured on this host; an early exit still fails at once.
        wait_http "Python AI worker" "http://127.0.0.1:$AI_LOCAL_PORT/healthz" 90 "$WORKER_PID" "$WORKER_LOG"
    fi

    # --- server ----------------------------------------------------------------

    echo "Starting ma-auth serve on 127.0.0.1:$SERVER_PORT (data root: $CANONICAL_DATA_ROOT, log: $SERVER_LOG) ..."
    : >"$SERVER_LOG"
    if [ "$NO_AI" = 0 ]; then
        env -u MVP03A_AI_BASE_URL \
            AI_BASE_URL="http://127.0.0.1:$AI_LOCAL_PORT" \
            AI_TIMEOUT_MS="${AI_TIMEOUT_MS:-120000}" \
            AI_INTERNAL_TOKEN="$TOKEN" \
            "$BIN" serve --data-root "$CANONICAL_DATA_ROOT" --bind "127.0.0.1:$SERVER_PORT" --origin "$ORIGIN" \
            >>"$SERVER_LOG" 2>&1 &
    else
        env -u MVP03A_AI_BASE_URL -u AI_BASE_URL \
            AI_INTERNAL_TOKEN="$TOKEN" \
            "$BIN" serve --data-root "$CANONICAL_DATA_ROOT" --bind "127.0.0.1:$SERVER_PORT" --origin "$ORIGIN" \
            >>"$SERVER_LOG" 2>&1 &
    fi
    SERVER_PID=$!
    write_state_file

    wait_http "Server /health" "$SERVER_HEALTH_URL" 30 "$SERVER_PID" "$SERVER_LOG"
    wait_http "Server /ready" "$SERVER_READY_URL" 30 "$SERVER_PID" "$SERVER_LOG"
fi

# --- frontend (opt-in, started ONLY after backend is healthy and ready) ---

if [ "$WITH_FRONTEND" = 1 ]; then
    if frontend_proxy_ready; then
        FRONTEND_REUSED=1
        echo "Reusing existing frontend at $ORIGIN (proxy to backend verified)"
    elif port_in_use "$FRONTEND_PORT"; then
        die "stage=frontend-precheck port=$FRONTEND_PORT url=$ORIGIN logs=$LOG_DIR : port is in use by a process that did not pass frontend/proxy verification; refusing to kill it"
    else
        echo "Starting frontend (pnpm dev --host 127.0.0.1 --port $FRONTEND_PORT --strictPort) ..."
        (cd "$REPO_ROOT" && setsid env MEMORY_ATLAS_STANDALONE="http://127.0.0.1:$SERVER_PORT" \
            pnpm dev --host 127.0.0.1 --port "$FRONTEND_PORT" --strictPort) \
            >>"$FRONTEND_LOG" 2>&1 &
        FRONTEND_PID=$!
        if [ "$STATE_OWNED" = 1 ]; then
            write_state_file
        fi
        wait_frontend 30 "$FRONTEND_PID" "$FRONTEND_LOG"
    fi
fi

if [ "$WITH_FRONTEND" = 1 ] && [ -n "$FRONTEND_PID" ]; then
    FRONTEND_LINE="$ORIGIN (started by this script, proxy verified)"
elif [ "$WITH_FRONTEND" = 1 ] && [ "$FRONTEND_REUSED" = 1 ]; then
    FRONTEND_LINE="$ORIGIN (reused existing process, proxy verified)"
elif frontend_proxy_ready; then
    FRONTEND_LINE="$ORIGIN (already running, proxy verified)"
else
    FRONTEND_LINE="$ORIGIN (not started; run: pnpm dev --host 127.0.0.1)"
fi

if [ "$NO_AI" = 1 ]; then
    AI_LINE="disabled (--no-ai)"
else
    AI_LINE="http://127.0.0.1:$AI_LOCAL_PORT/healthz"
fi

cat <<EOF

Memory Atlas is running:
  Data root: $CANONICAL_DATA_ROOT
  Frontend:  $FRONTEND_LINE
  Backend:   http://127.0.0.1:$SERVER_PORT/health
  Ready:     http://127.0.0.1:$SERVER_PORT/ready
  MCP:       http://127.0.0.1:$SERVER_PORT/mcp
  AI worker: $AI_LINE
  ServerLog: $SERVER_LOG
  State:     $STATE_FILE
  Logs:      $LOG_DIR

Press Ctrl-C to stop the services started by this run (or run tools/start-dev.sh --stop --backend-port $SERVER_PORT).
EOF

if [ -n "$SERVER_PID" ]; then
    wait "$SERVER_PID"
    STATUS=$?
    echo "Server exited with status $STATUS; shutting down the rest."
    exit "$STATUS"
elif [ -n "$FRONTEND_PID" ]; then
    wait "$FRONTEND_PID"
    STATUS=$?
    echo "Frontend exited with status $STATUS; shutting down."
    exit "$STATUS"
fi
