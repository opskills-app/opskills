//! Hosts over SSH, with a fake `ssh` and `ssh-keyscan` that check host keys and
//! credentials the way OpenSSH does, then run the remote shell here.

use base64::Engine;

use super::*;

/// A test SSH world: the folder the fake programs read hosts from, and the server.
struct Ssh {
    dir: std::path::PathBuf,
    s: TestServer,
    c: String,
}

const KEY_TEXT: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nfake-key-material-0123456789\n-----END OPENSSH PRIVATE KEY-----";

/// A well-formed ed25519 public key, different for each `n`.
fn host_key(n: u8) -> String {
    let mut blob = vec![0, 0, 0, 11];
    blob.extend(b"ssh-ed25519");
    blob.extend([0, 0, 0, 32]);
    blob.extend([n; 32]);
    format!("ssh-ed25519 {}", base64::engine::general_purpose::STANDARD.encode(blob))
}

fn fp(key: &str) -> String {
    crate::model::fingerprint(key).unwrap()
}

fn script(path: &std::path::Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

impl Ssh {
    async fn new() -> Ssh {
        let dir = std::env::temp_dir().join(format!("opskills-ssh-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.display().to_string();
        script(
            &dir.join("ssh"),
            &format!(
                r#"#!/bin/sh
F='{f}'
printf '%s\n' "$*" >> "$F/args.log"
known=""; alias=""; key=""; port=""; user=""; proxy=""; strict="yes"; auth=""; forward=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) case "$2" in UserKnownHostsFile=*) known="${{2#UserKnownHostsFile=}}";; HostKeyAlias=*) alias="${{2#HostKeyAlias=}}";; ProxyCommand=*) proxy="${{2#ProxyCommand=}}";; StrictHostKeyChecking=*) strict="${{2#StrictHostKeyChecking=}}";; PreferredAuthentications=*) auth="${{2#PreferredAuthentications=}}";; esac; shift 2;;
    -W) forward="$2"; shift 2;;
    -i) key="$2"; shift 2;;
    -p) port="$2"; shift 2;;
    -l) user="$2"; shift 2;;
    -F) shift 2;;
    --) shift; break;;
    *) shift;;
  esac
done
host="$1"; shift
remote="$*"
# A host behind a jump host answers only through it; SSH fills in %h and %p itself.
if [ -f "$F/$host.behind" ]; then
  [ -n "$proxy" ] || {{ echo "ssh: connect to host $host port $port: Operation timed out" >&2; exit 255; }}
  proxy=$(printf '%s' "$proxy" | sed -e "s/%h/$host/g" -e "s/%p/$port/g" -e 's/%%/%/g')
  /bin/sh -c "$proxy" </dev/null || exit 255
  grep -q -- "-- $(cat "$F/$host.behind")\$" "$F/args.log" || {{ echo "not through its jump host" >&2; exit 255; }}
fi
[ -f "$F/$host.down" ] && {{ echo "ssh: connect to host $host port $port: Connection refused" >&2; exit 255; }}
if [ "$strict" = accept-new ] && ! grep -q "^$alias " "$known"; then
  echo "$alias $(cat "$F/$host.hostkey")" >> "$known"
fi
if ! grep -qxF "$alias $(cat "$F/$host.hostkey")" "$known"; then
  echo "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@" >&2
  echo "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @" >&2
  echo "Host key for $alias has changed and you have requested strict checking." >&2
  echo "Host key verification failed." >&2
  exit 255
fi
[ "$auth" = none ] && {{ echo "$user@$host: Permission denied (publickey,password)." >&2; exit 255; }}
if [ -n "$forward" ]; then
  # A jump host only passes the connection on, after its own sign-in.
  cmp -s "$key" "$F/$host.authorized" || {{ echo "$user@$host: Permission denied (publickey)." >&2; exit 255; }}
  to="${{forward#[}}"; to="${{to%%]*}}"
  [ -f "$F/$to.down" ] && {{ echo "channel 0: open failed: connect failed: Connection refused" >&2; echo "stdio forwarding failed" >&2; exit 255; }}
  exit 0
fi
if [ -n "$key" ]; then
  cmp -s "$key" "$F/$host.authorized" || {{ echo "$user@$host: Permission denied (publickey)." >&2; exit 255; }}
else
  [ "$("$SSH_ASKPASS" "$user@$host's password: ")" = "$(cat "$F/$host.password")" ] || {{ echo "$user@$host: Permission denied (password)." >&2; exit 255; }}
fi
echo "$user" > "$F/$host.user"
case "$remote" in
  "exec sudo -n -H /bin/sh "*) remote="exec /bin/sh ${{remote#exec sudo -n -H /bin/sh }}"; echo yes > "$F/$host.sudo";;
