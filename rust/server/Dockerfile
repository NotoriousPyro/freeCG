# Copyright 2026 NotoriousPyro
#
# Use of this source code is governed by an MIT-style
# license that can be found in the LICENSE file or at
# https://opensource.org/licenses/MIT.

# The team server and its publisher, from the programs of a release. Its context
# is the unpacked archive for Linux. docs/team-server.md has the commands.

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS folders
# A new volume takes the owner of these.
RUN install -d -o 65532 -g 65532 /data/store /data/work

FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS publisher
RUN apt-get update && apt-get install -y --no-install-recommends git && rm -rf /var/lib/apt/lists/*
COPY LICENSE THIRD-PARTY.txt /usr/share/doc/freecg/
COPY freecg-ingest /usr/local/bin/
COPY --from=folders --chown=65532:65532 /data /data
# The checkout is mounted and belongs to another user.
ENV FREECG_STORE=/data/store \
    GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=safe.directory GIT_CONFIG_VALUE_0=*
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/freecg-ingest"]

FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f AS server
COPY LICENSE THIRD-PARTY.txt /usr/share/doc/freecg/
COPY freecg-server /usr/local/bin/
COPY --from=folders --chown=65532:65532 /data/store /data/store
ENV FREECG_STORE=/data/store \
    FREECG_TOKENS=/config/tokens.json FREECG_GRANTS=/config/grants.json \
    FREECG_TLS_CERT=/config/cert.pem FREECG_TLS_KEY=/config/key.pem
VOLUME /data/store
USER 65532:65532
EXPOSE 7000
# It only reads, so it can be stopped at any moment.
STOPSIGNAL SIGKILL
HEALTHCHECK --interval=30s --timeout=5s CMD ["/usr/local/bin/freecg-server", "health", "7000"]
ENTRYPOINT ["/usr/local/bin/freecg-server"]
CMD ["--listen", "0.0.0.0:7000"]
