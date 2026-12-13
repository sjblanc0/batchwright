"""Offline checks for deployment manifests and Lambda adapter files."""

from __future__ import annotations

import os
import re
from pathlib import Path

SECRET_PATTERNS = [
    re.compile(r"AKIA[0-9A-Z]{16}"),
    re.compile(r"aws_secret_access_key\s*=", re.IGNORECASE),
    re.compile(r"AWS_SECRET_ACCESS_KEY\s*[:=]", re.IGNORECASE),
]


def runfile(path: str) -> Path:
    srcdir = Path(os.environ["TEST_SRCDIR"])
    workspace = os.environ["TEST_WORKSPACE"]
    return srcdir / workspace / path


def read(path: str) -> str:
    return runfile(path).read_text()


def main() -> None:
    worker_image = read("deploy/Dockerfile.worker")
    assert "USER 10001" in worker_image
    assert "EXPOSE 7000" in worker_image
    assert "5000" not in worker_image

    gpu_image = read("deploy/Dockerfile.gpu")
    assert "USER 10001" in gpu_image
    assert "EXPOSE 8080" in gpu_image

    lambda_template = read("deploy/lambda-worker/template.yaml")
    assert "BATCHWRIGHT_WORKER_CONFIG" in lambda_template
    assert "Timeout" in lambda_template
    assert "ReservedConcurrentExecutions" in lambda_template
    assert "AWS_ACCESS_KEY" not in lambda_template

    proxy_template = read("deploy/lambda-proxy/template.yaml")
    assert "BATCHWRIGHT_UPSTREAM_TOKEN" in proxy_template
    assert "NoEcho: true" in proxy_template
    assert "AWS_ACCESS_KEY" not in proxy_template

    compose = read("deploy/hosted-gpu/compose.yaml")
    assert "8080:8080" in compose
    assert "privileged: true" not in compose
    assert "no-new-privileges:true" in compose

    cloud_run = read("deploy/cloud-run/service.yaml")
    assert "containerPort: 8080" in cloud_run

    azure = read("deploy/azure/containerapp.yaml")
    assert "targetPort: 8080" in azure

    worker_yaml = read("deploy/lambda-worker/worker.yaml")
    assert "transport:" not in worker_yaml
    assert "max_sequences: 1" in worker_yaml

    example = read("batchwright.example.yaml")
    assert "type: native" in example

    for path in [
        "docs/deployment.md",
        "docs/hosted-gpu.md",
        "docs/lambda.md",
        "deploy/lambda-worker/README.md",
        "deploy/lambda-proxy/README.md",
    ]:
        read(path)

    for path in runfile("deploy").rglob("*"):
        if path.is_file() and path.suffix in {".yaml", ".yml", ".md", ".py", ".dockerfile"}:
            text = path.read_text()
            assert not any(pattern.search(text) for pattern in SECRET_PATTERNS), path


if __name__ == "__main__":
    main()