esac
mkdir -p "$F/home-$host"
cd "$F/home-$host" && HOME="$F/home-$host" exec /bin/sh -c "$remote"
"#
            ),
        );
        script(
            &dir.join("ssh-keyscan"),
            &format!(
                r##"#!/bin/sh
F='{f}'
while [ $# -gt 0 ]; do case "$1" in -T|-p) shift 2;; --) shift; break;; *) break;; esac; done
[ -f "$F/$1.behind" ] && {{ echo "$1: Connection timed out" >&2; exit 1; }}
[ -f "$F/$1.down" ] && {{ echo "$1: Connection refused" >&2; exit 1; }}
echo "# $1:22 SSH-2.0-OpenSSH_9.6"
echo "$1 $(cat "$F/$1.hostkey")"
"##
            ),
        );
        script(&dir.join("askpass"), "#!/bin/sh\nprintf '%s\\n' \"$OPSKILLS_SSH_PASSWORD\"\n");
        let d = dir.clone();
        let s = server_with(move |cfg| {
            cfg.ssh.client = d.join("ssh").display().to_string();
            cfg.ssh.keyscan = d.join("ssh-keyscan").display().to_string();
            cfg.ssh.askpass = d.join("askpass").display().to_string();
        });
        let c = sign_in(&s).await;
        Ssh { dir, s, c }
    }

    /// A host the fake SSH answers for, presenting `key`.
    fn host(&self, name: &str, key: &str) {
        std::fs::write(self.dir.join(format!("{name}.hostkey")), key).unwrap();
        std::fs::write(self.dir.join(format!("{name}.authorized")), format!("{KEY_TEXT}\n")).unwrap();
    }

    async fn source(&self, ssh: Value, hosts: Value) -> Value {
        let r = call(&self.s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Fleet", "type": "static", "ssh": ssh, "hosts": hosts})), Some(&self.c), true).await;
        assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
        r.json()
    }

    async fn host_view(&self, name: &str) -> Value {
        let list = call(&self.s.app, "GET", "/api/v1/hosts", None, Some(&self.c), false).await.json();
        list.as_array().unwrap().iter().find(|h| h["name"] == name).cloned().unwrap_or_else(|| panic!("no host {name}: {list}"))
    }

    async fn run(&self, steps: Value) -> (Value, Vec<String>) {
        let rb = create(&self.s, &self.c, json!({"name": format!("rb-{}", uuid::Uuid::now_v7()), "targets": {"hosts": [], "tags": ["ssh"], "filter": ""}, "rollout": {"mode": "sequential", "on_host_failure": "continue"}, "steps": steps})).await;
        let run = start(&self.s, &self.c, &rb).await;
        let done = wait_finished(&self.s, &self.c, &run).await;
        (done, log_lines(&self.s, &self.c, &run).await)
    }

    fn args_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("args.log")).unwrap_or_default()
    }

    async fn audit_actions(&self) -> Vec<String> {
        let a = call(&self.s.app, "GET", "/api/v1/audit?action=host.ssh", None, Some(&self.c), false).await.json();
        a["events"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap().to_string()).collect()
    }
}

