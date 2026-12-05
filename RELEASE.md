# Releasing

Publishing runs from [release.yml](.github/workflows/release.yml). It is driven by a `v*` tag and
authenticates with a short-lived crates.io token obtained over OIDC. There is no
`CARGO_REGISTRY_TOKEN` secret in this repository.

## The version rule

The tag is `v` plus the version in every member manifest. Tag `v0.3.1` publishes the group only if
`config/Cargo.toml` and `keepass/Cargo.toml` both say `version = "0.3.1"`. The `version` job fails
if any manifest disagrees or differs from the tag.

This workspace ships two crates at the group version: `neotales-config` in `config/` and
`neotales-config-keepass` in `keepass/`. `neotales-config-keepass` depends on `neotales-config` by
version as well as by path, so `neotales-config` always publishes first.

Because `neotales-config` at a new version is not on crates.io before release, `cargo publish -p
neotales-config-keepass --dry-run` cannot resolve it directly. Use `eng/release/stage_gate.py gate`
to package and verify the full group against a local staged registry built from `Cargo.lock`:

```sh
python3 eng/release/stage_gate.py gate \
  --record target/package/gate-record.json \
  --record-sha256-out target/package/gate-record.sha256
RECORD_SHA256=$(cat target/package/gate-record.sha256)
python3 eng/release/stage_gate.py preflight \
  --record target/package/gate-record.json \
  --expected-record-sha256 "$RECORD_SHA256" \
  --artifact-dir target/package
```

The one exception to tag-driven publishing is a brand-new crate's first version, which is uploaded
manually once before OIDC trusted publishing can be configured.

## First publish of a new crate

crates.io trusted publishing cannot create a new crate. The OIDC exchange requires a crate that
already exists on crates.io with a trusted publisher configured on it.

The first version of a new crate is `0.0.0-alpha.0`. The first upload runs through
`/home/dev/work/rs/publish.sh <dir>`. Only `system-admin` handles the token and invokes `publish.sh`;
no token enters this repository or shell history.

1. Set `version = "0.0.0-alpha.0"` in `config/Cargo.toml` and `keepass/Cargo.toml`, run
   `cargo build` so `Cargo.lock` matches, and commit on a clean working tree.
2. Run `stage_gate.py gate` and `stage_gate.py preflight` to verify both crates package together
   and confirm `0.0.0-alpha.0` is `absent` on crates.io.
3. Upload the core crate first, then verify it is live on crates.io before uploading the provider:

   ```sh
   ~/work/rs/publish.sh config
   ```

   Wait for the index entry and confirm the downloaded `.crate` matches the recorded gate digest:

   ```sh
   version=$(python3 -c 'import tomllib;print(tomllib.load(open("config/Cargo.toml","rb"))["package"]["version"])')
   curl -fsSL -o "/tmp/neotales-config-$version.crate" \
     "https://static.crates.io/crates/neotales-config/neotales-config-$version.crate"
   python3 eng/release/stage_gate.py state --manifest config/Cargo.toml --artifact-dir /tmp
   ```

4. Upload the provider crate second, then verify its downloaded `.crate` matches as well:

   ```sh
   ~/work/rs/publish.sh keepass
   ```

   ```sh
   version=$(python3 -c 'import tomllib;print(tomllib.load(open("keepass/Cargo.toml","rb"))["package"]["version"])')
   curl -fsSL -o "/tmp/neotales-config-keepass-$version.crate" \
     "https://static.crates.io/crates/neotales-config-keepass/neotales-config-keepass-$version.crate"
   python3 eng/release/stage_gate.py state --manifest keepass/Cargo.toml --artifact-dir /tmp
   ```

5. Configure the Trusted Publisher on crates.io for both `neotales-config` and
   `neotales-config-keepass`:
   - Publisher: GitHub
   - Repository owner: `neotales`
   - Repository name: `rs-config`
   - Workflow filename: `release.yml`
   - Environment: leave empty
6. Enable **Trusted Publishing Only** on both crates once the publisher is saved so long-lived API
   tokens cannot publish later versions.
7. Bump to the next version when ready and let `v*` tags trigger `release.yml`. Do not run
   `publish.sh` for these crates again.

## Later releases

1. Bump the version in `config/Cargo.toml`, `keepass/Cargo.toml`, and `keepass/Cargo.toml`'s
   `neotales-config` dependency, then run `cargo build` and commit the manifests and `Cargo.lock`.
2. Push `dev`.
3. Tag the release commit `vX.Y.Z` and push the tag:

   ```sh
   git tag -a vX.Y.Z -m "vX.Y.Z"
   git push origin dev
   git push origin vX.Y.Z
   ```

4. `release.yml` runs formatting, clippy, tests, doctests, and `stage_gate.py gate`, verifies the
   tag matches every manifest version, exchanges a GitHub OIDC token via
   `rust-lang/crates-io-auth-action`, publishes `neotales-config`, waits through index lag if
   needed, and publishes `neotales-config-keepass`.

A manual `workflow_dispatch` run executes checks and `stage_gate.py preflight` only and publishes
nothing.

## What is not allowed

- `pull_request_target` and `workflow_run` must not be added anywhere.
- No long-lived `CARGO_REGISTRY_TOKEN` secret in GitHub Actions. The `publish` job requests
  `id-token: write` and `contents: read` only.
- No publishing from a branch or a dirty working tree.
- No republishing a version. If a publish fails after crates.io accepted the upload, bump the
  patch version and tag again.

## Failure modes

| Symptom | Cause and action |
| --- | --- |
| `version` job: tag does not match `vX.Y.Z` | Manifest versions and tag disagree. Delete the tag, fix the manifests, and re-tag. |
| `publish` job: OIDC exchange fails | The crate does not exist on crates.io yet, or the trusted publisher owner, repo, workflow (`release.yml`), or empty environment does not match. |
| `publish` job: `neotales-config-keepass` cannot select `neotales-config` | Index lag after the core upload. The job retries automatically; if retries exhaust, re-run the failed job after verifying the core version is indexed. |
| `publish` job: `already uploaded` | The version was already published, such as the manual `0.0.0-alpha.0` upload. Bump the version. |
| `publish` job: `cargo publish` rejects token | Trusted Publishing Only mode is on without a matching trusted publisher configured on crates.io. |
