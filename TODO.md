# Cloud and distributed configuration stores

Each remote or cloud provider ships as a separate workspace crate named `neotales-config-<provider>`. That keeps `neotales-config` free of network clients, TLS stacks, and cloud SDKs. Each provider implements `neotales_config::Source` and exposes a `Builder` extension trait (`with_<provider>` and `with_<provider>_options`).

## Distributed configuration stores

- [ ] **etcd** (`neotales-config-etcd`): prefix scan over v3 gRPC/HTTP API, key-prefix stripping, delimiter mapping, optional TLS and auth, revision tracking for `Reload::refresh`.
- [ ] **Azure App Configuration** (`neotales-config-azure-appconfig`): key-value fetch by label and prefix filter, JSON content-type parsing, ETag/watch-key checks, Azure Key Vault reference resolution hook, Managed Identity and connection-string auth.
- [ ] **HashiCorp Consul** (`neotales-config-consul`): KV prefix listing, ACL token support, CAS/modify-index change checks, optional datacenter and namespace selection.
- [ ] **AWS AppConfig** (`neotales-config-aws-appconfig`): application/environment/configuration profile fetch via AppConfig Data API, version token tracking, JSON/YAML/text payload mapping.
- [ ] **AWS Systems Manager Parameter Store** (`neotales-config-aws-ssm`): `GetParametersByPath` recursive pagination, `WithDecryption` opt-in, path-prefix stripping to nested maps.
- [ ] **Google Cloud Runtime Configurator and Firebase Remote Config** (`neotales-config-gcp-config`): variable prefix tree or template fetch with service-account / ADC auth.
- [ ] **Kubernetes ConfigMaps and Secrets** (`neotales-config-k8s`): watch or fetch named ConfigMaps and Secrets in a namespace, plus projected volume directory reader for in-cluster pods without API-server calls.
- [ ] **Apache ZooKeeper** (`neotales-config-zookeeper`): recursive znode tree read under a root znode, UTF-8 leaf values or structured payloads.
- [ ] **Nacos and Spring Cloud Config** (`neotales-config-nacos`, `neotales-config-spring`): namespace/group/data-id or application/profile/label fetch for JVM-interoperable environments.

## Cloud secret stores and vaults

- [ ] **Azure Key Vault** (`neotales-config-azure-keyvault`): explicit secret allowlist or prefix mapping, version pinning, Managed Identity / credential factory auth, secret-name delimiter mapping.
- [ ] **AWS Secrets Manager** (`neotales-config-aws-secrets`): explicit secret ID or prefix filter, JSON key-value flattening or raw string mapping, stage (`AWSCURRENT`) selection.
- [ ] **Google Cloud Secret Manager** (`neotales-config-gcp-secrets`): project/secret/version resource mapping, ADC auth, UTF-8 secret decoding.
- [ ] **HashiCorp Vault and OpenBao** (`neotales-config-vault`): KV v1 and KV v2 mount/path reads, token / AppRole / Kubernetes auth, explicit field mapping or subtree expansion.
- [ ] **1Password, Infisical, Doppler, and Bitwarden Secrets Manager**: opt-in provider crates over their respective service-token APIs with explicit allowlists.

## Shared provider contract

Every new provider crate must satisfy these rules before release:

- [ ] Redacted `Debug` implementations that omit credentials, endpoints, paths, keys, and values.
- [ ] Kind-only `SourceError` returns (`Unavailable`, `Invalid`, `Unrepresentable`) with no upstream SDK message or secret text forwarded.
- [ ] Explicit request timeouts, payload size bounds, and retry limits.
- [ ] Integration tests against local emulators or mock HTTP/gRPC servers without requiring live cloud accounts in CI.
- [ ] Optional `reload` feature forwarding `neotales-config/reload` where applicable.