impl Drop for Ssh {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test]
async fn runbooks_run_on_hosts_over_ssh_and_pin_their_keys() {
    let t = Ssh::new().await;
    t.host("web-9.internal", &host_key(1));
    assert_eq!(add_secret(&t.s, &t.c, "ssh/OPS_KEY", KEY_TEXT).await.status, StatusCode::CREATED);
    assert_eq!(add_secret(&t.s, &t.c, "DB_PASSWORD", "hunter2-db-secret").await.status, StatusCode::CREATED);
    t.source(json!({"user": "ops", "secret": "ssh/OPS_KEY"}), json!([{"name": "web-9", "hostname": "web-9.internal", "tags": ["ssh"], "attributes": {"env": "prod"}}])).await;
    let h = t.host_view("web-9").await;
    assert_eq!((h["reach"].as_str(), h["ssh"]["user"].as_str(), h["ssh"]["sudo"].as_bool()), (Some("ssh"), Some("ops"), Some(true)), "{h}");
    assert_eq!(h["ssh"]["fingerprints"], json!([]));

    let out = t.dir.join("out.txt").display().to_string();
    let rb = create(&t.s, &t.c, json!({"name": "Deploy", "secrets": ["DB_PASSWORD"], "targets": {"hosts": [], "tags": ["ssh"], "filter": ""}, "steps": [
        {"name": "env", "run": "echo env={{ host.attr.env }} pw=$DB_PASSWORD step=$OPSKILLS_STEP; pwd"},
        {"name": "copy", "copy": {"to": out, "secret": "DB_PASSWORD", "mode": "0600"}},
        {"name": "fail", "run": "echo bye >&2; exit 7", "continue_on_error": true},
    ]})).await;
    let run = start(&t.s, &t.c, &rb).await;
    let done = wait_finished(&t.s, &t.c, &run).await;
    let lines = log_lines(&t.s, &t.c, &run).await;
    assert_eq!(done["status"], "succeeded", "{lines:?}");
    let all = lines.join("\n");
    assert!(all.contains("env=prod pw=•••••• step=1"), "{all}");
    assert!(all.contains(&format!("Pinned web-9's SSH host key on first contact: {}.", fp(&host_key(1)))), "{all}");
    assert!(all.contains(&format!("/home-web-9.internal/.opskills/work/{run}")), "the step runs in the user's work folder: {all}");
    assert!(all.contains("bye"), "stderr after the step starts is the step's: {all}");
    assert_eq!(done["steps"][2]["exit_code"], 7);
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "hunter2-db-secret");
    assert!(!t.dir.join(format!("home-web-9.internal/.opskills/work/{run}")).exists(), "the work folder goes after the last step");
    assert_eq!(std::fs::read_to_string(t.dir.join("web-9.internal.sudo")).unwrap().trim(), "yes");
    // Nothing secret is on a command line.
    let args = t.args_log();
    assert!(args.contains("-l ops") && args.contains("-- web-9.internal exec sudo -n -H /bin/sh -s"), "{args}");
    assert!(!args.contains("fake-key-material") && !args.contains("hunter2"), "{args}");
    assert_eq!(done["hosts"][0]["ssh"]["address"], "web-9.internal");

    let h = t.host_view("web-9").await;
    assert_eq!(h["ssh"]["fingerprints"], json!([fp(&host_key(1))]));
    assert_eq!((h["online"].as_bool(), h["ssh"]["pinned_by"].as_str()), (Some(true), Some("first connection")));
    assert_eq!(t.audit_actions().await, ["host.ssh_key_pin"]);

    // Runbooks can name it like an enrolled host.
    let id = h["id"].as_str().unwrap();
    let named = create(&t.s, &t.c, json!({"name": "Named", "targets": {"hosts": [id], "tags": [], "filter": ""}, "steps": [{"name": "a", "run": "true"}]})).await;
    let run = start(&t.s, &t.c, &named).await;
    assert_eq!(wait_finished(&t.s, &t.c, &run).await["status"], "succeeded");
}

#[tokio::test]
async fn a_changed_host_key_is_refused_until_an_admin_accepts_it() {
    let t = Ssh::new().await;
    t.host("db-9", &host_key(1));
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    t.source(json!({"user": "root", "secret": "OPS_KEY"}), json!([{"name": "db-9", "tags": ["ssh"]}])).await;
    assert_eq!(t.run(json!([{"name": "a", "run": "true"}])).await.0["status"], "succeeded");
    assert!(!t.dir.join("db-9.sudo").exists(), "root needs no sudo");

    // The host now presents another key: nothing runs, retries don't help, it's audited once.
    t.host("db-9", &host_key(2));
    for _ in 0..2 {
        let (done, lines) = t.run(json!([{"name": "a", "run": "touch should-not-run", "retries": 2}])).await;
        assert_eq!(done["status"], "failed");
        assert_eq!(done["steps"][0]["attempts"], 1);
        assert!(lines.join("\n").contains("no longer the one pinned for it"), "{lines:?}");
    }
    assert!(!t.dir.join("home-db-9/.opskills").exists() || std::fs::read_dir(t.dir.join("home-db-9/.opskills/work")).map(|d| d.count()).unwrap_or(0) == 0);
    let h = t.host_view("db-9").await;
    assert!(h["ssh"]["key_changed_at"].is_u64() && h["online"] == false, "{h}");
    assert_eq!(t.audit_actions().await, ["host.ssh_key_changed", "host.ssh_key_pin"]);

    let id = h["id"].as_str().unwrap().to_string();
    let keys = call(&t.s.app, "GET", &format!("/api/v1/hosts/{id}/ssh/keys"), None, Some(&t.c), false).await.json();
    assert_eq!(keys["pinned"], json!([fp(&host_key(1))]));
    assert_eq!(keys["presented"][0]["fingerprint"], fp(&host_key(2)));
    let path = format!("/api/v1/hosts/{id}/ssh/accept");
    let accept = |f: String| call(&t.s.app, "POST", &path, Some(json!({"fingerprints": [f]})), Some(&t.c), true);
    assert_eq!(accept(fp(&host_key(1))).await.status, StatusCode::CONFLICT, "only a key it presents now");
    let r = accept(fp(&host_key(2))).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(t.run(json!([{"name": "a", "run": "true"}])).await.0["status"], "succeeded");
    let h = t.host_view("db-9").await;
    assert_eq!((h["ssh"]["fingerprints"].clone(), h["ssh"]["pinned_by"].as_str(), h["ssh"]["key_changed_at"].clone()), (json!([fp(&host_key(2))]), Some("admin"), Value::Null));
    assert_eq!(t.audit_actions().await[0], "host.ssh_key_accept");
}

