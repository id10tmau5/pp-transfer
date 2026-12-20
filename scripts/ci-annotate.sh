#!/usr/bin/env bash
# =============================================================================
# Script Name : ci-annotate.sh
# Project     : PP Transfer (https://github.com/id10tmau5/pp-transfer)
# Description : Turns Swift compiler errors and XCTest failures found in CI
#               logs into GitHub annotations, so failures show up on the
#               commit/check page without digging through raw logs.
# Author      : Rocky Cooper (id10tmau5)
# Version     : 3.0.0
# Created     : 2026-12-20
# Usage       : scripts/ci-annotate.sh build.log [test.log ...]
# =============================================================================

set -uo pipefail

# annotate_file: emits ::error lines for "path:line:col: error: message" entries
annotate_file() {
    local log="$1"
    [ -f "$log" ] || return 0
    grep -E '^/.*:[0-9]+:([0-9]+:)? error: ' "$log" | sort -u | head -n 45 | while IFS= read -r line; do
        local file="${line%%:*}"
        local rest="${line#*:}"
        local lineno="${rest%%:*}"
        local msg="${line#*error: }"
        file="${file#"${GITHUB_WORKSPACE:-}"/}"
        echo "::error file=${file},line=${lineno}::${msg}"
    done
    # Fatal errors without a file location
    grep -E '^(error|fatal error):' "$log" | sort -u | head -n 5 | while IFS= read -r line; do
        echo "::error::${line}"
    done
}

for log in "$@"; do
    annotate_file "$log"
done
exit 0
