#!/usr/bin/env bash
# Exercise login routing, authentication, settings, shell startup and status.
set -euo pipefail
script_dir=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
cd "${script_dir%/scripts}"
mkdir -p .cache/aws-login

# Keep the slow mutation run separate from the regular CI/release checks.
# Limit status.rs to login-related functions, leaving the timestamp and SHA-1
# implementation out of this suite. Include error returns for io::Result.
cargo mutants --cargo-arg=--locked \
    --re '^src/aws(\.rs|/(auth|login|settings)\.rs):' \
    --re '^src/aws/status\.rs:.* (run|expiry|login_hint|session)( ->|$)' \
    --error 'std::io::Error::other("mutated")' \
    --output .cache/aws-login \
    "$@"
