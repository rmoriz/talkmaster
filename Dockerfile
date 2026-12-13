# syntax=docker/dockerfile:1
FROM debian:trixie-slim

ARG TARGETARCH
ARG REVISION=unknown

LABEL org.opencontainers.image.source="https://github.com/rmoriz/talkmaster"
LABEL org.opencontainers.image.licenses="GPL-3.0-or-later"
LABEL org.opencontainers.image.revision="${REVISION}"
LABEL org.opencontainers.image.title="talkmaster"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        ffmpeg \
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 talkmaster \
    && mkdir -p /work \
    && chown talkmaster:talkmaster /work

COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster
COPY linux-${TARGETARCH}/LICENSE /usr/share/licenses/talkmaster/LICENSE

RUN chmod 0755 /usr/local/bin/talkmaster

USER talkmaster
WORKDIR /work
ENTRYPOINT ["talkmaster"]
CMD ["--help"]
