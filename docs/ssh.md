# Hosts over SSH

Runbooks reach hosts through the [OpSkills agent](hosts.md) by default: it connects out
to the server, so hosts need no open ports and no keys to hand out. For machines where
you can't install the agent, OpSkills can connect over SSH instead, with the OpenSSH
client on the server.

SSH hosts come from an [inventory source](inventory.md) with **SSH settings**. Its hosts
that no agent enrolled are reached over SSH; everything else about them (tags,
attributes, tag rules, filters, rollouts, retries, copy steps, calls) works as with the
agent.

## Set it up

1. Put the private key (or password) in the [vault](vault.md), like `ssh/OPS_KEY`. The
   workspace's own secrets and shared secrets (`shared/...`) both work.
2. On the target hosts, allow that key for the user (`~/.ssh/authorized_keys`). To run
   steps as root, give the user passwordless sudo, or connect as root.
3. **Hosts > Inventory sources**, add or edit a source, and turn on **Reach its hosts
   over SSH**:

   | Setting | Default | |
   |---|---|---|
   | User | `root` | The user to sign in as |
   | Port | `22` | |
   | Sign in with | Key | A private key or a password, from the vault |
   | Run steps as root with sudo | on | Runs `sudo -n`, so it needs passwordless sudo; not used when the user is root |

4. Select the key icon next to a host and **Test connection**. The first connection pins
   the host's keys (see below).

The address is the host's `ssh.address`, else its `hostname`, else its `name`. A host
whose address SSH couldn't take (spaces, or starting with a dash) stays listed.

A host in the source can set its own address, user and port, and give its host keys:

```json
{"hosts": [
  {"name": "web-1", "hostname": "web-1.internal", "tags": ["web"],
   "ssh": {"address": "10.0.0.5", "user": "deploy", "port": 2222, "host_keys": ["ssh-ed25519 AAAAC3Nza..."]}}
]}
```

`ssh.address` lets the hostname stay the name an agent would report (for matching),
while SSH connects to an IP address. The [EC2 plugin](plugins.md) sets it from its
**Connect to** setting.

**Credentials only come from the source's settings, never from the hosts it lists.**
The hosts of a URL or program source are whatever that URL or program returns; if they
could name a vault secret, whoever controls it could have OpenSSH send a password to a
host of their choosing. A host's `ssh` object may only have `address`, `user`, `port`
and `host_keys`; anything else is refused.

## Through a jump host

Some hosts answer only to another host: a bastion at the edge of a private network. A
source's SSH settings can name that host, and OpSkills connects to it first and through
it to the source's hosts. In the source's settings, turn on **Through a jump host**:

| Setting | Default | |
|---|---|---|
| Jump host | | Its hostname or IP address, as the OpSkills server reaches it |
| Port | `22` | |
| User | `root` | The user to sign in as on the jump host |
| Private key from the vault | | A secret with the key the jump host accepts, like `ssh/BASTION_KEY` |
| Its host keys | | Optional: public keys or fingerprints (`SHA256:...`), one per line. Given, the first connection must match one |

```json
"ssh": {"user": "ops", "secret": "ssh/OPS_KEY",
        "jump": {"host": "bastion.example.com", "user": "hop", "secret": "ssh/BASTION_KEY"}}
```

- **The jump host only passes the connection on.** Nothing runs on it and no step is
  sent to it. The hosts' own key or password goes to the hosts, inside a connection the
  jump host can't read, so it never reaches the jump host. Its user needs no shell
  rights beyond signing in; on the jump host, `AllowTcpForwarding` must not be `no`.
- **It has a credential of its own:** a private key, not a password. Use a different key
  from the hosts' where you can.
- **Its host key is pinned** on first contact, like any host's, and checked against the
  keys the settings give, if any. When it changes, nothing goes through it, and the
  step says the jump host's key changed (not the host's behind it). Once you know why,
  open the source, and under **Through a jump host** select **Forget it**: the next
  connection pins the key it presents then. Naming another jump host in the settings
  forgets the pin by itself.
- **The hosts behind it keep everything above and below:** their own pinned keys, the
  test button, accepting a changed key. `ssh-keyscan` can't go through a jump host, so
  on first contact OpSkills makes a connection through it that stops after the key
  exchange: it takes the host's key and offers no way to sign in, so no credential
  reaches a host whose key isn't trusted yet. Such a host gets one key pinned (the one
  it would use), where a host reached directly gets one for each kind it has.
- One jump host for a source, and one hop. Hosts behind different jump hosts go in
  different sources.

OpSkills makes the jump connection itself, with the same strict options as every other
(no config file, no agent, nothing forwarded but that one connection), not with
OpenSSH's `-J`, which would use none of them.

## Host keys

OpSkills never connects to a host whose key it doesn't trust:

- **First contact:** OpSkills fetches the keys the host presents (`ssh-keyscan`) and
  pins them. If the source gives `host_keys` for the host (public keys, or fingerprints
  like `SHA256:...`), at least one must match first; otherwise nothing is sent to the
  host and the step fails saying so.
- **Every connection** requires a pinned key (`StrictHostKeyChecking=yes`, with the pins
  filed under the host's id, so changing its address or port doesn't lose them).
- **A changed key** stops steps on that host with "its SSH host key is no longer the one
  pinned for it", and nothing is sent to it. The Hosts page shows **Key changed**, and
  the audit log records it once.