#[tokio::test]
async fn keys_a_source_gives_are_checked_before_anything_connects() {
    let t = Ssh::new().await;
    t.host("app-1", &host_key(2));
    t.host("app-2", &host_key(3));
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    t.source(
        json!({"secret": "OPS_KEY"}),
        json!([
            {"name": "app-1", "tags": ["ssh"], "ssh": {"host_keys": [fp(&host_key(1))]}},
            {"name": "app-2", "tags": ["ssh"], "ssh": {"host_keys": [host_key(3)], "port": 2222, "user": "deploy"}},
        ]),
    )
    .await;
    let (done, lines) = t.run(json!([{"name": "a", "run": "echo ran-on-$(cat /dev/null)host"}])).await;
    assert_eq!(done["status"], "failed");
    let all = lines.join("\n");
    assert!(all.contains("don't match the ones its inventory source gives"), "{all}");
    let args = t.args_log();
    assert!(!args.contains("app-1") && args.contains("-p 2222 -l deploy -- app-2"), "app-1 is never connected to: {args}");
    assert_eq!(t.host_view("app-1").await["ssh"]["fingerprints"], json!([]));
    assert_eq!(t.host_view("app-2").await["ssh"]["pinned_by"], "inventory source");
}

#[tokio::test]
async fn password_hosts_connection_failures_and_the_test_button() {
    let t = Ssh::new().await;
    t.host("pw-1", &host_key(4));
    std::fs::write(t.dir.join("pw-1.password"), "s3cret-pass-word").unwrap();
    add_secret(&t.s, &t.c, "ssh/PW", "s3cret-pass-word").await;
    t.source(json!({"user": "admin", "auth": "password", "secret": "ssh/PW", "sudo": false}), json!([{"name": "pw-1", "tags": ["ssh"]}])).await;
    let id = t.host_view("pw-1").await["id"].as_str().unwrap().to_string();

    let r = call(&t.s.app, "POST", &format!("/api/v1/hosts/{id}/ssh/test"), None, Some(&t.c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["ok"], true, "{}", r.body);
    assert!(r.json()["output"][0].as_str().unwrap().starts_with("Connected as"), "{}", r.body);
    assert_eq!(r.json()["pinned_now"], json!([fp(&host_key(4))]));
    assert!(!t.dir.join("pw-1.sudo").exists());
    assert!(!t.args_log().contains("s3cret"));

    let (done, _) = t.run(json!([{"name": "a", "run": "echo pass=s3cret-pass-word"}])).await;
    assert_eq!(done["status"], "succeeded");

    // A wrong password and a host that's down are failures with SSH's reason.
    std::fs::write(t.dir.join("pw-1.password"), "changed").unwrap();
    let (done, lines) = t.run(json!([{"name": "a", "run": "true"}])).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.join("\n").contains("Permission denied (password)"), "{lines:?}");
    assert!(t.host_view("pw-1").await["ssh"]["last_error"].as_str().unwrap().contains("Permission denied"));
    std::fs::write(t.dir.join("pw-1.down"), "").unwrap();
    let r = call(&t.s.app, "POST", &format!("/api/v1/hosts/{id}/ssh/test"), None, Some(&t.c), true).await.json();
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("Connection refused"), "{r}");
}

