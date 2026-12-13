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
        fonts-dejavu-core \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 talkmaster \
    && mkdir -p /work \
    && chown talkmaster:talkmaster /work

COPY --from=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138 /ffmpeg /usr/local/bin/ffmpeg
COPY --from=mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138 /ffprobe /usr/local/bin/ffprobe
COPY linux-${TARGETARCH}/talkmaster /usr/local/bin/talkmaster
COPY linux-${TARGETARCH}/LICENSE /usr/share/licenses/talkmaster/LICENSE

RUN chmod 0755 /usr/local/bin/talkmaster \
    && printf '%s\n' \
        'FFmpeg 9.1, static GPLv3 build from https://github.com/wader/static-ffmpeg' \
        'Image: mwader/static-ffmpeg:9.1-1@sha256:52d9dd0ea1d6521e6205634f27bb187860b1c5a4bb8f7f1279aded27184ae138' \
        'FFmpeg source: https://ffmpeg.org/releases/ and the libraries listed in that build.' \
        'License: GPLv3; full text at /usr/share/common-licenses/GPL-3.' \
        > /usr/share/licenses/talkmaster/FFMPEG.md

USER talkmaster
WORKDIR /work
ENTRYPOINT ["talkmaster"]
CMD ["--help"]
