#!/usr/bin/env bash
# Runs the same processes in Camunda 7.24.0 and in Agata and compares the results
# (docs/migration-from-camunda-7.md). Not part of the normal tests or of CI.
#
#   AGATA_TEST_DATABASE_URL  a PostgreSQL database that is only for tests
#   AGATA_COMPARE_IMAGE      optional: another image with Camunda 7.24.0 that serves
#                            /engine-rest on port 8080
#
# Without it, the first run builds the image agata-compare-camunda:7.24.0 from
# scripts/compare-camunda/Dockerfile, which downloads about 230 MB. The image, its base
# image eclipse-temurin and the build cache of Docker stay for the next run. To remove
# the images: docker image rm agata-compare-camunda:7.24.0 and the name after FROM in
# the Dockerfile.
set -euo pipefail

cd "$(dirname "$0")/.."
: "${AGATA_TEST_DATABASE_URL:?set it to a PostgreSQL database that is only for tests (CONTRIBUTING.md)}"
own_image=agata-compare-camunda:7.24.0
image=${AGATA_COMPARE_IMAGE:-$own_image}

dir=$(mktemp -d)
pulled=
# Removes only what this run has started or pulled.
clean_up() {
    trap - EXIT INT TERM
    if [ -s "$dir/container" ]; then
        docker rm --force "$(cat "$dir/container")" >/dev/null 2>&1 || true
    fi
    if [ -n "$pulled" ]; then
        docker image rm "$image" >/dev/null 2>&1 || true
    fi
    rm -rf "$dir"
}
trap clean_up EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Before Camunda starts, so that both do not need memory at the same time.
cargo test --locked -p agata-server --test compare_camunda --no-run

if [ "$image" = "$own_image" ]; then
    # Quick if nothing has changed.
    docker build --tag "$own_image" scripts/compare-camunda
elif ! docker image inspect "$image" >/dev/null 2>&1; then
    pulled=1
    docker pull --quiet "$image"
fi
# A time zone that is not UTC shows where Camunda 7 uses the one of its server.
docker run --detach --rm --cidfile "$dir/container" --name "agata-compare-camunda-$$" \
    --memory 1g --publish 127.0.0.1::8080 \
    --env TZ=Europe/Berlin --env JAVA_OPTS="-Xmx512m -Duser.timezone=Europe/Berlin" \
    "$image" >/dev/null
container=$(cat "$dir/container")
address=$(docker port "$container" 8080/tcp) || {
    echo "error: the container has ended at once" >&2
    exit 1
}

echo "Waiting for Camunda 7 at $address"
SECONDS=0
until curl --silent --fail --max-time 5 --output /dev/null "http://$address/engine-rest/version"; do
    if [ "$SECONDS" -gt 900 ] || ! docker inspect "$container" >/dev/null 2>&1; then
        echo "error: Camunda 7 does not answer" >&2
        exit 1
    fi
    sleep 1
done

AGATA_COMPARE_CAMUNDA=$address CARGO_TERM_COLOR=never cargo test --locked -p agata-server \
    --test compare_camunda -- --ignored --exact --nocapture camunda_and_agata |
    tee "$dir/output"
# Without a test of this name, cargo succeeds, too.
if ! grep --quiet '^test result: ok\. 1 passed;' "$dir/output"; then
    echo "error: the comparison has not run" >&2
    exit 1
fi
