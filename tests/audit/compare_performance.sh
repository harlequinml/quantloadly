#!/bin/bash
# Run from the repository root. First pair uses the old build first.
set -eu
dir="${1:-build/benchmarks}"
for pair in "before after" "after before" "before after"; do
    set -- $pair
    python3 tests/audit/performance.py "$dir/$1" "$dir/$2"
    for name in "$1" "$2"; do
        echo "$name"
        python3 tests/audit/performance_ui.py "$dir/swift$name" "$dir/$name"
    done
done
