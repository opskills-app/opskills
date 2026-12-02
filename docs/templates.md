# Runbook templates

A template is a runbook for an everyday job, ready to change: check disk space, rotate a
file, restart a service, see when a certificate expires, copy files to S3. You pick one,
look at what it does, and it opens in the editor as a runbook of your own.

- [Start from a template](#start-from-a-template)
- [What a template is](#what-a-template-is)
- [What the templates need on a host](#what-the-templates-need-on-a-host)
- [Where they come from](#where-they-come-from)
- [Without internet access](#without-internet-access)
- [Write your own](#write-your-own)
- [API](#api)

## Start from a template

Editors and Admins open **Runbooks > Templates**. The templates are in groups (Files,
Linux hosts, Network, Certificates, Java keystores, Amazon S3, Puppet, Ansible, Docker,
Kubernetes with kubectl, and more as they are released); the search looks through names,
descriptions, tags and step names.

1. Select a template. It shows what it asks for when a run starts, and every step with
   its command, so you know what it would do before you use it.
2. Press **Use this template**. The editor opens with a copy of it.
3. Choose where it runs under **Run on**, change what you like, and press
   **Create runbook**.

Nothing is saved until you create it. From then on it is an ordinary runbook: it has its
own name and slug, you can change every step, and it doesn't follow the template when
a newer version of the templates comes out. Use the same template twice and you have two
runbooks.

The same place is reached from the empty Runbooks page (**Browse templates**), from
**More templates** on the new-runbook page, and from the command palette.

## What a template is

A [runbook file](runbook-files.md), and nothing more: inputs, steps, and the options a
step can have. A template never names hosts, schedules, notifications, vault secrets or
other runbooks, because those belong to your workspace. So:

- **It runs on the OpSkills server until you choose hosts.** Most templates are meant for
  your hosts: choose them before you save.
- **Templates that delete start as a dry run.** Their **Dry run** input is on unless
  whoever starts the run turns it off.
- **A password is asked for when the run starts** (an input of type secret: masked, and
  not stored). For a runbook that runs on a schedule, put the password in the
  [vault](vault.md) instead, tick it under **Secrets**, and use it in the step in place
  of the input.

## What the templates need on a host

Templates are shell commands, written for `/bin/sh` on Linux and tried on Debian, Rocky
Linux, openSUSE and Alpine. Some need a program on the host; a template says so in its
description, and its first step fails with a plain sentence when the program isn't
there.

| Group | Needs |
|---|---|
| Files, Linux hosts, Network | The usual tools. Services need systemd; packages need root and one of apt, dnf, yum, zypper or apk; a script from a URL needs curl or wget |
| Certificates | `openssl` |
| Java keystores | `keytool`, which comes with Java; the expiry check needs `openssl` too |
| Amazon S3 | The `aws` program (the AWS CLI), with the host's own credentials |
| Puppet | `puppet` |
| Ansible | `ansible-playbook` on the host. To run Ansible from one place for many hosts, use the [Ansible plugin](plugins.md) instead |

Steps run with a home folder of their own (the run's work folder) and a bare
environment. The S3 templates therefore look for the AWS settings in the real home
folder of the user the steps run as. To use keys from the vault instead, add
`AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` there and tick them under **Secrets**.

## Where they come from

The templates live in the [plugins repository](https://github.com/opskills-app/plugins/tree/main/templates)
and are released together, as one archive with a version. OpSkills finds them the way it
finds [plugins](plugins.md#how-opskills-trusts-a-plugin):

- **The signed catalog** names the archive of each version and its SHA-256. A catalog
  that isn't signed with the catalog key is refused.
- **A checked download.** The archive must match the catalog's SHA-256.
- **Read, never unpacked.** The archive is read in memory within fixed limits. Each
  template goes through the same reader as an imported runbook file; one that this
  version of OpSkills can't read is left out.
- **Nothing runs by itself.** A template is text until someone saves it as a runbook and
  starts it. Read a step before you run it, like any command you didn't write.

OpSkills takes the newest version of the templates that it can read, and keeps it in
memory; **Look for newer ones** at the foot of the page asks the catalog again. When the
catalog can't be reached, the templates fetched earlier stay, with a note saying so.

The settings are the plugin catalog's: `plugins.catalog_url` and `plugins.catalog_key`
([Configuration](configuration.md)). A mirror of the catalog serves its templates too.

## Without internet access

A server that can't reach the catalog shows no templates. They are plain files:

1. On a machine with access, download the `.yaml` files you want from the
   [templates folder](https://github.com/opskills-app/plugins/tree/main/templates), or
   the whole `opskills-templates-<version>.tar.gz` from the repository's releases, and
   unpack it.
2. In OpSkills, open **Runbooks > Import** and select the files. See
   [Runbooks as files](runbook-files.md).

An import finds a runbook again by its slug, so importing the same file twice updates
the first runbook. Change the `slug:` line to make a second one.

## Write your own

Any runbook can serve as a template for your team: download its file from its **YAML**
tab (or every runbook with **Export all**), keep the file in a repository, and import it
where it is needed. [Git sync](git-sync.md) does that for a whole workspace.

To add a template for everyone, open a pull request in the plugins repository. Its
README says what a template may hold and how each one is tried on real hosts.

## API

For Editors, in a workspace (`?workspace=<slug>`, the default workspace when left out).

| Request | What it does |
|---|---|
| `GET /api/v1/runbook-templates` | The templates: `version`, `notes` (where the release notes are), `categories`, and `templates`, each with its `id`, `category`, `name`, `description`, `tags`, `inputs` and `steps`. `problem` says why they are old or missing when the catalog couldn't be read. `?refresh=true` asks the catalog again |
| `GET /api/v1/runbook-templates/{id}` | One template: `runbook`, as a runbook of this workspace would be and as `POST /runbooks` takes it, and `file`, its runbook file |

```bash
curl -sS -H "Authorization: Bearer $OPSKILLS_TOKEN" \
  https://ops.example.com/api/v1/runbook-templates/disk-space | jq .runbook > runbook.json
curl -X POST -H "Authorization: Bearer $OPSKILLS_TOKEN" -H 'Content-Type: application/json' \
  -d @runbook.json https://ops.example.com/api/v1/runbooks
```
