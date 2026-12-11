# OpSkills

**Runbooks your whole team can run.**

OpSkills turns the operational procedures you repeat (restarts, certificate
rotations, failover drills, cleanups) into safe, self-service runbooks. They run
across your hosts by hand, on a schedule, from a webhook, or through the API,
with live output, approvals and a full audit trail.

[Website](https://opskills.app) · [Guides with screenshots](https://opskills.app/guides/) · [Documentation](docs/) · [Releases](https://github.com/opskills-app/opskills/releases)

> **Status:** v0.44.1 preview. Until 1.0 a minor release can change the API; the
> [release notes](docs/releases/) list every breaking change.

## Quick start

```bash
docker run -d --name opskills \
  -p 127.0.0.1:8080:8080 \
  -v opskills-data:/var/lib/opskills \
  --restart unless-stopped \
  opskills/opskills:0.44.1
docker logs opskills 2>&1 | grep 'Admin password'
```

1. Open http://localhost:8080 and sign in as `admin` with that password. OpSkills asks
   you to choose your own.
2. On the Overview, press **Start from an example**, save the Hello world runbook it
   opens, and press **Run now**. The output streams live.
3. To run on other machines, open **Hosts**, press **Add host**, and paste the commands
   it shows on a Linux machine. Then pick the host under **Run on** in a runbook.

Runbooks run shell commands, so this keeps OpSkills reachable from your own machine
only. Read [Security](docs/security.md) before you open it to a network.

Prefer a system service? There is a package for Debian and Ubuntu, and a
[`compose.yaml`](compose.yaml) for Docker Compose. [Install and run](docs/install.md)
walks through each, with upgrades, backups and troubleshooting.

## What it does

- **Runbooks:** steps that run a command, copy a file, call another runbook, send an
  HTTP request or wait for approval, with typed inputs (a file among them, put on
  every host of the run), outputs handed from step to step, conditions on steps, retries, timeouts and rollouts across hosts: one by one,
  in parallel, in batches or in tiers, in an order you choose, with canary hosts
  first. Templates for everyday jobs to start from. Or run a command once, without a
  runbook.
- **Hosts:** a small agent that connects out over HTTPS (`.deb` and `.rpm`), or SSH with
  pinned host keys, through a jump host where the hosts need one. Inventory from a
  list, a URL, a program or a plugin like Amazon EC2.
- **Plugins** add steps and inventory sources: the Ansible plugin runs playbooks on a
  runbook's hosts, through the agents and SSH hosts OpSkills already reaches.
- **Automation:** schedules, webhooks, API tokens, and notifications by email or chat.
  Runbooks as YAML files, to import with a check first, or to take from a Git
  repository where a person reviews each change before it is applied.
- **Teams:** workspaces, users with roles, single sign-on with your identity provider,
  an audit log and an encrypted vault. A workspace travels to another server as one
  file.
- **Operations:** live output with search, quiet steps, highlights and output drawn as
  tables, JSON or Markdown, run history, Prometheus metrics, output in
  S3-compatible storage, and a pause for new runs, so an upgrade cuts nothing off.

## Documentation

Every document, by subject: [docs/README.md](docs/README.md). The short version:

| To | Read |
|---|---|
| Install, upgrade, back up, put it behind HTTPS | [docs/install.md](docs/install.md) |
| Change a setting | [docs/configuration.md](docs/configuration.md) |
| Write runbooks: steps, inputs, schedules, webhooks, notifications | [docs/runbooks.md](docs/runbooks.md) |
| Start a runbook from a template | [docs/templates.md](docs/templates.md) |
| Run a command once, without a runbook | [docs/commands.md](docs/commands.md) |
| Keep runbooks in files, move them between servers, apply them from a pipeline | [docs/runbook-files.md](docs/runbook-files.md) |
| Take a workspace's runbooks from a Git repository | [docs/git-sync.md](docs/git-sync.md) |
| Add hosts with the agent, over SSH, or from an inventory | [docs/hosts.md](docs/hosts.md), [docs/ssh.md](docs/ssh.md), [docs/inventory.md](docs/inventory.md) |
| Set up people, workspaces and single sign-on | [docs/users.md](docs/users.md), [docs/workspaces.md](docs/workspaces.md), [docs/sign-in.md](docs/sign-in.md) |
| Move a workspace to another server, or start a new one from it | [docs/workspace-archives.md](docs/workspace-archives.md) |
| Keep secrets | [docs/vault.md](docs/vault.md) |
| Pause new runs before an upgrade or during a freeze | [docs/maintenance.md](docs/maintenance.md) |
| See what happened | [docs/audit.md](docs/audit.md), [docs/history.md](docs/history.md), [docs/metrics.md](docs/metrics.md), [docs/output-storage.md](docs/output-storage.md) |
| Install plugins, and use their steps, like Ansible's | [docs/plugins.md](docs/plugins.md) |
| Call the API | [docs/api.md](docs/api.md) |
| Understand the security model | [docs/security.md](docs/security.md) |
| Build from source | [docs/development.md](docs/development.md) |

## API

Everything the web app does goes through an HTTP API you can call yourself, with an API
token from **Settings > Account > API tokens**:

```bash
curl -X POST -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  https://ops.example.com/api/v1/runbooks/<id>/runs
```

Every endpoint is in [docs/api.md](docs/api.md).

## Security

Runbooks run commands as the server's user, and as root on enrolled hosts: give the
Editor and Admin roles only to people you'd trust with root there. Secrets are encrypted
in the vault and masked in output, every change is in the audit log, and agents connect
out, so hosts need no open ports. The details are in [docs/security.md](docs/security.md).

Please report security problems privately, as described in [SECURITY.md](SECURITY.md),
not in a public issue.

## Development

```bash
(cd ui && npm install && npm run build)
cd server && cargo test
OPSKILLS_DATA__DIR=./data OPSKILLS_LOGS__FORMAT=pretty cargo run
```

[docs/development.md](docs/development.md) has the repository layout, release builds and
how changes reach `main`. [RELEASING.md](RELEASING.md) covers releases.

## License

OpSkills is open source under the [GNU Affero General Public License v3.0 only](LICENSE)
(`AGPL-3.0-only`). See [NOTICE](NOTICE).

**No warranty.** OpSkills is free software, distributed in the hope that it will be
useful, but WITHOUT ANY WARRANTY; without even the implied warranty of MERCHANTABILITY
or FITNESS FOR A PARTICULAR PURPOSE. It is provided "as is", and you run it at your own
risk: test runbooks before you point them at machines that matter. Sections 15 and 16
of the [license](LICENSE) have the full terms.

- Running OpSkills for your own team, changed or not, needs nothing more than the license
  already gives you. Your runbooks, scripts and API integrations are yours and aren't
  covered by it.
- If you run a **modified** version for other people over a network, you must offer them
  the source code of your version. The app's **Source code** link helps with that.
- Versions up to and including 0.10.0 were released under the Apache License 2.0 and stay
  available under it.
- The maintainers can also license OpSkills under separate commercial terms, for use
  without the AGPL's obligations. Contact [admin@megahash.net](mailto:admin@megahash.net).

## Contributing

Contributions are welcome. Before your first pull request is merged, you'll be asked to
agree to the [Contributor License Agreement](CLA.md). It lets the project keep offering
OpSkills under the AGPL and under commercial terms; you keep the copyright to your work.
