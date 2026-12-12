# Deployment smoke checks

`bazel test //deploy:smoke` reads the Lambda templates, container manifests, compose file, and deployment docs. It checks for required environment variables, non-root users, private ports, conservative provider fields, and accidental AWS credentials. It does not call AWS, GCP, Azure, or Docker.
