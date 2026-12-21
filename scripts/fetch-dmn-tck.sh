#!/usr/bin/env bash
# Downloads the DMN TCK test cases at a pinned commit into target/dmn-tck
# (ADR-0038). They are never copied into this repository: their license is
# unclear. Git verifies the content against the commit hash.
set -euo pipefail

commit=83608b156ec261462f55d9826ea11bc44f3d9c7d
cd "$(dirname "$0")/.."
dir=target/dmn-tck

if [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" = "$commit" ]; then
    echo "DMN TCK is up to date"
    exit 0
fi
mkdir -p "$dir"
git -C "$dir" init --quiet
git -C "$dir" sparse-checkout set --no-cone '/TestCases/**/*.dmn' '/TestCases/**/*.xml'
git -C "$dir" fetch --quiet --depth 1 --filter=blob:none https://github.com/dmn-tck/tck "$commit"
git -C "$dir" -c advice.detachedHead=false checkout --quiet "$commit"
echo "DMN TCK downloaded to $dir"