#[tokio::test]
async fn output_is_masked_and_a_cancel_stops_the_remote_step() {
    let t = Ssh::new().await;
    t.host("slow-1", &host_key(5));
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    t.source(json!({"secret": "OPS_KEY"}), json!([{"name": "slow-1", "tags": ["ssh"]}])).await;
    let pid = t.dir.join("slow.pid").display().to_string();
    let rb = create(&t.s, &t.c, json!({"name": "Slow", "targets": {"hosts": [], "tags": ["ssh"], "filter": ""}, "steps": [
        {"name": "a", "run": format!("echo $$ > {pid}; echo started; exec sleep 30")},
    ]})).await;
    let run = start(&t.s, &t.c, &rb).await;
    // Wait for the remote step itself (stored output lines are written in batches).
    let begun = Instant::now();
    while std::fs::read_to_string(&pid).map(|p| p.trim().is_empty()).unwrap_or(true) {
        assert!(begun.elapsed() < Duration::from_secs(10), "the step never started");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    call(&t.s.app, "POST", &format!("/api/v1/runs/{run}/cancel"), None, Some(&t.c), true).await;
    let done = wait_finished(&t.s, &t.c, &run).await;
    assert_eq!(done["status"], "cancelled");
    let remote: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    let gone = Instant::now();
    // SAFETY: signal 0 only checks that the process exists.
    while unsafe { libc::kill(remote, 0) } == 0 {
        assert!(gone.elapsed() < Duration::from_secs(10), "the remote step kept running");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The key never shows in output, even if a step prints it.
    let (_, lines) = t.run(json!([{"name": "a", "run": format!("echo '{}'", KEY_TEXT.replace('\n', " "))}])).await;
    assert!(!lines.join("\n").contains("fake-key-material"), "{lines:?}");
}

const JUMP_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\njump-key-material-9876543210\n-----END OPENSSH PRIVATE KEY-----";

impl Ssh {
    /// A jump host, and `host` behind it: reachable only through it.
    fn behind(&self, host: &str, jump: &str, jump_key: &str) {
        self.host(jump, jump_key);
        std::fs::write(self.dir.join(format!("{jump}.authorized")), format!("{JUMP_KEY}\n")).unwrap();
        std::fs::write(self.dir.join(format!("{host}.behind")), jump).unwrap();
    }

    async fn source_view(&self, id: &str) -> Value {
        call(&self.s.app, "GET", &format!("/api/v1/inventory/sources/{id}"), None, Some(&self.c), false).await.json()
    }

    async fn source_audit(&self) -> Vec<String> {
        let a = call(&self.s.app, "GET", "/api/v1/audit?action=inventory_source.jump", None, Some(&self.c), false).await.json();
        a["events"].as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap().to_string()).collect()
    }
}

#[tokio::test]
async fn hosts_behind_a_jump_host_are_reached_through_it() {
    let t = Ssh::new().await;
    t.host("db-1.internal", &host_key(8));
    t.behind("db-1.internal", "bastion", &host_key(7));
    add_secret(&t.s, &t.c, "ssh/OPS_KEY", KEY_TEXT).await;
    add_secret(&t.s, &t.c, "ssh/BASTION_KEY", JUMP_KEY).await;
    let jump = json!({"host": "bastion", "port": 2200, "user": "hop", "secret": "ssh/BASTION_KEY"});
    let src = t.source(json!({"user": "ops", "secret": "ssh/OPS_KEY", "jump": jump}), json!([{"name": "db-1", "hostname": "db-1.internal", "tags": ["ssh"]}])).await;
    let source_id = src["id"].as_str().unwrap().to_string();
    assert_eq!(src["ssh"]["jump"], json!({"host": "bastion", "port": 2200, "user": "hop", "secret": "ssh/BASTION_KEY"}));
    assert_eq!(src["state"]["jump_keys"]["pinned"], json!([]), "nothing is pinned before a connection: {src}");
    let h = t.host_view("db-1").await;
    assert_eq!((h["reach"].as_str(), h["ssh"]["jump"].as_str()), (Some("ssh"), Some("hop@bastion:2200")), "{h}");
    let id = h["id"].as_str().unwrap().to_string();

    // A run: the jump host's key and the host's are pinned on first contact, the host's
    // through the jump host and before any credential is offered to it.
    let (done, lines) = t.run(json!([{"name": "a", "run": "echo reached-$(basename $PWD | cut -c1-0)it; echo key=$(cat /dev/null)"}])).await;
    let all = lines.join("\n");
    assert_eq!(done["status"], "succeeded", "{all}");
    assert!(all.contains("reached-it") && all.contains(&format!("Pinned db-1's SSH host key on first contact: {}.", fp(&host_key(8)))), "{all}");
    assert_eq!(done["hosts"][0]["ssh"]["jump"]["address"], "bastion");
    let args = t.args_log();
    let lines_of = |what: &str| args.lines().filter(|l| l.contains(what)).map(str::to_string).collect::<Vec<_>>();
    let first = lines_of("StrictHostKeyChecking=accept-new");
    assert_eq!(first.len(), 1, "one connection fetches the key: {args}");
    assert!(first[0].contains("PreferredAuthentications=none") && !first[0].contains(" -i ") && first[0].ends_with("-- db-1.internal true"), "it offers no credential: {}", first[0]);
    let through = lines_of("-W [db-1.internal]:22");
    assert!(through.len() >= 2 && through.iter().all(|l| l.contains("StrictHostKeyChecking=yes") && l.contains("HostKeyAlias=opskills-jump-") && l.contains("-p 2200 -l hop -- bastion")), "{through:?}");
    assert!(args.lines().any(|l| l.contains("ProxyCommand=") && l.contains("-l ops -- db-1.internal exec sudo -n -H /bin/sh -s")), "{args}");
    assert!(!args.contains("key-material"), "no key is on a command line: {args}");
    let view = t.source_view(&source_id).await;
    assert_eq!((view["state"]["jump_keys"]["pinned"].clone(), view["state"]["jump_keys"]["pinned_by"].as_str()), (json!([fp(&host_key(7))]), Some("first connection")), "{view}");
    assert_eq!(t.source_audit().await, ["inventory_source.jump_key_pin"]);
    assert_eq!(t.host_view("db-1").await["ssh"]["fingerprints"], json!([fp(&host_key(8))]));

    // The test button and the keys a host presents go through the jump host too.
    let r = call(&t.s.app, "POST", &format!("/api/v1/hosts/{id}/ssh/test"), None, Some(&t.c), true).await.json();
    assert_eq!(r["ok"], true, "{r}");
    let keys = call(&t.s.app, "GET", &format!("/api/v1/hosts/{id}/ssh/keys"), None, Some(&t.c), false).await.json();
    assert_eq!((keys["pinned"].clone(), keys["presented"][0]["fingerprint"].clone(), keys["presented"][0]["pinned"].clone()), (json!([fp(&host_key(8))]), json!(fp(&host_key(8))), json!(true)), "{keys}");

    // The jump host presents another key: nothing goes through it, and the host behind
    // it isn't the one blamed.
    t.host("bastion", &host_key(9));
    std::fs::write(t.dir.join("bastion.authorized"), format!("{JUMP_KEY}\n")).unwrap();
    let (done, lines) = t.run(json!([{"name": "a", "run": "touch should-not-run", "retries": 1}])).await;
    let all = lines.join("\n");
    assert_eq!(done["status"], "failed", "{all}");
    assert!(all.contains("the SSH host key of the jump host hop@bastion:2200 is not the one pinned for it, so nothing was sent through it") && all.contains("the inventory source Fleet"), "{all}");
    let h = t.host_view("db-1").await;
    assert_eq!((h["ssh"]["key_changed_at"].clone(), h["ssh"]["fingerprints"].clone()), (Value::Null, json!([fp(&host_key(8))])), "the host keeps its pin: {h}");
    assert!(t.audit_actions().await.iter().all(|a| a != "host.ssh_key_changed"));
    // An Admin who knows why forgets the pinned key; the next connection pins the new one.
    let forget = format!("/api/v1/inventory/sources/{source_id}/ssh/jump-keys");
    assert_eq!(call(&t.s.app, "DELETE", &forget, None, Some(&t.c), true).await.status, StatusCode::NO_CONTENT);
    assert_eq!(t.source_view(&source_id).await["state"]["jump_keys"]["pinned"], json!([]));
    assert_eq!(t.run(json!([{"name": "a", "run": "true"}])).await.0["status"], "succeeded");
    assert_eq!(t.source_view(&source_id).await["state"]["jump_keys"]["pinned"], json!([fp(&host_key(9))]));
    assert_eq!(t.source_audit().await, ["inventory_source.jump_key_pin", "inventory_source.jump_key_forget", "inventory_source.jump_key_pin"]);

    // The jump host refuses its key, and the jump host can't reach the host: each says so.
    std::fs::write(t.dir.join("bastion.authorized"), "another key\n").unwrap();
    let (done, lines) = t.run(json!([{"name": "a", "run": "true"}])).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.join("\n").contains("the jump host hop@bastion:2200 refused the sign-in. Check the key in the secret ssh/BASTION_KEY and the user"), "{lines:?}");
    std::fs::write(t.dir.join("bastion.authorized"), format!("{JUMP_KEY}\n")).unwrap();
    std::fs::write(t.dir.join("db-1.internal.down"), "").unwrap();
    let (done, lines) = t.run(json!([{"name": "a", "run": "true"}])).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.join("\n").contains("the jump host hop@bastion:2200 could not connect to db-1.internal port 22"), "{lines:?}");
    std::fs::remove_file(t.dir.join("db-1.internal.down")).unwrap();

    // Another jump host in the settings: the keys pinned for the first aren't its keys.
    t.behind("db-1.internal", "bastion-2", &host_key(6));
    let body = json!({"name": "Fleet", "type": "static", "ssh": {"user": "ops", "secret": "ssh/OPS_KEY", "jump": {"host": "bastion-2", "user": "hop", "secret": "ssh/BASTION_KEY", "host_keys": [fp(&host_key(6))]}}, "hosts": [{"name": "db-1", "hostname": "db-1.internal", "tags": ["ssh"]}]});
    let r = call(&t.s.app, "PUT", &format!("/api/v1/inventory/sources/{source_id}"), Some(body.clone()), Some(&t.c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["state"]["jump_keys"]["pinned"], json!([]), "{}", r.body);
    assert_eq!(t.run(json!([{"name": "a", "run": "true"}])).await.0["status"], "succeeded");
    let view = t.source_view(&source_id).await;
    assert_eq!((view["state"]["jump_keys"]["pinned"].clone(), view["state"]["jump_keys"]["pinned_by"].as_str()), (json!([fp(&host_key(6))]), Some("inventory source")), "{view}");
    // Without a jump host there is nothing to forget, and nothing pinned is kept.
    let mut direct = body.clone();
    direct["ssh"].as_object_mut().unwrap().remove("jump");
    let r = call(&t.s.app, "PUT", &format!("/api/v1/inventory/sources/{source_id}"), Some(direct), Some(&t.c), true).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(r.json()["state"].get("jump_keys").is_none(), "{}", r.body);
    assert_eq!(call(&t.s.app, "DELETE", &forget, None, Some(&t.c), true).await.status, StatusCode::CONFLICT);
    assert!(t.s.state.store.ssh_host(&crate::model::jump_id(&source_id)).unwrap().keys.is_empty());
}

