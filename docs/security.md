# Security

How OpSkills protects the server, the vault and your hosts, and what to decide before
you open it to a network. To report a vulnerability, see [SECURITY.md](../SECURITY.md):
privately, never in a public issue.

## Before you open it to a network

Runbooks run shell commands, so treat OpSkills like any other way to get a shell on your
machines.

- **Editors and Admins can run any command**, with the server user's permissions on the
  OpSkills server and as **root** on enrolled hosts. Give those roles only to people
  you'd trust with root there.
- **Use HTTPS.** The package listens on `127.0.0.1` by default. To reach OpSkills from
  other machines, put it behind a reverse proxy with HTTPS and set
  `server.public_url = "https://..."` so the session cookie is marked `Secure`, or use
  an SSH tunnel. [HTTPS behind a reverse proxy](install.md#https-behind-a-reverse-proxy)
  has tested examples.
- **Agents talk to the server over the address you give at enrollment.** Use HTTPS
  whenever hosts are outside a trusted network: steps, output and secrets travel over
  that connection.
- **Back up the data directory**, including `master.key`: without it the vault can't be
  decrypted. See [The data directory](configuration.md#the-data-directory).

## Signing in

- Every API call needs a signed-in session (an HttpOnly, SameSite=Strict cookie) or an
  API token. With a session, every change also needs the `X-OpSkills-Request: 1` header,
  which blocks cross-site request forgery.
- Passwords are hashed with argon2id. Generated passwords (first start, new users,
  resets) must be replaced at the next sign-in. Failed sign-ins are slowed down.
- People can sign in with your identity provider over OpenID Connect (authorization code
  with PKCE; the ID token's signature, issuer, audience, expiry and nonce are checked).
  Accounts are linked by the provider's id, not by email, and identity headers from a
  proxy are never trusted. Passwords can be limited to server admins. See
  [Sign-in with your identity provider](sign-in.md).
- API tokens (`osk_...`) are shown once and stored only as a SHA-256 hash. They can
  expire, are revoked instantly, and can't manage tokens, users, members or sign-ins. A
  token acts with its owner's current roles, and runs record which token started them.
  Keep tokens in your CI's secret store.

## Who can do what

- Each user has a role in each workspace they belong to (Viewer, Operator, Editor,
  Admin), checked on every request; server admins manage accounts and workspaces. See
  [Users and roles](users.md) and [Workspaces](workspaces.md).
- Every API route has an access rule; a route without one is refused, and anything in a
  workspace you don't belong to answers 404.
- HTTP steps are requests the OpSkills server sends, to addresses the runbook's Editors
  write. A value from whoever starts a run is percent-encoded into the URL, so it can't
  change where the request goes, unless the Editor made the whole address an input.
- A workspace connected to a Git repository takes its runbooks from there, so **whoever
  can push to that branch can run commands as root on the workspace's hosts**, like an
  Editor. Only the workspace's Admins can connect one, a person applies each commit
  unless the Admin chose otherwise, and OpSkills fetches over HTTPS or SSH only, without
  running anything a repository contains. See [Git sync](git-sync.md).
- Every change is written to the audit log with who made it and how (a user, a token, a
  schedule, a webhook or an agent) and its workspace; server admins and each workspace's
  Admins read it on the **Audit log** page. Secret values never appear in it. See
  [Audit log](audit.md).

## The vault

- Secrets are encrypted with **AES-256-GCM** using the server's own 256-bit key
  (`master.key` in the data directory). Each value has a fresh random nonce and is bound
  to its name. Plaintext is never written to disk or to the log.
- Values are **write-only**: the API and the web app never show a value again. The one
  way out is a [workspace archive](workspace-archives.md#with-the-vaults-values) with
  the vault's values, encrypted with a passphrase (Argon2id, then AES-256-GCM): only a
  server admin can make one, only signed in to the web app, and each time is recorded.
  Whoever has that file and its passphrase has the workspace's secrets.
- A runbook lists the secrets it needs. Each one is an environment variable in the steps
  of that runbook's runs, and nowhere else. For steps on a host, the server sends the
  values to that host's agent with the step and they're never written to the host's disk.
- Any secret value (and each line of a multi-line one, like an SSH key) that shows up in
  a run's output is replaced with `••••••` before it's shown or stored.

See [Vault](vault.md).

## Hosts and agents

- The agent connects **out** to the server and asks for work, so hosts need no open
  ports and no inbound firewall rules.
- Each agent has its own credential, stored on the server only as a SHA-256 hash.
  Enrollment tokens work once and expire after 24 hours. Agents can only take steps for
  their own host. Removing a host revokes its credential at once.
- Hosts reached over SSH have their host keys pinned on first contact (or checked
  against keys the inventory source gives), and a changed key is refused until an Admin
  accepts it. See [Hosts over SSH](ssh.md).
- Plugins come from a signed catalog; OpSkills checks the signature and each download.
  [Runbook templates](templates.md) come from the same catalog, checked the same way;
  a template is text until someone saves it as a runbook and starts it.
  A plugin's step that reaches hosts does it through OpSkills, with a token that covers
  its run's hosts and ends with the step; it never gets an SSH key or an agent's
  credential. See [Plugins](plugins.md).

## The web app

- Its pages can't be framed by other sites and load nothing from elsewhere
  (`X-Frame-Options`, a `Content-Security-Policy`).
- API answers are marked `no-store`, so browsers and proxies don't keep them.

## No warranty

OpSkills comes without any warranty; see [License](../README.md#license). Test runbooks
before you point them at machines that matter.
