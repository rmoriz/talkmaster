# syntax=docker/dockerfile:1
ARG FFMPEG_IMAGE=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138
FROM ${FFMPEG_IMAGE} AS ffmpeg

FROM debian:trixie-slim

ARG TARGETARCH
ARG REVISION=unknown
ARG FFMPEG_IMAGE

LABEL org.opencontainers.image.source="https://github.com/rmoriz/talkmaster"
LABEL org.opencontainers.image.licenses="GPL-3.0-or-later"
LABEL org.opencontainers.image.revision="${REVISION}"
LABEL org.opencontainers.image.title="talkmaster"

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 talkmaster \
    && mkdir -p /work \
    && chown talkmaster:talkmaster /work

COPY --from=ffmpeg /ffmpeg /usr/local/bin/ffmpeg
COPY --from=ffmpeg /ffprobe /usr/local/bin/ffprobe
COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster
COPY linux-${TARGETARCH}/LICENSE /usr/share/licenses/talkmaster/LICENSE

RUN chmod 0755 /usr/local/bin/talkmaster \
    && { \
        printf '%s\n' \
            "FFmpeg static build: ${FFMPEG_IMAGE}" \
            'Build recipe and pinned library versions: https://github.com/wader/static-ffmpeg/tree/9.1-1' \
            'FFmpeg source: https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz' \
            'License: GPLv3; full text at /usr/share/common-licenses/GPL-3.' \
            ''; \
        ffmpeg -hide_banner -buildconf; \
    } > /usr/share/licenses/talkmaster/FFMPEG.md

USER talkmaster
WORKDIR /work
ENTRYPOINT ["talkmaster"]
CMD ["--help"]