#[tokio::test]
async fn a_jump_host_whose_keys_the_source_gives_must_present_one_of_them() {
    let t = Ssh::new().await;
    t.host("app-1", &host_key(2));
    t.behind("app-1", "bastion", &host_key(7));
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    add_secret(&t.s, &t.c, "BASTION_KEY", JUMP_KEY).await;
    let src = t.source(json!({"secret": "OPS_KEY", "jump": {"host": "bastion", "secret": "BASTION_KEY", "host_keys": [fp(&host_key(1))]}}), json!([{"name": "app-1", "tags": ["ssh"]}])).await;
    let (done, lines) = t.run(json!([{"name": "a", "run": "true"}])).await;
    assert_eq!(done["status"], "failed");
    assert!(lines.join("\n").contains("the SSH host keys of the jump host root@bastion") && lines.join("\n").contains("don't match the ones its inventory source gives, so nothing was sent through it"), "{lines:?}");
    assert_eq!(t.args_log(), "", "nothing connects: not to the jump host, not through it");
    assert_eq!(t.source_view(src["id"].as_str().unwrap()).await["state"]["jump_keys"]["pinned"], json!([]));
    // A plugin's call through the bridge takes the same way: see the bridge test for a
    // host reached directly.
}

#[tokio::test]
async fn a_host_over_ssh_gets_a_runs_file_in_its_work_folder() {
    let t = Ssh::new().await;
    t.host("app-1", &host_key(3));
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    t.source(json!({"user": "ops", "secret": "OPS_KEY"}), json!([{"name": "app-1", "tags": ["ssh"]}])).await;
    let rb = create(&t.s, &t.c, json!({"name": "Install", "targets": {"hosts": [], "tags": ["ssh"], "filter": ""}, "inputs": [{"name": "pkg", "type": "file", "required": true}], "steps": [
        {"name": "Read", "run": "cat {{ inputs.pkg }}; echo \"at=$OPSKILLS_INPUT_PKG\"; echo here=$PWD"},
        {"name": "Fail", "run": "exit 3"},
    ]})).await;
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/runbooks/{rb}/files?name=shop%202.8.1.tgz"))
        .header(header::COOKIE, &t.c)
        .header("x-opskills-request", "1")
        .body(Body::from(b"package bytes\n".to_vec()))
        .unwrap();
    let res = t.s.app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);
    let up: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let r = start_with(&t.s, &t.c, &rb, json!({"inputs": {"pkg": up["id"]}})).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let run = r.json()["id"].as_str().unwrap().to_string();
    let done = wait_finished(&t.s, &t.c, &run).await;
    let lines = log_lines(&t.s, &t.c, &run).await;
    assert_eq!(done["status"], "failed", "{lines:?}");
    // The file is in the folder the steps run in, as the user they run as.
    let work = format!("{}/home-app-1/.opskills/work/{run}", t.dir.display());
    assert!(lines.iter().any(|l| l == "package bytes"), "{lines:?}");
    assert!(lines.iter().any(|l| l == &format!("at={work}/.opskills-files/pkg/shop_2.8.1.tgz")), "{lines:?}");
    assert!(lines.iter().any(|l| l == &format!("here={work}")), "{lines:?}");
    assert!(lines.iter().any(|l| l == "Put the run's file in the work folder: shop 2.8.1.tgz (14 bytes)."), "{lines:?}");
    // The bytes went on standard input, never on a command line; and the folder is gone.
    assert!(!t.args_log().contains("package bytes"));
    assert!(!std::path::Path::new(&work).exists(), "the work folder goes with the run");
    assert!(std::fs::read_dir(t.s.dir.join("uploads")).map(|d| d.count()).unwrap_or(0) == 0);
}

