# Development

How to build OpSkills from source, run it locally, and how changes reach `main` and
become releases.

## Repository layout

| Path | What it is |
|---|---|
| [`server/`](../server/) | The `opskills` server and agent in Rust, with [packaging](../server/packaging/): the server `.deb` and the agent `.deb` and `.rpm` |
| [`ui/`](../ui/) | The web app: React, TypeScript, Vite and Tailwind CSS, built into the server |
| [`web/`](../web/) | The opskills.app website and its guides, deployed to Cloudflare Workers |
| [`docs/`](.) | User documentation and [release notes](releases/) |
| [`deploy/`](../deploy/) | Deploying agents to many hosts: SSH script, Ansible playbook, cloud-init |
| [`notes/`](../notes/) | Design documents: [packaging and configuration](../notes/01-packaging-and-config.md), [architecture](../notes/02-architecture.md) |
| [`compose.yaml`](../compose.yaml) | Run the published image with Docker Compose |
| [`Dockerfile`](../Dockerfile) | Builds the container image and all packages from source |
| [`RELEASING.md`](../RELEASING.md) | How releases and the website are built and published by GitHub Actions |

## What you need

- Node.js 24 (the version in `.nvmrc`; with nvm, run `nvm use`).
- Stable Rust.
- Docker, only for release builds.

## Server

The server embeds the built web app, so build the UI first:

```bash
(cd ui && npm install && npm run build)
cd server
cargo test
OPSKILLS_DATA__DIR=./data OPSKILLS_LOGS__FORMAT=pretty cargo run
```

It prints the admin password once, on the first start, and listens on
http://localhost:8080. Keep `cargo clippy --all-targets` free of warnings.

## Web app

```bash
cd ui
npm install
npm run dev        # http://localhost:5173
npm run build      # production build in ui/dist
npm run typecheck
```

Press `Cmd+K` (or `Ctrl+K`) to open the command palette. Add `?theme=light` or
`?theme=dark` to the URL to force a theme.

## Release builds

Everything builds from source in Docker, for both `amd64` and `arm64`:

```bash
# Server .deb and agent .deb/.rpm packages into ./dist
docker buildx build --target packages --output type=local,dest=dist .

# Container image
docker buildx build --platform linux/amd64,linux/arm64 -t opskills .
```

The binaries are static (musl), cross-compiled with
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild), which uses Zig as the C
compiler and linker. The agent packages are built with
[nFPM](https://nfpm.goreleaser.com/). Both tools are downloaded and checksum-verified
inside the build.

## Continuous integration and delivery

Every pull request runs two checks:

- **`checks`** ([`checks.yml`](../.github/workflows/checks.yml)): the web app's
  type-check and build, `cargo clippy` with warnings as errors, the server tests, and
  ShellCheck on the shell scripts.
- **`image`** ([`docker.yml`](../.github/workflows/docker.yml)): the container image for
  both architectures, with all tests run inside the build.

`docker.yml` also publishes the image to
[Docker Hub](https://hub.docker.com/r/opskills/opskills):

| Event | Image tags |
|---|---|
| Pull request | Built and tested, not published |
| Merge to `main` | `edge`, `sha-<commit>` |
| Version tag `vX.Y.Z` | `X.Y.Z`, `X.Y`, `latest` |

It needs the repository variable `DOCKERHUB_USERNAME` and the secret `DOCKERHUB_TOKEN`
(a Docker Hub access token with read and write access).

Releases are tagged, built and published by GitHub Actions when a version bump lands on
`main`. [RELEASING.md](../RELEASING.md) has the steps.

## Pull requests and merging

`main` is protected by two repository rulesets:

- **Always, for everyone:** no force pushes or deletion, and the `image` and `checks`
  checks must pass before a merge.
- **Maintainers approve:** changes land only through squash-merged pull requests that a
  member of the organization's maintainers team approves. A new push dismisses earlier
  approvals, and only maintainers can merge. Organization owners can merge their own
  pull requests by bypassing the approval rule.

Before your first pull request is merged, you'll be asked to agree to the
[Contributor License Agreement](../CLA.md).

## Website

```bash
cd web
npm install
npm run dev        # local preview
npm run deploy     # deploy to Cloudflare (requires `npx wrangler login`)
```

`opskills.app` serves the site. `getopskills.com` and `opskills.dev` redirect to it.
Merges to `main` that change `web/` deploy it; see [RELEASING.md](../RELEASING.md).
