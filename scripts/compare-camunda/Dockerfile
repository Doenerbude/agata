# Camunda 7.24.0 for scripts/compare-camunda.sh, from the distribution "Camunda 7
# Run" that Camunda itself offers for download. Only for the comparison: there is no
# sign-in, and all data is gone when the container ends.
FROM eclipse-temurin:17.0.21.1_2-jre-noble

# Camunda publishes no checksum. This is the one of our first download, on 2026-12-25.
ENV RUN_SHA256=326e452c5688cf598c12b3297ccf733d1e59c0d81ac570c43a0342d379134b40
RUN set -eu; \
    apt-get update; \
    apt-get install --yes --no-install-recommends ca-certificates curl unzip; \
    curl --fail --silent --show-error --location --output /tmp/run.zip \
        https://downloads.camunda.cloud/release/camunda-bpm/run/7.24/camunda-bpm-run-7.24.0.zip; \
    echo "$RUN_SHA256  /tmp/run.zip" | sha256sum --check --strict; \
    unzip -q /tmp/run.zip -d /opt/camunda; \
    chmod -R a+rX /opt/camunda; \
    rm -rf /tmp/run.zip /var/lib/apt/lists/*; \
    useradd --system --create-home --uid 10001 camunda

# They win over the settings of the distribution.
ENV SPRING_DATASOURCE_URL="jdbc:h2:mem:camunda;DB_CLOSE_DELAY=-1" \
    CAMUNDA_BPM_RUN_EXAMPLE_ENABLED=false

USER 10001
WORKDIR /home/camunda
EXPOSE 8080
CMD ["bash", "/opt/camunda/internal/run.sh", "start", "--rest"]
