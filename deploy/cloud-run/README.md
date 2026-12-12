# Cloud Run control plane

This manifest is a conservative control-plane wrapper. It does not claim GPU support; pair it with a private native worker endpoint or keep the all-in-one profile when GPU is required.

- Keep worker endpoints private; Cloud Run is the only public HTTP surface.
- Set min instances only when cold starts are unacceptable.
- Provide config and secrets through Cloud Run volumes or environment references. Do not commit credentials.
- GPU availability and streaming behavior vary by region and are not assumed.
