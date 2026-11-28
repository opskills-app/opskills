# Plugins

Plugins add to OpSkills without a new OpSkills release. Each one is a small program that
runs on the OpSkills server. Today they are **inventory sources**: the first official
plugin, **Amazon EC2**, lists your EC2 instances as hosts.

Official plugins live in their own repository,
[opskills-app/plugins](https://github.com/opskills-app/plugins), under the Apache-2.0
license, and are released on their own schedule.

## Install a plugin

**Settings > Plugins** (server admins) lists what's installed and the official plugins
you can add.

1. Select **Install** next to a plugin. OpSkills downloads the build for its platform
   (Linux amd64 or arm64), checks it, and installs it.
2. Workspace Admins can now add an inventory source of that type: **Hosts > Inventory
   sources > Add source > Plugin**. The form shows the plugin's own settings; secret
   settings are vault secrets.

When a newer version that runs on your OpSkills is out, the plugin shows **Update to**.
Sources use the new version from their next refresh. **Remove** works once no source
uses the plugin.

Installed plugins live in the data folder (`<data dir>/plugins`), so they stay through
upgrades of OpSkills and of its Docker image.

## How OpSkills trusts a plugin

A plugin runs on your server with the settings and secrets its sources give it, so
OpSkills only installs what it can check:

- **A signed catalog.** The official catalog lists every plugin version with its download
  and SHA-256. It is signed with the catalog key (Ed25519), whose public half is built
  into OpSkills; a catalog that isn't signed with it is refused.
- **Checked downloads.** A download must match the catalog's SHA-256 before anything is
  unpacked.
- **Safe unpacking.** Only regular files and folders, nothing outside the plugin's
  folder, no links, size limits.
- **Provenance.** Every release file also has a GitHub build attestation, for checking
  by hand: `gh attestation verify <file> --repo opskills-app/plugins`.
- **Who.** Only server admins install, update, upload or remove plugins, and each change
  is in the [audit log](audit.md) (`plugin.install`, `plugin.update`, `plugin.remove`).

## Servers without internet access

- **Upload.** Download the plugin's `.tar.gz` for your platform from its release, then
  **Settings > Plugins > Upload**. A file the official catalog lists (OpSkills checks its
  SHA-256 against the catalog, if it can reach it) installs as **Official**.
- **A folder.** Unpack plugins into a folder, one subfolder each, and set it as
  `plugins.dir` in the config. Those show as **Folder**: OpSkills uses them but doesn't
  update or remove them.
- **A mirror.** Host the catalog and its files yourself and set `plugins.catalog_url`.
  Keep the official signature (`catalog.json.sig`), or sign your own and set
  `plugins.catalog_key`.

## Your own plugins

A plugin is a folder with a manifest, `opskills-plugin.toml`, and an executable that
prints a hosts document. The
[plugin format](https://github.com/opskills-app/plugins#how-plugins-work) describes
both, and [opskills-app/plugin-template](https://github.com/opskills-app/plugin-template)
is a starter in shell and Python.

Package it as a `.tar.gz` with the manifest at the top and upload it. OpSkills marks it
**Custom** and asks you to confirm, since it isn't in the signed catalog: install it
only if you trust where it came from.

A plugin runs like a program source: an empty environment except `PATH`, `HOME`, `LANG`,
`TMPDIR`, the server variables its manifest's `env` allows (the EC2 plugin allows
`AWS_*`, for the server's own AWS identity), `OPSKILLS_WORKSPACE`, `OPSKILLS_SOURCE` and
one `OPSKILLS_CONFIG_<KEY>` per setting; 60 seconds and 4 MB of output. Secret values
are hidden in its errors.

## Configuration

| Setting | Environment variable | Default |
|---|---|---|
| `plugins.catalog_url` | `OPSKILLS_PLUGINS__CATALOG_URL` | `https://github.com/opskills-app/plugins/releases/download/catalog/catalog.json` |
| `plugins.catalog_key` | `OPSKILLS_PLUGINS__CATALOG_KEY` | the official catalog's public key |
| `plugins.dir` | `OPSKILLS_PLUGINS__DIR` | not set |

The signature is read from the catalog URL plus `.sig`. Installing needs HTTPS access to
GitHub (or your mirror); running plugins doesn't.

## API

Server admins:

| Request | What it does |
|---|---|
| `GET /plugins?refresh=` | Installed plugins (`origin`, `used_by`, `update`), the catalog (or `catalog_error`), and this server's `platform` |
| `POST /plugins/install` | `{"name": "ec2"}`, or with `"version"`: install or update from the catalog |
| `POST /plugins/upload?custom=` | The `.tar.gz` as the request body; `custom=true` to install one the catalog doesn't list |
| `DELETE /plugins/{name}` | Remove a plugin no source uses |

A workspace's Admins: `GET /plugins/available`, the installed plugins with their
settings, for building a source. A plugin source's body:

```json
{"name": "AWS prod", "type": "plugin", "plugin": "ec2",
 "settings": {"REGIONS": "us-east-1,eu-west-1", "ACCESS_KEY_ID": "aws/ACCESS_KEY_ID", "SECRET_ACCESS_KEY": "aws/SECRET_ACCESS_KEY"}}
```
