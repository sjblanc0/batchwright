# Deployment profiles

| Profile | Worker backend | Runtime | Supported API |
|---|---|---|---|
| Local stdio | `native` | Full serial and batched | Full HTTP/SSE |
| Split control plane / private worker | `native` | Full serial and batched | Full HTTP/SSE |
| Hosted GPU all-in-one | `native` | Full serial and batched | Full HTTP/SSE |
| AWS Lambda worker | `aws-lambda` | One serial non-streaming generation per invocation | Non-streaming JSON |
| Lambda edge proxy | Upstream control plane | No model execution | Non-streaming JSON |

The control plane is the only public HTTP API. Worker endpoints are private. Lambda profiles cannot enter the batched scheduler or the streaming path.

Real hosted GPU and cloud runs are manual because CI has no provider credentials or GPU. Offline checks validate manifests and adapters only.
