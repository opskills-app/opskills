# Releasing OpSkills

Releases are built and published by GitHub Actions. A maintainer prepares the
version in a pull request; merging it tags and releases that version. Nothing is
built or uploaded from a laptop.

## What runs where

| Workflow | When | What it does |
|---|---|---|
| [`docker.yml`](.github/workflows/docker.yml) | Pull requests, merges to `main`, version tags | Builds and tests the image for `linux/amd64` and `linux/arm64`. Merges publish `opskills/opskills:edge`; a tag `v1.2.3` publishes `1.2.3`, `1.2` and `latest` |
| [`tag.yml`](.github/workflows/tag.yml) | Merges to `main` that change `server/Cargo.toml` or `docs/releases/` | If the version in `server/Cargo.toml` has no tag yet and `docs/releases/vX.Y.Z.md` exists, tags the merge commit `vX.Y.Z` and starts `release.yml` and `docker.yml` on it |
| [`release.yml`](.github/workflows/release.yml) | Version tags; pull requests that change packaging | Builds the server and agent packages and checks their versions and architectures (read only). For tags, a separate job attests their build provenance, writes `SHA256SUMS` and publishes the GitHub release, then starts the website's deploy. Pull requests only build and check |

## Cutting a release

1. **Version bump pull request.** Set the new version in `server/Cargo.toml` and
   `ui/package.json` (then `npm install --package-lock-only` in `ui/`), and update
   the version in `README.md`, `docs/` and `compose.yaml`. Add the release notes as `docs/releases/vX.Y.Z.md`:
   what's new, how to upgrade, and how to install. The workflow adds the downloads
   table and checksums.
2. **Merge it.** `Tag releases` tags the merge commit `vX.Y.Z` (an annotated tag by
   `github-actions[bot]`) and starts `Release` and `Docker image` on it.
3. **Watch the runs** under Actions: `Release` (packages, release, then the website's deploy)
   and `Docker image` (the image). When both are green, the release is out.

The version and notes can also land in separate pull requests: nothing is tagged
until both are on `main`.

If `Tag releases` fails, a maintainer can tag the merge commit by hand; pushing a
tag starts both workflows directly:

```bash
git switch main && git pull --ff-only
git tag -s vX.Y.Z -m "OpSkills vX.Y.Z (preview)"
git push origin vX.Y.Z
```

Either way, the tag must match `server/Cargo.toml`, or the release workflow stops
before building anything.

To check a release afterwards:

```bash
gh release download vX.Y.Z --repo opskills-app/opskills
sha256sum --check SHA256SUMS
gh attestation verify opskills_X.Y.Z_amd64.deb --repo opskills-app/opskills
docker run --rm --platform linux/arm64 opskills/opskills:X.Y.Z --version
```

If a release run fails after creating the release, fix the cause and re-run the
workflow: it replaces the release's files and notes rather than failing.

## The website

The opskills.app website is in a repository of its own. A release needs no change
there: once the release is published, `release.yml` starts the website's deploy, which
puts the latest release on the home page. The pill at the top shows the release's
headline, taken from the subject of the commit the release is tagged on, so title the
version bump pull request like `v1.2.3: what's new in a few words`.

If `SITE_DEPLOY_TOKEN` is missing or has expired, the release still completes with a
warning; run the website's workflow by hand, then renew the token.

## Settings the workflows need

| Name | Kind | Used by | What it is |
|---|---|---|---|
| `DOCKERHUB_USERNAME` | Variable | `docker.yml` | Docker Hub account that owns `opskills/opskills` |
| `DOCKERHUB_TOKEN` | Secret | `docker.yml` | Docker Hub access token with read and write access |
| `SITE_REPOSITORY` | Variable | `release.yml` | The website's repository, as `owner/name` |
| `SITE_DEPLOY_TOKEN` | Secret | `release.yml` | A fine-grained personal access token for the website's repository only, with **Actions: Read and write**, used to start its deploy |

Pull requests from forks never get these secrets, and the publishing
parts of `release.yml` don't run for pull requests.
