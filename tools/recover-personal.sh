#!/usr/bin/env bash
# Local operator only. Stop the service first. Keep the backup private.
set +x
set -euo pipefail
umask 077
if [[ $# != 2 || ! -t 0 ]]; then
    echo "Usage from a terminal: bash tools/recover-personal.sh DATA_ROOT NEW_EMAIL" >&2
    exit 2
fi
root=$(realpath -e -- "$1")
repo=$(cd "$(dirname "$0")/.." && pwd)
binary="$repo/core/target/debug/ma-auth-recovery"
if [[ ! -x "$binary" ]]; then
    echo "Build the recovery binary as described in README.md first." >&2
    exit 1
fi
printf 'Recover the sole account in %s as %s? [y/N] ' "$root" "$2"
read -r answer
[[ "$answer" == y ]] || exit 1
read -rs -p 'New password: ' first
printf '\n'
read -rs -p 'Confirm password: ' second
printf '\n'
if [[ -z "$first" || "$first" != "$second" ]]; then
    echo "Passwords must be nonempty and match." >&2
    exit 1
fi
backup=$(mktemp -d "$HOME/ma-before-recovery.XXXXXXXX")
printf '%s\n' "$first" | "$binary" recover --data-root "$root" --email "$2" --out "$backup"
