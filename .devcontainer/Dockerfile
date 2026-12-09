FROM ubuntu:24.04

ENV DEBIAN_FRONTEND=noninteractive
ENV LANG=C.UTF-8

ARG USER_UID=1000
ARG USER_GID=1000
ARG BAZELISK_VERSION=v1.31.0

RUN apt-get update && apt-get install --yes --no-install-recommends \
        build-essential \
        ca-certificates \
        capnproto \
        curl \
        git \
        gnupg \
        libcapnp-dev \
        pkg-config \
        python3 \
        python3-dev \
        python3-pip \
        python3-venv \
        sudo \
        unzip \
    && curl --fail --silent --show-error --location https://deb.nodesource.com/setup_22.x | bash - \
    && apt-get install --yes --no-install-recommends nodejs \
    && curl --fail --silent --show-error --location \
        "https://github.com/bazelbuild/bazelisk/releases/download/${BAZELISK_VERSION}/bazelisk-linux-amd64" \
        --output /usr/local/bin/bazelisk \
    && chmod 0755 /usr/local/bin/bazelisk \
    && ln --symbolic /usr/local/bin/bazelisk /usr/local/bin/bazel \
    && rm -rf /var/lib/apt/lists/*

RUN set -eux; \
    if getent passwd "${USER_UID}" >/dev/null; then \
        existing_user="$(getent passwd "${USER_UID}" | cut -d: -f1)"; \
    else \
        existing_user=""; \
    fi; \
    if getent group "${USER_GID}" >/dev/null; then \
        existing_group="$(getent group "${USER_GID}" | cut -d: -f1)"; \
    else \
        existing_group=""; \
    fi; \
    if [ -z "${existing_group}" ]; then \
        groupadd --gid "${USER_GID}" vscode; \
    elif [ "${existing_group}" != "vscode" ]; then \
        groupmod --new-name vscode "${existing_group}"; \
    fi; \
    if [ -z "${existing_user}" ]; then \
        useradd --uid "${USER_UID}" --gid "${USER_GID}" --create-home --shell /bin/bash vscode; \
    elif [ "${existing_user}" != "vscode" ]; then \
        usermod --login vscode --home /home/vscode --move-home "${existing_user}"; \
    fi; \
    echo 'vscode ALL=(root) NOPASSWD:ALL' > /etc/sudoers.d/vscode; \
    chmod 0440 /etc/sudoers.d/vscode; \
    mkdir -p /workspaces/batchwright; \
    chown --recursive vscode:vscode /workspaces

ENV HOME=/home/vscode
ENV CARGO_HOME=/home/vscode/.cargo
ENV RUSTUP_HOME=/home/vscode/.rustup
ENV PATH=/home/vscode/.cargo/bin:${PATH}

USER vscode

RUN curl --proto '=https' --tlsv1.2 --silent --show-error https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain stable \
    && rustup component add rustfmt clippy

RUN USE_BAZEL_VERSION=9.3.3 bazel version

WORKDIR /workspaces/batchwright

CMD ["bash"]
