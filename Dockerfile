# The server in a pod.
# Nothing else: no shell, no Node, no web pages. deploy/pods/README.md explains how to use it.
# These two belong together: a program built on Debian 13 does not start on 12.
FROM rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p silicon-browser-backend \
    && install -D target/release/silicon-browser-backend /out/server

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=build /out/server /server
EXPOSE 8080
ENTRYPOINT ["/server"]