- **Accepting a new key:** select the key icon, then **Check host keys**. It lists the
  keys the host presents now. Compare them with the host's own fingerprints (on the
  host: `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`), then select **Accept and pin
  these keys**. Only keys the host presents at that moment can be pinned, and the audit
  log records who accepted which.

A host's pins are dropped when its source stops listing it, or the source is removed.

## How a step runs

- OpSkills runs the OpenSSH client on the server, ignoring any SSH config files, with
  agent and port forwarding off, a 15 second connection timeout and keepalives.
- On the host, the user's shell runs `/bin/sh -s` (with sudo: `sudo -n -H /bin/sh -s`) and
  reads the step from standard input: its environment as quoted values, then the
  command. **Secrets, inputs and copied file content are never on a command line**, on
  the server or the host.
- Each run gets a work folder, `$HOME/.opskills/work/<run id>` (`/root/...` with sudo),
  removed after the host's last step.
- Steps see `PATH`, `HOME` (the work folder), `LANG`, the `OPSKILLS_...` variables, inputs
  and the runbook's secrets, on top of what the SSH session sets.
- Output streams live. **Cancel** and **timeouts** stop the step and everything it
  started (its own process group, where `setsid` exists) within a few seconds.
- The key or password is written to a file only OpSkills can read for the length of the
  step, and hidden in output.

## Requirements

- **The OpSkills server** needs the OpenSSH client (`ssh` and `ssh-keyscan`). The Docker
  image includes it; for the `.deb`, install `openssh-client` (recommended by the
  package).
- **The host** needs an SSH server and a POSIX `/bin/sh` (Linux and most Unix systems).
- Options in the server's config file:

  ```toml
  [ssh]
  client = "ssh"                # the SSH client
  keyscan = "ssh-keyscan"       # fetches host keys
  connect_timeout_seconds = 15
  ```

  Or, in Docker, the environment variables `OPSKILLS_SSH__CLIENT`,
  `OPSKILLS_SSH__KEYSCAN` and `OPSKILLS_SSH__CONNECT_TIMEOUT_SECONDS`.

## Good to know

- An inventory source decides where runs go: tag and filter targets include its hosts.
  Only add sources you trust, as runbooks send their secrets to the hosts they run on.
- Prefer the agent where you can: it needs no open ports on hosts and no keys on the
  server. A host that later enrolls with the agent (same hostname) is reached through
  the agent and stops using SSH.
- Hosts only another host can reach go [through a jump host](#through-a-jump-host).

## Troubleshooting

| Message | What to check |
|---|---|
| `Permission denied (publickey)` | The key in the vault matches an `authorized_keys` entry for that user |
| `sudo: a password is required` | Give the user passwordless sudo, or connect as root |
| `Connection refused`, `timed out` | The address and port, and that the OpSkills server can reach them |
| `could not get its SSH host keys` | The same: the host must answer on its SSH port |
| `no longer the one pinned for it` | The host's keys changed; see [Host keys](#host-keys) |
| `don't match the ones its inventory source gives` | The source's `host_keys` for the host are out of date, or something else answered |
| `Could not start ssh` | Install the OpenSSH client on the OpSkills server |
| `the SSH host key of the jump host ... is not the one pinned for it` | The jump host's keys changed; see [Through a jump host](#through-a-jump-host) |
| `the jump host ... refused the sign-in` | The key in the jump host's secret matches an `authorized_keys` entry for its user there |
| `the jump host ... could not connect to ...` | The host's address and port as the jump host sees them, and that the jump host allows forwarding (`AllowTcpForwarding`) |

## API

For a workspace's Admins:

| Request | What it does |
|---|---|
| `POST /hosts/{id}/ssh/test` | Connect and run a harmless command; pins the keys on first contact. Answers `ok`, `output`, `error`, `pinned_now` |
| `GET /hosts/{id}/ssh/keys` | `pinned` fingerprints, and the keys the host `presented` now |
| `POST /hosts/{id}/ssh/accept` | `{"fingerprints": [...]}`: pin those of the keys the host presents now |

| `DELETE /inventory/sources/{id}/ssh/jump-keys` | Forget the host keys pinned for the source's jump host; `409` when it has none |

A source's `ssh` setting: `{"user": "ops", "port": 22, "auth": "key", "secret": "ssh/OPS_KEY", "sudo": true}`
(`auth` is `key` or `password`). With a jump host it also has
`"jump": {"host": "bastion.example.com", "port": 22, "user": "hop", "secret": "ssh/BASTION_KEY", "host_keys": ["SHA256:..."]}`
(`port`, `user` and `host_keys` can be left out), and the source's `state` has
`jump_keys`: the `pinned` fingerprints, `pinned_at` and `pinned_by`.

In `GET /hosts`, SSH hosts have `"reach": "ssh"` and an `ssh` object: `address`, `port`,
`user`, `auth`, `sudo`, `jump` (the jump host as `user@host`, when there is one),
`fingerprints` (pinned), `pinned_at`, `pinned_by`, `key_changed_at`, `last_ok` and
`last_error`. `online` means the last connection worked.
Runbooks can target SSH hosts by id, and runs record each host's `ssh` settings (never
the credential). Audit actions: `host.ssh_key_pin`, `host.ssh_key_changed`,
`host.ssh_key_accept`, and for a jump host `inventory_source.jump_key_pin` and
`inventory_source.jump_key_forget`.
