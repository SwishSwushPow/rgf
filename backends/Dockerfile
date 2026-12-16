FROM rust:1-slim-trixie
# Keep package indexes for non-root apt-get download during investigation.
RUN apt-get update && apt-get install -y --no-install-recommends \
        build-essential ca-certificates curl git jq libssl-dev pkg-config unzip

COPY --from=node:22-bookworm-slim /usr/local/ /usr/local/
# The OpenCode adapter checks for this exact CLI version.
RUN npm install -g @anthropic-ai/claude-code @openai/codex @opencode/cli@2.5.1 \
    && npm cache clean --force

# Match the owner of the temporary bind mounts on Linux.
ARG REVIEW_UID=1000
RUN if [ "$REVIEW_UID" = 0 ]; then REVIEW_UID=1000; fi \
    && useradd --create-home --uid "$REVIEW_UID" review
USER review
ENV HOME=/home/review CARGO_HOME=/home/review/.cargo
