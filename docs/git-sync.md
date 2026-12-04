# Git sync

A workspace can take its runbooks from a Git repository. The
[runbook files](runbook-files.md) are changed and reviewed there, like code. OpSkills
fetches the repository, shows what its newest commit would change, and applies it when a
person says so, or by itself if you choose that. It goes one way: from Git to OpSkills.

- [Before you connect: who can run what](#before-you-connect-who-can-run-what)
- [What you need](#what-you-need)
- [Connect a repository](#connect-a-repository)
- [Sign in to the repository](#sign-in-to-the-repository)
- [What a fetch does](#what-a-fetch-does)
- [Review and apply](#review-and-apply)
- [Apply by itself](#apply-by-itself)
- [Runbooks that come from Git](#runbooks-that-come-from-git)
- [When a file is removed](#when-a-file-is-removed)
- [Fetch at once after a push](#fetch-at-once-after-a-push)
- [Disconnect](#disconnect)
- [When it doesn't work](#when-it-doesnt-work)
- [Who can do it](#who-can-do-it)
- [Settings on the server](#settings-on-the-server)
- [API](#api)
- [Upgrading to 0.30.0](#upgrading-to-0300)

## Before you connect: who can run what

**Whoever can push to the branch can run commands as root on the workspace's hosts.** A
runbook is commands, and runbooks from Git run like any others. Connecting a repository
gives everyone who can change that branch what an Editor of the workspace has.

So:

- Only a workspace's **Admins** can connect a repository.
- By default **a person applies** each commit, after seeing what it changes.
- **Protect the branch** on your Git host: require pull requests and reviews, and limit
  who can push.
- Every apply is in the [audit log](audit.md), with the commit and its author.

Secrets never go to Git. A file names vault secrets; their values stay in the vault.

## What you need

- OpSkills 0.30.0 or newer, with **Git installed on the server**. The container image has
  it. The Debian package recommends it, so `apt` installs Git along with OpSkills unless
  recommended packages are turned off; `git --version` tells you.
- A repository with [runbook files](runbook-files.md) in it, reachable from the server
  over **HTTPS or SSH**. To start one, press **Export all** on the Runbooks page and
  commit the file, or each runbook's file from its **YAML** tab.
- For a private repository, a way to sign in, kept in the [vault](vault.md): a token, or
  an SSH key.

## Connect a repository

Under **Settings > Workspace > Git**, press **Connect a repository**.

| Field | What it is |
|---|---|
| **Repository** | Its address: `https://git.acme.example/ops/runbooks.git`, or over SSH `git@git.acme.example:ops/runbooks.git` (also `ssh://git@host:2222/path`) |
| **Branch** | The branch to follow, `main` unless you say otherwise |
| **Folder** | The folder that holds the runbook files, like `runbooks`. Empty means the whole repository |
| **Sign in with** | Nothing, a token, or an SSH key ([below](#sign-in-to-the-repository)) |
| **When the repository changes** | **A person looks at the changes and applies them** (recommended), or **Apply by itself** |
| **When a file is removed** | Turn its runbook off and keep it, or delete its runbook |
| **Run the schedules the files have** | Unticked, the schedules of runbooks from Git are [held off](#schedules) in this workspace |

**Save and fetch** saves the settings and fetches at once, so you see straight away
whether the repository can be reached and what it would bring. Nothing is applied yet.

One repository, branch and folder per workspace. Several workspaces can follow the same
repository, each its own folder or branch.

## Sign in to the repository

**A repository anyone can read** needs nothing.

**A token, over HTTPS.** Make a read-only token on your Git host, add it to the vault as a
secret, and choose it in the settings. Git hosts differ in the user name they want with a
token: many take any name, which is why the field starts as `git`; some want the token's
own name. Two examples:

| Git host | Token | User name |
|---|---|---|
| GitHub | A fine-grained personal access token with read access to the repository's contents | Any, such as `git` |
| GitLab | A deploy token with `read_repository` | The deploy token's user name |

The token is given to Git through its environment. It is never on a command line, in a
log, or in an answer of the API.

**An SSH key (a deploy key).** Make a key pair without a passphrase, add the private key
to the vault, and add the public key to the repository as a read-only deploy key:

```bash
ssh-keygen -t ed25519 -N '' -C 'OpSkills' -f opskills-deploy-key
# opskills-deploy-key      goes into the vault (paste the whole file as the value)
# opskills-deploy-key.pub  goes to the Git host, as a deploy key
```

When you save, OpSkills reads the Git server's **SSH host keys** and shows their
fingerprints. From then on it accepts only those keys. Compare the fingerprints with the
ones your Git host publishes. If the server's keys change later, fetching stops with a
message that says so; when the change is real, press **Read the host keys again**.

**A Git server with a certificate from your own authority** needs that authority's
certificate file named on the server: see [Settings on the server](#settings-on-the-server).

## What a fetch does

OpSkills fetches the branch **every 5 minutes**, when you save the settings, when someone
presses **Fetch now**, and when your Git host calls it
([Fetch at once after a push](#fetch-at-once-after-a-push)).

A fetch reads the files in the folder, and its subfolders, that end in `.yaml` or `.yml`
and are [runbook files](runbook-files.md), which start with `opskills: runbook/v1`. Other
YAML in the folder is someone else's and is left alone. Then it works out what the commit
would change in the workspace, with the same check as an [import](runbook-files.md):

- A file whose slug no runbook has: a **new** runbook.
- A file whose slug a runbook has: that runbook **changes**, or stays as it is.
- A runbook that came from Git and has no file any more: it is
  [turned off or deleted](#when-a-file-is-removed).
- A file that can't be imported is a **problem**, with the reason and the line.

What OpSkills keeps of the repository is a copy without a working folder, under
`git/<workspace>` in the data folder. It is only a cache: delete it and the next fetch
makes it again. Nothing in a repository is ever run by fetching it, and a symbolic link
in it is never followed.

Limits: a runbook file can be 1 MB, all of them together 4 MB, and the folder can hold
2000 YAML files.

## Review and apply

When the repository has something the workspace doesn't, the **Runbooks** page says so:
`The repository has changes that are not applied yet: 1 new, 1 changed, 1 removed`, with
the commit and its author. Press **Review changes**.

The dialog lists every runbook the commit touches, marked **New**, **Changes** (open
**What changes** for the difference, line by line), **No change**, **Turn off** or
**Delete**, or **Problem**. Press **Apply** to make the workspace match the commit.

- **All or nothing.** While one file has a problem, nothing can be applied. Fix it in the
  repository; the next fetch looks again.
- **What you looked at is what gets applied.** If the repository moved on while the
  dialog was open, Apply says so and shows the new changes instead.
- Applying takes an **Editor**: it changes runbooks.

## Apply by itself

With **Apply by itself**, a fetch that finds changes applies them at once, as long as no
file has a problem. A push to the branch then changes what runs here with no one in
between, so choose it only for a branch that nobody can push to without a review.

Applies made this way are in the audit log as done by `system`, through `git sync`.

## Runbooks that come from Git

- They are marked **Git** on the Runbooks page, and their page says **Managed in Git**
  with the file they come from.
- They are **read-only** here: no Edit, no Delete, and an [import](runbook-files.md) by
  hand refuses to change them. The API answers `409`. Change the file in the repository.
- They run, have inbound webhooks and keep their run history like any other runbook.
  Their schedules run when the settings say so ([Schedules](#schedules)).
- **Duplicate** makes a copy that is the workspace's own.
- Runbooks made here, without a file in the repository, stay as they are: editable, and
  untouched by Git.
- A file with the slug of a runbook that already exists **takes that runbook over**: it
  becomes managed in Git, and the dialog says so before you apply.

The [slug](runbook-files.md#the-slug-how-a-file-finds-its-runbook) is what ties a file to
its runbook. Renaming a file keeps the runbook; changing the slug in a file makes a new
runbook and removes the old one's file.

### Schedules

A file's schedules run here only when the settings say **Run the schedules the files
have**. Without that, the schedules of runbooks from Git are **held off** in this
workspace, whatever their files say, at every apply and not only the first. That is for a
workspace that follows a repository but must not run anything by itself, a test server
next to production for example. The Git card says which it is.

Turning the setting on is a change like any other: the next fetch shows each runbook
whose schedules would switch on, and applying it switches them on.

## When a file is removed

A runbook that came from Git, whose file is no longer in the folder:

| Setting | What happens when the commit is applied |
|---|---|
| **Turn its runbook off, and keep it** (the default) | The runbook is switched off and becomes an ordinary runbook of the workspace: you can turn it back on, edit it or delete it here. Its runs stay |
| **Delete its runbook** | The runbook is deleted, with its inbound webhooks. Its runs stay in the history. Refused, as a problem, while another runbook still calls it |

A mistyped **Folder** does not look like "every file was removed": when the folder isn't
in the repository, the fetch fails and says so, and nothing changes.

## Fetch at once after a push

Under **Settings > Workspace > Git**, press **Make an address**. Give that address to your Git host as
a webhook for pushes, and OpSkills fetches as soon as it is called instead of waiting for
the next round:

- **GitHub:** the repository's **Settings > Webhooks > Add webhook**, the address as the
  payload URL, and just the push event.
- **GitLab:** **Settings > Webhooks**, the address as the URL, with push events.

The address is shown once. Whoever has it can make OpSkills fetch, and nothing else:
what is sent to it is ignored, and OpSkills looks at the repository itself. Calls close
together count as one. **Make a new address** replaces it; **Remove the address** ends it.

## Disconnect

**Disconnect** under **Settings > Workspace > Git** ends the sync. The runbooks stay, with their runs,
and become ordinary runbooks that are changed here. The copy of the repository is removed.

## When it doesn't work

The Git card and the Runbooks page show why the last fetch failed.

| Message | What to do |
|---|---|
| `the repository wants a sign-in, and the one given was refused or missing` | Check the token, that it can read the repository, and the user name your Git host wants with it |
| `the repository's server refused the SSH key` | Add the key's public half to the repository as a deploy key |
| `the server's SSH host key is not the one OpSkills has for it` | If the server's keys really changed, press **Read the host keys again**. If not, something stands between OpSkills and the server |
| `the repository has no branch <name>` | Check the branch in the settings |
| `the repository has no folder <name> at commit <id>` | Check the folder in the settings |
| `the server's certificate isn't one this server trusts` | Name your certificate authority's file in `git.ca_file` |
| `the address answers by pointing somewhere else` | Use the repository's final address; OpSkills doesn't follow a redirect with a sign-in in hand |
| `could not start git ... Is Git installed on the server?` | Install Git on the server (`sudo apt install git`) |
| `it took longer than 120 seconds` | Raise `git.timeout_seconds`, or point OpSkills at a smaller repository |

Only `https://` and SSH addresses are taken. Plain `http://` is refused, since it would
send the token and the runbooks unprotected.

## Who can do it

| | Viewer | Operator | Editor | Admin |
|---|---|---|---|---|
| See where runbooks come from, the commit, and whether changes wait | yes | yes | yes | yes |
| Fetch now, review the changes, apply them | | | yes | yes |
| Connect, change and disconnect the repository; the webhook address; the SSH host keys | | | | yes |

The audit log has: connected, settings changed, disconnected, the host keys read again,
the webhook address added, replaced or removed, and every apply with its commit, its
author and how many runbooks it created, updated and removed. Each runbook an apply
touches is there too, with `from Git: <file> at <commit>`.

## Settings on the server

In the [config file](configuration.md), all optional:

```toml
[git]
client = "git"                    # the Git program
timeout_seconds = 120             # how long one fetch may take
ca_file = "/etc/ssl/acme-ca.pem"  # certificate authorities to trust for https:// repositories
allow_local = false               # allow repositories on the server's own disk
```

| Setting | Environment variable | What it does |
|---|---|---|
| `git.client` | `OPSKILLS_GIT__CLIENT` | The Git program, `git` by default |
| `git.timeout_seconds` | `OPSKILLS_GIT__TIMEOUT_SECONDS` | Seconds one fetch may take, `120` by default |
| `git.ca_file` | `OPSKILLS_GIT__CA_FILE` | A file of certificate authorities for `https://` repositories, for a Git server with a certificate from your own authority. Without it, the system's authorities |
| `git.allow_local` | `OPSKILLS_GIT__ALLOW_LOCAL` | `true` allows `file://` addresses and paths on the server's own disk. Off by default, so that a workspace's Admin can't point Git at the server's files |

## API

All under `/workspaces/{slug}/git`, where `{slug}` is the workspace.

| Endpoint | Role | What it does |
|---|---|---|
| `GET /workspaces/{slug}/git` | Viewer | The settings (secrets by name), where the sync stands (`state`: the fetched commit, the applied commit, the last error, what waits), the SSH host key fingerprints, and whether there is a webhook address |
| `PUT /workspaces/{slug}/git/settings` | Admin | Connect, or change the settings, and fetch: `{"repository": "https://git.acme.example/ops/runbooks.git", "branch": "main", "folder": "runbooks", "auth": {"type": "token", "username": "git", "secret": "GIT_TOKEN"}, "automatic": false, "enable_schedules": true, "removed": "turn_off"}`. `auth` is `{"type": "none"}`, a token as shown, or `{"type": "ssh_key", "secret": "GIT_KEY"}`; `removed` is `turn_off` or `delete`; `enable_schedules` runs the schedules the files have |
| `DELETE /workspaces/{slug}/git/settings` | Admin | Disconnect |
| `POST /workspaces/{slug}/git/fetch` | Editor | Fetch now; answers like `GET` |
| `GET /workspaces/{slug}/git/changes` | Editor | What applying the fetched commit would do: `{"commit": {...}, "other_files": 1, "report": {...}}`, with the same report as an [import](runbook-files.md#import-from-a-script-or-a-pipeline), plus `removed` and the actions `turn_off` and `delete` |
| `POST /workspaces/{slug}/git/apply` | Editor | Apply the fetched commit. With `{"commit": "<id>"}`, only if that is still the fetched commit (`409` otherwise). `400` with the report when a file has a problem |
| `POST /workspaces/{slug}/git/host-keys` | Admin | Read the Git server's SSH host keys again |
| `POST`, `DELETE /workspaces/{slug}/git/hook` | Admin | Make the webhook address (its `path` is in the answer, once) or remove it |
| `POST /git/hooks/{token}` | The address is the credential | Called by the Git host: fetch that workspace's repository now. `202` |

Runbooks that come from Git have `"git": {"file": "runbooks/restart-web.yaml"}` in the
API. `PUT` and `DELETE /runbooks/{id}` answer `409` for them.

## Upgrading to 0.30.0

- Nothing changes until a workspace's Admin connects a repository.
- The container image has Git. The Debian package recommends it: an upgrade with `apt`
  doesn't add a newly recommended package, so run `sudo apt install git` before you
  connect a repository.
- **Database schema 13:** no data changes, but older versions refuse the database, since
  they would let a runbook that is managed in Git be edited. The usual backup is made
  first.
