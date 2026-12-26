# syntax=docker/dockerfile:1
FROM node:24-alpine AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY migrations migrations
# The server embeds the UI (ADR-0072).
COPY --from=web /web/dist web/dist
RUN cargo build --release --bin agata

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/agata /usr/local/bin/agata
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/agata"]
CMD ["serve"]
