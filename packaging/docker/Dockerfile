# aircurtain in proxy mode (E13-EN02-T07): a Streamable HTTP firewall in front of an MCP
# server, from the static musl binary of a release.
#
#   docker build --build-arg VERSION=0.1.0 -t aircurtain packaging/docker
#   docker run --rm -p 127.0.0.1:7400:7400 -v "$PWD:/work" aircurtain \
#     --listen 0.0.0.0:7400 --upstream-url https://mcp.example.com/mcp \
#     --allowed-host 127.0.0.1:7400 --allowed-host localhost:7400 \
#     --policy /work/mcp-policy.yaml --client-token-file /work/token
#
# Listening on 0.0.0.0 inside the container is what makes -p work. A non-loopback bind
# requires a client token, and only the --allowed-host values pass the Host check (DNS
# rebinding defense), so name the host and port your clients use.
FROM alpine:3.22 AS fetch
ARG VERSION
ARG TARGETARCH
ARG REPOSITORY=igal-abachi-dev/aircurtain
RUN test -n "$VERSION" || (echo "pass --build-arg VERSION=x.y.z" && exit 1)
RUN apk add --no-cache curl xz \
 && case "$TARGETARCH" in \
      amd64) target=x86_64-unknown-linux-musl ;; \
      arm64) target=aarch64-unknown-linux-musl ;; \
      *) echo "no build for $TARGETARCH" && exit 1 ;; \
    esac \
 && base="https://github.com/$REPOSITORY/releases/download/v$VERSION" \
 && curl -fsSLO "$base/aircurtain-$target.tar.xz" \
 && curl -fsSLO "$base/aircurtain-$target.tar.xz.sha256" \
 && sha256sum -c "aircurtain-$target.tar.xz.sha256" \
 && tar -xJf "aircurtain-$target.tar.xz" \
 && cp "$(find . -type f -name aircurtain | head -n1)" /aircurtain \
 && mkdir -p /data && chown 65532:65532 /data

FROM scratch
COPY --from=fetch /aircurtain /aircurtain
COPY --from=fetch --chown=65532:65532 /data /data
ENV AIRCURTAIN_HOME=/data
USER 65532:65532
EXPOSE 7400
ENTRYPOINT ["/aircurtain", "proxy"]