#[tokio::test]
async fn ssh_settings_are_checked() {
    let t = Ssh::new().await;
    assert_eq!(add_secret(&t.s, &t.c, "THERE", KEY_TEXT).await.status, StatusCode::CREATED);
    for (ssh, hosts, expect) in [
        (json!({"secret": "MISSING"}), json!([]), "no secret named MISSING"),
        (json!({"secret": "X", "user": "-oProxyCommand=sh"}), json!([]), "is not an SSH user name"),
        (json!({"secret": "X", "auth": "certificate"}), json!([]), "unknown variant"),
        (json!({"secret": "X", "jump": "bastion"}), json!([]), "expected struct SshJump"),
        (json!({"secret": "X", "jump": {"host": "bastion"}}), json!([]), "missing field `secret`"),
        (json!({"secret": "X", "jump": {"host": "-oProxyCommand=sh", "secret": "X"}}), json!([]), "is not a hostname or IP address SSH can connect to"),
        (json!({"secret": "X", "jump": {"host": "bastion", "user": "a b", "secret": "X"}}), json!([]), "Jump host: "),
        (json!({"secret": "THERE", "jump": {"host": "bastion", "secret": "MISSING"}}), json!([]), "no secret named MISSING"),
        (json!({"secret": "X", "jump": {"host": "bastion", "secret": "X", "password": "x"}}), json!([]), "unknown field"),
        (json!({"secret": "X", "jump": {"host": "bastion", "secret": "X", "host_keys": ["nope"]}}), json!([]), "Jump host: "),
        (json!({"secret": "X", "jump": {"host": "bastion", "port": 0, "secret": "X"}}), json!([]), "The jump host's SSH port"),
        (json!({"secret": "X"}), json!([{"name": "a", "ssh": {"host_keys": ["not a key"]}}]), "is not a public key"),
        (json!({"secret": "X"}), json!([{"name": "a", "ssh": {"password": "x"}}]), "unknown field"),
    ] {
        add_secret(&t.s, &t.c, "X", "x").await;
        let r = call(&t.s.app, "POST", "/api/v1/inventory/sources", Some(json!({"name": "Bad", "type": "static", "ssh": ssh, "hosts": hosts})), Some(&t.c), true).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{ssh}: {}", r.body);
        assert!(r.body.contains(expect), "{expect}: {}", r.body);
    }
    // A host whose name can't be an SSH address stays listed.
    add_secret(&t.s, &t.c, "OPS_KEY", KEY_TEXT).await;
    t.source(json!({"secret": "OPS_KEY"}), json!([{"name": "-oProxyCommand=sh"}])).await;
    assert_eq!(t.host_view("-oProxyCommand=sh").await["reach"], "listed");
}

