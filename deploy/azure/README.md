# Azure Container Apps control plane

This manifest is a conservative control-plane wrapper. It does not claim GPU support.

- Replace the managed environment and image placeholders.
- Expose only the Rust HTTP port.
- Keep native worker endpoints private.
- Use managed identity or secret references; never inline credentials.
- Verify region GPU availability and scale-to-zero behavior before claiming them.