#[tokio::test]
async fn a_plugins_step_calls_hosts_over_ssh_through_the_bridge() {
    use super::bridge::{b64, exec, held, install, text};
    let t = Ssh::new().await;
    t.host("web-9.internal", &host_key(1));
    assert_eq!(add_secret(&t.s, &t.c, "ssh/OPS_KEY", KEY_TEXT).await.status, StatusCode::CREATED);
    install(&t.s, &t.c).await;
    t.source(json!({"user": "ops", "secret": "ssh/OPS_KEY"}), json!([{"name": "web-9", "hostname": "web-9.internal", "tags": ["ssh"]}])).await;
    let rb = create(&t.s, &t.c, json!({"name": "Holds", "targets": {"hosts": [], "tags": ["ssh"], "filter": ""}, "steps": [{"name": "Hold", "plugin": {"name": "reach", "step": "hold"}}]})).await;
    let run = start(&t.s, &t.c, &rb).await;
    let (home, token) = held(&t.s, &format!("{run}.0")).await;

    // The command runs on the host as the SSH user's sudo allows, with the call's input,
    // and its bytes and exit code come back. The key never reached the step.
    let r = exec(&t.s.app, &token, json!({"host": "web-9", "command": "cat; pwd; echo warn >&2; exit 5", "stdin": b64(b"in\n")})).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let answer = r.json();
    assert_eq!((answer["exit_code"].as_i64(), text(&answer["stderr"]).as_str()), (Some(5), "warn\n"), "{answer}");
    assert!(text(&answer["stdout"]).starts_with("in\n") && text(&answer["stdout"]).trim_end().ends_with("home-web-9.internal"), "{answer}");
    let args = t.args_log();
    assert!(args.contains("exec sudo -n -H /bin/sh -c 'cat; pwd; echo warn >&2; exit 5'") && args.contains("StrictHostKeyChecking=yes"), "{args}");
    assert!(!args.contains("fake-key-material"), "{args}");
    assert!(std::fs::read_to_string(home.join("doc.json")).unwrap().contains("\"kind\":\"ssh\"") && !std::fs::read_to_string(home.join("doc.json")).unwrap().contains("OPS_KEY"));
    assert_eq!(t.host_view("web-9").await["ssh"]["fingerprints"], json!([fp(&host_key(1))]));

    // A host whose key changed gets nothing, and the change is recorded once.
    t.host("web-9.internal", &host_key(2));
    for _ in 0..2 {
        let r = exec(&t.s.app, &token, json!({"host": "web-9", "command": "true"})).await;
        assert!(r.status == StatusCode::BAD_GATEWAY && r.body.contains("web-9: its SSH host key is no longer the one pinned for it"), "{}", r.body);
    }
    assert_eq!(t.audit_actions().await.iter().filter(|a| *a == "host.ssh_key_changed").count(), 1);
    // A host that is down says so.
    t.host("web-9.internal", &host_key(1));
    std::fs::write(t.dir.join("web-9.internal.down"), "").unwrap();
    let r = exec(&t.s.app, &token, json!({"host": "web-9", "command": "true"})).await;
    assert!(r.status == StatusCode::BAD_GATEWAY && r.body.contains("could not be reached over SSH") && r.body.contains("Connection refused"), "{}", r.body);
    std::fs::write(home.join("done"), "").unwrap();
    wait_finished(&t.s, &t.c, &run).await;
}
