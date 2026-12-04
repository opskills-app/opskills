import { Fragment, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Check, FileArchive, KeyRound, Layers, Link2Off, LogIn, Mail, Pencil, Plus, RotateCcw, Search, Send, ShieldAlert, ShieldCheck, Trash2, UserPlus, X } from "lucide-react";
import { CopyButton } from "../components/CopyButton";
import { api, ROLES, SHARED_PREFIX, useData, type ApiToken, type EmailSettings, type OidcSettings, type Role, type S3Settings, type SignInSettings, type User, type Workspace } from "../api";
import { ROLE_DESCRIPTIONS, ROLE_LABELS, useCan, useIsServerAdmin, useMe, useSession, useWorkspace } from "../session";
import { MIN_PASSWORD } from "./ChangePassword";
import { PluginsCard } from "./Plugins";
import { size, timeAgo } from "../format";
import { describeRetention, RetentionForm } from "../components/Retention";
import { GitCard } from "../components/GitSync";
import { ConnectionsCard } from "../components/Connections";
import { PauseCard } from "../components/Pause";
import { ArchiveCard, ArchiveImportDialog } from "../components/WorkspaceArchive";
import { Avatar, Button, Card, CardHeader, CardLinkContext, cx, ErrorNote, Modal, PageHeader, useWide } from "../components/ui";
import { resolveSettings, SETTINGS_GROUPS, SETTINGS_SECTIONS, settingsGroup, settingsMatch, settingsPath, settingsSection, type SettingsGroupId, type SettingsSection } from "../settingsIndex";

const field = "h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent";

/** "in 3 days", "today", "expired". */
function expiresText(ms: number | null) {
  if (ms === null) return "Never";
  const days = Math.ceil((ms - Date.now()) / 86_400_000);
  if (days <= 0) return "Expired";
  return days === 1 ? "Tomorrow" : `In ${days} days`;
}

function NewTokenDialog({ onClose, onCreated }: { onClose: () => void; onCreated: () => void }) {
  const [name, setName] = useState("");
  const [days, setDays] = useState("90");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<{ token: ApiToken; value: string } | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setCreated(await api.createToken(name, days === "never" ? null : Number(days)));
      onCreated();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  if (created) {
    const example = `curl -H "Authorization: Bearer ${created.value}" ${window.location.origin}/api/v1/runbooks`;
    return (
      <Modal title={`Token "${created.token.name}" created`} onClose={onClose} wide footer={<Button variant="primary" onClick={onClose}>Done</Button>}>
        <p className="text-sm text-muted">Copy it now. For your safety it is shown only this once; if you lose it, revoke it and create another.</p>
        <div className="mt-4 flex items-center gap-2">
          <code className="scroll-thin min-w-0 flex-1 overflow-x-auto rounded-xl bg-surface-2 px-4 py-3 font-mono text-xs whitespace-nowrap">{created.value}</code>
          <CopyButton text={created.value} />
        </div>
        <p className="mt-5 text-sm font-medium">Use it</p>
        <p className="mt-1 text-xs text-muted">
          Send it as a Bearer token, with <span className="font-mono">?workspace=</span> for a workspace other than Default. It can do what your role allows in each workspace, except manage tokens, sign-ins, users and members, and runs it starts show its name. If your roles change, so does what it can do.
        </p>
        <div className="mt-2 flex items-start gap-2">
          <pre className="scroll-thin min-w-0 flex-1 overflow-x-auto rounded-xl bg-term px-4 py-3 font-mono text-xs text-term-ink">{example}</pre>
          <CopyButton text={example} />
        </div>
      </Modal>
    );
  }

  return (
    <Modal
      title="New API token"
      onClose={onClose}
      footer={
        <>
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="new-token" disabled={busy}>
            <KeyRound className="size-3.5" /> {busy ? "Creating..." : "Create token"}
          </Button>
        </>
      }
    >
      <form id="new-token" onSubmit={submit} className="space-y-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        <div>
          <label className="text-sm font-medium" htmlFor="token-name">
            Name
          </label>
          <input id="token-name" required maxLength={60} value={name} onChange={(e) => setName(e.target.value)} placeholder="CI deploy" className={`mt-2 ${field}`} />
          <p className="mt-1.5 text-xs text-muted">What uses it, so you know what breaks if you revoke it.</p>
        </div>
        <div>
          <label className="text-sm font-medium" htmlFor="token-expiry">
            Expires
          </label>
          <select id="token-expiry" value={days} onChange={(e) => setDays(e.target.value)} className={`mt-2 ${field}`}>
            <option value="30">In 30 days</option>
            <option value="90">In 90 days</option>
            <option value="365">In a year</option>
            <option value="never">Never</option>
          </select>
        </div>
      </form>
    </Modal>
  );
}

/** Tokens for scripts, CI and other systems to call the API. */
function ApiTokensCard() {
  const tokens = useData(() => api.tokens(), []);
  const [creating, setCreating] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function revoke(t: ApiToken) {
    if (!window.confirm(`Revoke "${t.name}"? Anything using it stops working right away.`)) return;
    setError(null);
    try {
      await api.revokeToken(t.id);
      tokens.reload();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }

  const list = tokens.data ?? [];
  return (
    <Card className="mb-4">
      <CardHeader
        title="API tokens"
        hint="For scripts, CI and other systems that call the OpSkills API"
        action={
          <Button size="sm" variant="primary" onClick={() => setCreating(true)}>
            <Plus className="size-3.5" /> New token
          </Button>
        }
      />
      {(error || tokens.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? tokens.error}</ErrorNote>
        </div>
      )}
      {list.length === 0 ? (
        <p className="px-6 pb-6 text-sm text-muted sm:px-8">No tokens yet. Create one to call the API without signing in.</p>
      ) : (
        <div className="scroll-thin overflow-x-auto">
          <table className="w-full min-w-[560px] text-sm">
            <thead>
              <tr className="border-y border-line bg-surface-2 text-left text-xs text-muted">
                <th className="px-6 py-3 font-medium sm:px-8">Name</th>
                <th className="px-3 py-3 font-medium">Created</th>
                <th className="px-3 py-3 font-medium">Expires</th>
                <th className="px-3 py-3 font-medium">Last used</th>
                <th className="px-6 py-3 sm:px-8" />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {list.map((t) => (
                <tr key={t.id}>
                  <td className="px-6 py-3 font-medium sm:px-8">
                    <span className="flex items-center gap-2">
                      <KeyRound className="size-3.5 text-muted" /> {t.name}
                    </span>
                  </td>
                  <td className="px-3 py-3 text-muted">{timeAgo(t.created_at)}</td>
                  <td className={`px-3 py-3 ${t.expires_at !== null && t.expires_at <= Date.now() ? "text-rose-600 dark:text-rose-400" : "text-muted"}`}>{expiresText(t.expires_at)}</td>
                  <td className="px-3 py-3 text-muted">{t.last_used_at ? timeAgo(t.last_used_at) : "Never"}</td>
                  <td className="px-6 py-3 text-right sm:px-8">
                    <button type="button" onClick={() => revoke(t)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600" aria-label={`Revoke ${t.name}`}>
                      <Trash2 className="size-3.5" /> Revoke
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
      {creating && <NewTokenDialog onClose={() => setCreating(false)} onCreated={() => tokens.reload()} />}
    </Card>
  );
}

const blankOidc: OidcSettings = {
  enabled: true,
  label: "",
  issuer: "",
  client_id: "",
  client_secret: "",
  link_by_email: true,
  create_accounts: false,
  allowed_domains: [],
  trust_unverified_email: false,
};

/** One OIDC provider, set up by server admins after the first sign-in. */
function SignInCard() {
  const current = useData(() => api.signInSettings(), []);
  const shared = useData(() => api.sharedSecrets(), []);
  const [form, setForm] = useState<SignInSettings | null>(null);
  const [domains, setDomains] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [test, setTest] = useState<{ busy?: boolean; ok?: string; error?: string }>({});

  const value: SignInSettings = form ?? current.data?.settings ?? { oidc: null, passwords_for_server_admins_only: false };
  const oidc = value.oidc ?? blankOidc;
  const set = (patch: Partial<SignInSettings>) => {
    setSaved(false);
    setForm({ ...value, ...patch });
  };
  const setOidc = (patch: Partial<OidcSettings>) => set({ oidc: { ...oidc, ...patch } });
  const secrets = (shared.data ?? []).map((s) => SHARED_PREFIX + s.name);
  const domainText = domains ?? oidc.allowed_domains.join(", ");
  const redirect = current.data?.redirect_url;

  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const allowed = domainText.split(/[\s,]+/).filter(Boolean);
      const body: SignInSettings = { ...value, oidc: value.oidc || oidc.issuer ? { ...oidc, allowed_domains: allowed } : null };
      await api.saveSignInSettings(body);
      setForm(null);
      setDomains(null);
      current.reload();
      setSaved(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function runTest() {
    setTest({ busy: true });
    try {
      const r = await api.testSignInProvider(oidc.issuer);
      setTest({ ok: `Found ${r.issuer}: sign-in page ${r.authorization_endpoint}, ${r.keys} signing key${r.keys === 1 ? "" : "s"}.` });
    } catch (err) {
      setTest({ error: err instanceof Error ? err.message : String(err) });
    }
  }

  const box = (checked: boolean, onChange: (v: boolean) => void, title: string, hint: string) => (
    <label className="flex gap-3 rounded-xl border border-line p-3 text-sm">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} className="mt-0.5 accent-[var(--accent)]" />
      <span>
        <span className="font-medium">{title}</span>
        <span className="block text-xs text-muted">{hint}</span>
      </span>
    </label>
  );

  return (
    <Card className="mb-4">
      <CardHeader title="Sign-in" hint="Let people sign in with your identity provider (OpenID Connect), like Okta, Entra ID or Google" />
      <form onSubmit={save} className="space-y-4 px-6 pb-6 sm:px-8">
        {(error || current.error) && <ErrorNote>{error ?? current.error}</ErrorNote>}
        {!current.data?.public_url && current.data && (
          <ErrorNote>Set the server's public URL first (server.public_url in the config, or OPSKILLS_SERVER__PUBLIC_URL): the provider sends people back to it.</ErrorNote>
        )}
        <div className="rounded-xl bg-surface-2 p-3 text-xs text-muted">
          At your provider, create a web app (OpenID Connect, authorization code) with this redirect URL:{" "}
          <span className="inline-flex max-w-full flex-wrap items-center gap-1 font-mono break-all text-ink-2">
            <span className="min-w-0">{redirect ?? "(set the public URL first)"}</span> {redirect && <CopyButton text={redirect} />}
          </span>
          . Then put its client secret in the vault under Vault &gt; Shared (it doesn't need to be shared with any workspace).
        </div>
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <label className="text-xs font-medium text-muted">
            Button label
            <input value={oidc.label} onChange={(e) => setOidc({ label: e.target.value })} placeholder="Okta" className={`mt-1.5 ${field} text-ink`} />
          </label>
          <label className="text-xs font-medium text-muted">
            Issuer URL
            <span className="mt-1.5 flex gap-2">
              <input value={oidc.issuer} onChange={(e) => setOidc({ issuer: e.target.value })} placeholder="https://example.okta.com" spellCheck={false} className={`${field} font-mono text-ink`} />
              <Button type="button" size="sm" onClick={runTest} disabled={!oidc.issuer.trim() || test.busy} className="h-11 shrink-0">
                {test.busy ? "Checking..." : "Check"}
              </Button>
            </span>
          </label>
          <label className="text-xs font-medium text-muted">
            Client ID
            <input value={oidc.client_id} onChange={(e) => setOidc({ client_id: e.target.value })} spellCheck={false} className={`mt-1.5 ${field} font-mono text-ink`} />
          </label>
          <label className="text-xs font-medium text-muted">
            Client secret, a shared secret
            <select value={oidc.client_secret} onChange={(e) => setOidc({ client_secret: e.target.value })} className={`mt-1.5 ${field} text-ink`}>
              <option value="">{secrets.length ? "Pick a shared secret" : "No shared secrets yet"}</option>
              {secrets.map((s) => (
                <option key={s} value={s}>
                  {s}
                </option>
              ))}
            </select>
          </label>
        </div>
        {test.ok && <p className="text-xs text-emerald-600 dark:text-emerald-400">{test.ok}</p>}
        {test.error && <ErrorNote>{test.error}</ErrorNote>}
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          {box(oidc.enabled, (v) => setOidc({ enabled: v }), "On", "Shows the sign-in button. Off keeps these settings without the button.")}
          {box(oidc.link_by_email, (v) => setOidc({ link_by_email: v }), "Link accounts by email", "A first sign-in links to the user whose email (Settings > Users and sign-in > Users) the provider has verified.")}
          {box(oidc.create_accounts, (v) => setOidc({ create_accounts: v }), "Create accounts on first sign-in", "For the email domains below. New accounts are in no workspace until a workspace Admin adds them.")}
          {box(oidc.trust_unverified_email, (v) => setOidc({ trust_unverified_email: v }), "Trust emails the provider doesn't mark verified", "Only for providers that never send email_verified, like Entra ID.")}
        </div>
        <label className="block text-xs font-medium text-muted">
          Email domains for new accounts
          <input value={domainText} onChange={(e) => setDomains(e.target.value)} placeholder="example.com, example.org" spellCheck={false} className={`mt-1.5 ${field} text-ink`} />
          <span className="mt-1.5 block font-normal">With Google, people must also be in one of these Google Workspace domains.</span>
        </label>
        {box(
          value.passwords_for_server_admins_only,
          (v) => set({ passwords_for_server_admins_only: v }),
          "Passwords only for server admins",
          "Everyone else signs in with the provider. Server admins keep their password, so they can get in if the provider is down.",
        )}
        <div className="flex items-center gap-3">
          <Button variant="primary" type="submit" disabled={busy || !oidc.label.trim() || !oidc.issuer.trim() || !oidc.client_id.trim() || !oidc.client_secret}>
            <LogIn className="size-3.5" /> {busy ? "Saving..." : "Save"}
          </Button>
          {saved && <span className="text-sm text-emerald-600 dark:text-emerald-400">Saved.</span>}
        </div>
      </form>
    </Card>
  );
}

const blankEmail: EmailSettings = { smtp_host: "", smtp_port: 587, security: "starttls", from: "" };

/** SMTP settings for email notifications. The password is a vault secret. */
function EmailCard() {
  const current = useData(() => api.emailSettings(), []);
  const shared = useData(() => api.sharedSecrets(), []);
  const [form, setForm] = useState<EmailSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [testTo, setTestTo] = useState("");
  const [test, setTest] = useState<{ busy?: boolean; ok?: string; error?: string }>({});

  const source = current.data?.source;
  const value = form ?? current.data?.settings ?? blankEmail;
  const set = (patch: Partial<EmailSettings>) => {
    setSaved(false);
    setForm({ ...value, ...patch });
  };
  // Shared secrets; a Default secret picked before 0.15 stays listed until changed.
  const sharedNames = (shared.data ?? []).map((s) => SHARED_PREFIX + s.name);
  const secrets = value.password_secret && !sharedNames.includes(value.password_secret) ? [...sharedNames, value.password_secret] : sharedNames;

  async function save(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const signIn = (value.username ?? "").trim() !== "";
      await api.saveEmailSettings({ ...value, username: signIn ? value.username : undefined, password_secret: signIn ? value.password_secret : undefined });
      setForm(null);
      setSaved(true);
      current.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function turnOff() {
    if (!window.confirm("Turn off email? Email notifications will fail until it's set up again.")) return;
    setError(null);
    try {
      await api.deleteEmailSettings();
      setForm(null);
      current.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function sendTest() {
    setTest({ busy: true });
    try {
      const r = await api.testNotification({ email: [testTo.trim()] });
      setTest({ ok: `Sent to ${r.target}.` });
    } catch (err) {
      setTest({ error: err instanceof Error ? err.message : String(err) });
    }
  }

  const testRow = source && source !== "off" && (
    <div className="flex flex-wrap items-center gap-2 border-t border-line pt-4">
      <input type="email" value={testTo} onChange={(e) => setTestTo(e.target.value)} placeholder="you@example.com" aria-label="Send a test email to" className={`${field} h-9 max-w-xs`} />
      <Button size="sm" type="button" onClick={sendTest} disabled={test.busy || !testTo.includes("@") || form !== null}>
        <Send className="size-3.5" /> {test.busy ? "Sending..." : "Send a test"}
      </Button>
      {test.ok && <span className="flex items-center gap-1 text-xs text-emerald-700 dark:text-emerald-300"><Check className="size-3.5" /> {test.ok}</span>}
      {test.error && <span className="flex min-w-0 items-center gap-1 text-xs text-rose-600 dark:text-rose-400"><X className="size-3.5 shrink-0" /> {test.error}</span>}
    </div>
  );

  return (
    <Card className="mb-4">
      <CardHeader title="Email" hint="The SMTP server email notifications are sent through" />
      <div className="space-y-4 px-6 pb-6 sm:px-8">
        {(error || current.error) && <ErrorNote>{error ?? current.error}</ErrorNote>}
        {source === "config" ? (
          <>
            <p className="text-sm text-muted">Set in the server config file, which takes priority. Change it there, or remove it there to manage email here.</p>
            <dl className="grid grid-cols-[8rem_1fr] gap-y-1.5 text-sm">
              {[
                ["SMTP server", `${current.data?.settings?.smtp_host}:${current.data?.settings?.smtp_port}`],
                ["Security", current.data?.settings?.security],
                ["User name", current.data?.settings?.username ?? "None"],
                ["Sender", current.data?.settings?.from],
              ].map(([k, v]) => (
                <div key={k} className="contents">
                  <dt className="text-muted">{k}</dt>
                  <dd className="truncate">{v}</dd>
                </div>
              ))}
            </dl>
            {testRow}
          </>
        ) : (
          <form onSubmit={save} className="space-y-4">
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-[1fr_7rem_10rem]">
              <label className="text-xs font-medium text-muted">
                SMTP server
                <input required value={value.smtp_host} onChange={(e) => set({ smtp_host: e.target.value })} placeholder="smtp.example.com" spellCheck={false} className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className="text-xs font-medium text-muted">
                Port
                <input type="number" required min={1} max={65535} value={value.smtp_port} onChange={(e) => set({ smtp_port: Number(e.target.value) })} className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className="text-xs font-medium text-muted">
                Security
                <select
                  value={value.security}
                  onChange={(e) => {
                    const security = e.target.value as EmailSettings["security"];
                    // Move between the usual ports, unless someone picked another.
                    const port = security === "tls" && value.smtp_port === 587 ? 465 : security === "starttls" && value.smtp_port === 465 ? 587 : value.smtp_port;
                    set({ security, smtp_port: port });
                  }}
                  className={`mt-1.5 ${field} text-ink`}
                >
                  <option value="starttls">STARTTLS</option>
                  <option value="tls">TLS</option>
                  <option value="none">None</option>
                </select>
              </label>
            </div>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <label className="text-xs font-medium text-muted">
                User name
                <input value={value.username ?? ""} onChange={(e) => set({ username: e.target.value })} placeholder="Leave empty for no sign-in" autoComplete="off" className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className="text-xs font-medium text-muted">
                Password, a shared secret
                <select value={value.password_secret ?? ""} onChange={(e) => set({ password_secret: e.target.value || undefined })} disabled={!(value.username ?? "").trim()} className={`mt-1.5 ${field} text-ink disabled:opacity-50`}>
                  <option value="">{secrets.length ? "Pick a shared secret" : "No shared secrets yet"}</option>
                  {secrets.map((s) => (
                    <option key={s} value={s}>
                      {s.startsWith(SHARED_PREFIX) ? s : `${s} (Default workspace)`}
                    </option>
                  ))}
                </select>
              </label>
            </div>
            <p className="-mt-2 text-xs text-muted">
              Add the password as a shared secret first, under <a href="#/vault" className="text-accent hover:underline">Vault &gt; Shared</a>, for example as smtp/SMTP_PASSWORD. It
              doesn't have to be shared with any workspace. It stays encrypted there; this page only stores its name.
            </p>
            <label className="block text-xs font-medium text-muted">
              Sender
              <input required value={value.from} onChange={(e) => set({ from: e.target.value })} placeholder="OpSkills <opskills@example.com>" className={`mt-1.5 ${field} text-ink`} />
            </label>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="primary" type="submit" disabled={busy || (form === null && source === "settings")}>
                <Mail className="size-3.5" /> {busy ? "Saving..." : "Save"}
              </Button>
              {source === "settings" && (
                <Button type="button" onClick={turnOff}>
                  Turn off
                </Button>
              )}
              {saved && <span className="flex items-center gap-1 text-xs text-emerald-700 dark:text-emerald-300"><Check className="size-3.5" /> Saved</span>}
              {source === "off" && form === null && <span className="text-xs text-muted">Email is off.</span>}
            </div>
            {testRow}
          </form>
        )}
      </div>
    </Card>
  );
}

/** Change your own password. Other sessions are signed out. */
function AccountCard() {
  const me = useMe();
  const workspace = useWorkspace();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setDone(false);
    try {
      await api.changePassword(current, next);
      setCurrent("");
      setNext("");
      setDone(true);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  if (!me) return null;
  return (
    <Card className="mb-4">
      <CardHeader title="Your account" hint={`Signed in as ${me.user}, ${me.admin ? "server admin" : `${ROLE_LABELS[workspace?.role ?? "viewer"]} in ${workspace?.name ?? "this workspace"}`}`} />
      {!me.password ? (
        <p className="px-6 pb-6 text-sm text-muted sm:px-8">
          You sign in with {me.signs_in_with ?? "the sign-in provider"} and have no OpSkills password. Your provider account decides how you sign in.
        </p>
      ) : (
      <form onSubmit={submit} className="grid grid-cols-1 gap-4 px-6 pb-6 sm:px-8 md:grid-cols-[1fr_1fr_auto] md:items-end">
        <div>
          <label className="text-sm font-medium" htmlFor="account-current">
            Current password
          </label>
          <input id="account-current" type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} className={`mt-2 ${field}`} />
        </div>
        <div>
          <label className="text-sm font-medium" htmlFor="account-new">
            New password
          </label>
          <input id="account-new" type="password" autoComplete="new-password" minLength={MIN_PASSWORD} value={next} onChange={(e) => setNext(e.target.value)} className={`mt-2 ${field}`} />
        </div>
        <Button variant="primary" type="submit" disabled={busy || !current || next.length < MIN_PASSWORD}>
          {busy ? "Saving..." : "Change password"}
        </Button>
        <div className="md:col-span-3">
          {error && <ErrorNote>{error}</ErrorNote>}
          {done && <p className="text-sm text-emerald-600 dark:text-emerald-400">Password changed. Your other sessions were signed out.</p>}
          {!error && !done && <p className="text-xs text-muted">At least {MIN_PASSWORD} characters. Changing it signs you out everywhere else.</p>}
        </div>
      </form>
      )}
    </Card>
  );
}

/** Shows a generated password once, for the admin to pass on. */
function PasswordShown({ title, user, password, onClose }: { title: string; user: string; password: string; onClose: () => void }) {
  return (
    <Modal title={title} onClose={onClose} footer={<Button variant="primary" onClick={onClose}>Done</Button>}>
      <p className="text-sm text-muted">
        Give <span className="font-medium text-ink-2">{user}</span> this password. It is shown only now; they choose their own when they sign in with it.
      </p>
      <div className="mt-4 flex items-center gap-2">
        <code className="min-w-0 flex-1 rounded-xl bg-surface-2 px-4 py-3 font-mono text-sm">{password}</code>
        <CopyButton text={password} />
      </div>
    </Modal>
  );
}

/** "server admin", or "Editor in Ops, Viewer in Default". */
function memberships(u: User, names: Record<string, string>): string {
  const parts = Object.entries(u.workspaces).map(([slug, role]) => `${ROLE_LABELS[role]} in ${names[slug] ?? slug}`);
  if (u.admin) parts.unshift("Server admin");
  return parts.length ? parts.join(", ") : "Not in a workspace yet";
}

function RolePicker({ role, onChange }: { role: Role; onChange: (r: Role) => void }) {
  return (
    <div className="space-y-2">
      {ROLES.map((r) => (
        <label key={r} className={`flex cursor-pointer gap-3 rounded-xl border p-3 text-sm ${role === r ? "border-accent bg-accent/5" : "border-line"}`}>
          <input type="radio" name="role" checked={role === r} onChange={() => onChange(r)} className="mt-0.5 accent-[var(--accent)]" />
          <span>
            <span className="font-medium">{ROLE_LABELS[r]}</span>
            <span className="block text-xs text-muted">{ROLE_DESCRIPTIONS[r]}</span>
          </span>
        </label>
      ))}
    </div>
  );
}

/** A server admin adds an account, optionally to the current workspace. */
function NewUserDialog({ onClose, onCreated }: { onClose: () => void; onCreated: () => void }) {
  const workspace = useWorkspace();
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [serverAdmin, setServerAdmin] = useState(false);
  const [join, setJoin] = useState(true);
  const [role, setRole] = useState<Role>("operator");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<{ user: User; password: string } | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      setCreated(await api.createUser(name, serverAdmin, join && workspace ? { [workspace.slug]: role } : {}, email.trim() || undefined));
      onCreated();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  if (created) return <PasswordShown title={`User "${created.user.name}" added`} user={created.user.name} password={created.password} onClose={onClose} />;
  return (
    <Modal
      title="Add a user"
      onClose={onClose}
      footer={
        <>
          <Button type="button" onClick={onClose}>
            Cancel
          </Button>
          <Button variant="primary" type="submit" form="new-user" disabled={busy || !name.trim()}>
            <UserPlus className="size-3.5" /> {busy ? "Adding..." : "Add user"}
          </Button>
        </>
      }
    >
      <form id="new-user" onSubmit={submit} className="space-y-5">
        {error && <ErrorNote>{error}</ErrorNote>}
        <div>
          <label className="text-sm font-medium" htmlFor="user-name">
            User name
          </label>
          <input id="user-name" required maxLength={64} value={name} onChange={(e) => setName(e.target.value)} placeholder="jane.doe" className={`mt-2 ${field}`} />
          <p className="mt-1.5 text-xs text-muted">Lowercase letters, digits, dots, dashes and underscores. They sign in with it.</p>
        </div>
        <div>
          <label className="text-sm font-medium" htmlFor="user-email">
            Email <span className="font-normal text-muted">(optional)</span>
          </label>
          <input id="user-email" type="email" value={email} onChange={(e) => setEmail(e.target.value)} placeholder="jane.doe@example.com" className={`mt-2 ${field}`} />
          <p className="mt-1.5 text-xs text-muted">With a sign-in provider set up, their first sign-in there links to this account when the provider has verified this email.</p>
        </div>
        {workspace && (
          <div>
            <label className="flex items-center gap-2 text-sm font-medium">
              <input type="checkbox" checked={join} onChange={(e) => setJoin(e.target.checked)} className="accent-[var(--accent)]" />
              Add to {workspace.name}
            </label>
            {join && (
              <div className="mt-3">
                <RolePicker role={role} onChange={setRole} />
              </div>
            )}
          </div>
        )}
        <label className="flex gap-3 rounded-xl border border-line p-3 text-sm">
          <input type="checkbox" checked={serverAdmin} onChange={(e) => setServerAdmin(e.target.checked)} className="mt-0.5 accent-[var(--accent)]" />
          <span>
            <span className="font-medium">Server admin</span>
            <span className="block text-xs text-muted">Manages accounts, workspaces, email settings and everyone's API tokens, and is Admin in every workspace.</span>
          </span>
        </label>
        <p className="text-xs text-muted">OpSkills generates a password to give them. They replace it when they first sign in. Workspace Admins can add them to other workspaces.</p>
      </form>
    </Modal>
  );
}

/** Server admins add accounts, choose other server admins, reset passwords and remove accounts. */
function UsersCard() {
  const wide = useWide();
  const me = useMe();
  const users = useData(() => api.users(), []);
  const spaces = useData(() => api.workspaces(), []);
  const [adding, setAdding] = useState(false);
  const [shown, setShown] = useState<{ user: string; password: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const names = Object.fromEntries((spaces.data ?? []).map((w) => [w.slug, w.name]));

  async function act(f: () => Promise<unknown>) {
    setError(null);
    try {
      await f();
      users.reload();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }

  const list = users.data ?? [];
  const who = (u: User, self: boolean) => (
    <span className="flex items-center gap-3">
      <Avatar name={u.name} size="size-7" />
      <span>
        <span className="font-medium">{u.name}</span>
        {self && <span className="ml-1.5 text-xs text-muted">(you)</span>}
        <span className="block text-xs text-muted">
          {u.email ?? "No email"}
          {u.oidc && (
            <span className="ml-1.5 inline-flex items-center gap-1 text-accent" title={`Linked to ${u.oidc.issuer}`}>
              <LogIn className="size-3" /> Signs in with the provider
            </span>
          )}
        </span>
        {u.must_change_password && <span className="block text-xs text-amber-600 dark:text-amber-400">Has a generated password</span>}
      </span>
    </span>
  );
  const adminBox = (u: User, self: boolean) => (
    <input
      type="checkbox"
      aria-label={`${u.name} is a server admin`}
      checked={u.admin}
      disabled={self}
      title={self ? "Another server admin can change this" : undefined}
      onChange={(e) => act(() => api.setServerAdmin(u.name, e.target.checked))}
      className="size-4 accent-[var(--accent)] disabled:opacity-60"
    />
  );
  const actions = (u: User, self: boolean) => (
    <>
      <button
        type="button"
        onClick={() => {
          const email = window.prompt(`Email for ${u.name} (empty removes it):`, u.email ?? "");
          if (email !== null) act(() => api.setUserEmail(u.name, email));
        }}
        className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-ink"
        aria-label={`Set the email of ${u.name}`}
      >
        <Pencil className="size-3.5" /> Email
      </button>
      {u.oidc && (
        <button
          type="button"
          onClick={() => {
            if (!window.confirm(`Unlink ${u.name} from their provider account? Their next sign-in there links again by email.`)) return;
            act(() => api.unlinkSignIn(u.name));
          }}
          className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-ink"
        >
          <Link2Off className="size-3.5" /> Unlink
        </button>
      )}
      {!self && (
        <>
          <button
            type="button"
            onClick={() => {
              if (!window.confirm(`Reset the password of ${u.name}? They are signed out and get a new generated password.`)) return;
              act(async () => setShown(await api.resetPassword(u.name).then((r) => ({ user: u.name, password: r.password }))));
            }}
            className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-ink"
          >
            <RotateCcw className="size-3.5" /> Reset password
          </button>
          <button
            type="button"
            onClick={() => {
              if (!window.confirm(`Remove ${u.name}? They are signed out, leave every workspace, and their API tokens stop working.`)) return;
              act(() => api.deleteUser(u.name));
            }}
            className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600"
            aria-label={`Remove ${u.name}`}
          >
            <Trash2 className="size-3.5" /> Remove
          </button>
        </>
      )}
    </>
  );
  return (
    <Card className="mb-4">
      <CardHeader
        title="Users"
        hint="Everyone who can sign in to this server"
        action={
          <Button size="sm" variant="primary" onClick={() => setAdding(true)}>
            <UserPlus className="size-3.5" /> Add user
          </Button>
        }
      />
      {(error || users.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? users.error}</ErrorNote>
        </div>
      )}
      {wide ? (
        <div className="scroll-thin overflow-x-auto">
          <table className="w-full min-w-[720px] text-sm">
            <thead>
              <tr className="border-y border-line bg-surface-2 text-left text-xs text-muted">
                <th className="px-6 py-3 font-medium sm:px-8">User</th>
                <th className="px-3 py-3 font-medium">Workspaces</th>
                <th className="px-3 py-3 font-medium">Server admin</th>
                <th className="px-3 py-3 font-medium">Last sign-in</th>
                <th className="px-6 py-3 sm:px-8" />
              </tr>
            </thead>
            <tbody className="divide-y divide-line">
              {list.map((u) => {
                const self = u.name === me?.user;
                return (
                  <tr key={u.name}>
                    <td className="px-6 py-3 sm:px-8">{who(u, self)}</td>
                    <td className="px-3 py-3 text-muted">{memberships({ ...u, admin: false }, names)}</td>
                    <td className="px-3 py-3">{adminBox(u, self)}</td>
                    <td className="px-3 py-3 text-muted">{u.last_sign_in_at ? timeAgo(u.last_sign_in_at) : "Never"}</td>
                    <td className="px-6 py-3 text-right whitespace-nowrap sm:px-8">{actions(u, self)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        // A narrow screen: each user as a block, with everything in reach without scrolling sideways.
        <ul className="divide-y divide-line border-t border-line" data-testid="users-list">
          {list.map((u) => {
            const self = u.name === me?.user;
            return (
              <li key={u.name} className="px-6 py-4 text-sm">
                {who(u, self)}
                <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 text-xs">
                  <dt className="text-muted">Workspaces</dt>
                  <dd>{memberships({ ...u, admin: false }, names)}</dd>
                  <dt className="text-muted">Last sign-in</dt>
                  <dd>{u.last_sign_in_at ? timeAgo(u.last_sign_in_at) : "Never"}</dd>
                  <dt className="text-muted">Server admin</dt>
                  <dd>{adminBox(u, self)}</dd>
                </dl>
                <div className="mt-2 -ml-2 flex flex-wrap gap-x-1">{actions(u, self)}</div>
              </li>
            );
          })}
        </ul>
      )}
      {adding && <NewUserDialog onClose={() => setAdding(false)} onCreated={() => users.reload()} />}
      {shown && <PasswordShown title={`New password for ${shown.user}`} user={shown.user} password={shown.password} onClose={() => setShown(null)} />}
    </Card>
  );
}

/** Server admins add and delete workspaces. */
function WorkspacesCard() {
  const session = useSession();
  const spaces = useData(() => api.workspaces(), []);
  const wall = useData(() => api.isolation(), []);
  // A box shows what was chosen at once, until the list comes back with it.
  const [chosen, setChosen] = useState<Record<string, boolean>>({});
  useEffect(() => setChosen({}), [spaces.data]);
  const [slug, setSlug] = useState("");
  const [name, setName] = useState("");
  const [onServer, setOnServer] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fromArchive, setFromArchive] = useState(false);

  async function create(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.createWorkspace(slug, name, "", onServer);
      setSlug("");
      setName("");
      setOnServer(false);
      spaces.reload();
      session?.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function letRun(ws: Workspace, on: boolean) {
    if (on && !window.confirm(`Let ${ws.name} run on the OpSkills server? Its Editors can then run commands there as the server's user${wall.data?.walled ? ", walled off from the server's data" : ", and this server can't wall them off from its data, so they could read every workspace's secrets"}.`)) return;
    setError(null);
    setChosen((c) => ({ ...c, [ws.slug]: on }));
    try {
      await api.updateWorkspace(ws.slug, ws.name, ws.description, on);
      spaces.reload();
      session?.reload();
    } catch (err) {
      setChosen((c) => ({ ...c, [ws.slug]: !on }));
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  async function remove(ws: { slug: string; name: string }) {
    if (!window.confirm(`Delete the workspace ${ws.name}? Its run history is deleted too. It must have no runbooks, secrets or hosts of its own.`)) return;
    setError(null);
    try {
      await api.deleteWorkspace(ws.slug);
      spaces.reload();
      if (session?.workspace.slug === ws.slug) session.switchTo("default");
      session?.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  return (
    <Card className="mb-4">
      <CardHeader
        title="Workspaces"
        hint="Separate runbooks, runs, vault and hosts, each with its own members"
        action={
          <Button type="button" onClick={() => setFromArchive(true)}>
            <FileArchive className="size-4" /> New from an archive
          </Button>
        }
      />
      {fromArchive && (
        <ArchiveImportDialog
          onClose={() => setFromArchive(false)}
          onImported={() => {
            spaces.reload();
            session?.reload();
          }}
        />
      )}
      {(error || spaces.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? spaces.error}</ErrorNote>
        </div>
      )}
      {wall.data && (
        <p className={cx("mx-6 mb-4 flex gap-2 rounded-xl border p-3 text-xs sm:mx-8", wall.data.walled ? "border-line text-muted" : "border-amber-300 bg-amber-50 text-amber-900 dark:border-amber-500/40 dark:bg-amber-500/10 dark:text-amber-200")} data-testid="isolation">
          {wall.data.walled ? <ShieldCheck className="size-4 shrink-0 text-emerald-600" /> : <ShieldAlert className="size-4 shrink-0" />}
          <span>
            <b className="font-medium">What runs on the server for a workspace.</b> {wall.data.detail}
          </span>
        </p>
      )}
      <ul className="divide-y divide-line border-y border-line">
        {(spaces.data ?? []).map((w) => (
          <li key={w.slug} className="flex flex-wrap items-center gap-x-3 gap-y-1 px-6 py-3 text-sm sm:px-8">
            <Layers className="size-4 text-muted" />
            <span className="min-w-[11rem] flex-1">
              <span className="font-medium">{w.name}</span> <span className="font-mono text-xs text-muted">{w.slug}</span>
            </span>
            <label className="inline-flex items-center gap-2 text-xs text-muted" title="Steps and commands on the OpSkills server, and plugin steps without a host of their own">
              <input type="checkbox" checked={chosen[w.slug] ?? w.run_on_server} onChange={(e) => letRun(w, e.target.checked)} className="size-4 accent-[var(--accent)]" aria-label={`${w.name} may run on the OpSkills server`} />
              May run on the server
            </label>
            {w.slug !== "default" && (
              <button type="button" onClick={() => remove(w)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600" aria-label={`Delete ${w.name}`}>
                <Trash2 className="size-3.5" /> Delete
              </button>
            )}
          </li>
        ))}
      </ul>
      <form onSubmit={create} className="grid grid-cols-1 gap-3 px-6 py-5 sm:px-8 md:grid-cols-[1fr_1fr_auto] md:items-end">
        <div>
          <label className="text-sm font-medium" htmlFor="ws-name">
            Name
          </label>
          <input id="ws-name" value={name} maxLength={60} onChange={(e) => setName(e.target.value)} placeholder="Payments team" className={`mt-2 ${field}`} />
        </div>
        <div>
          <label className="text-sm font-medium" htmlFor="ws-slug">
            Id
          </label>
          <input id="ws-slug" value={slug} maxLength={40} onChange={(e) => setSlug(e.target.value.toLowerCase())} placeholder="payments" className={`mt-2 font-mono ${field}`} />
        </div>
        <Button variant="primary" type="submit" disabled={busy || !slug.trim() || !name.trim()}>
          <Plus className="size-4" /> {busy ? "Adding..." : "Add workspace"}
        </Button>
        <label className="flex gap-3 rounded-xl border border-line p-3 text-sm md:col-span-3">
          <input type="checkbox" checked={onServer} onChange={(e) => setOnServer(e.target.checked)} className="mt-0.5 accent-[var(--accent)]" />
          <span>
            <span className="font-medium">May run on the OpSkills server</span>
            <span className="block text-xs text-muted">Off: its runs use its hosts only, and plugin steps need a host to run on. On: its Editors can run steps and commands on the server, as the server's user. You can change this later.</span>
          </span>
        </label>
        <p className="text-xs text-muted md:col-span-3">The id is used in the API (<span className="font-mono">?workspace=payments</span>) and can't change; the name can.</p>
      </form>
    </Card>
  );
}

/** The current workspace's name and description; its Admins can change them. */
function ThisWorkspaceCard() {
  const session = useSession();
  const admin = useCan("admin");
  const ws = useData(() => api.workspace(session?.workspace.slug ?? "default"), [session?.workspace.slug]);
  const [name, setName] = useState<string | null>(null);
  const [description, setDescription] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const current = ws.data?.workspace;

  async function save(e: FormEvent) {
    e.preventDefault();
    if (!current) return;
    setError(null);
    setSaved(false);
    try {
      await api.updateWorkspace(current.slug, name ?? current.name, description ?? current.description);
      setSaved(true);
      ws.reload();
      session?.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }

  if (!current) return null;
  const counts = ws.data ? `${ws.data.runbooks} runbook(s), ${ws.data.hosts} host(s), ${ws.data.members} member(s)` : "";
  return (
    <Card className="mb-4">
      <CardHeader title={`Workspace: ${current.name}`} hint={`Id ${current.slug}. ${counts}`} />
      {admin ? (
        <form onSubmit={save} className="grid grid-cols-1 gap-3 px-6 pb-6 sm:px-8 md:grid-cols-[1fr_2fr_auto] md:items-end">
          <div>
            <label className="text-sm font-medium" htmlFor="this-ws-name">
              Name
            </label>
            <input id="this-ws-name" value={name ?? current.name} maxLength={60} onChange={(e) => setName(e.target.value)} className={`mt-2 ${field}`} />
          </div>
          <div>
            <label className="text-sm font-medium" htmlFor="this-ws-description">
              Description
            </label>
            <input id="this-ws-description" value={description ?? current.description} maxLength={300} onChange={(e) => setDescription(e.target.value)} placeholder="What this team runs" className={`mt-2 ${field}`} />
          </div>
          <Button type="submit">Save</Button>
          <div className="md:col-span-3">
            {error && <ErrorNote>{error}</ErrorNote>}
            {saved && <p className="text-sm text-emerald-600 dark:text-emerald-400">Saved.</p>}
          </div>
        </form>
      ) : (
        current.description && <p className="px-6 pb-6 text-sm text-muted sm:px-8">{current.description}</p>
      )}
    </Card>
  );
}

/** How much run history the workspace keeps, and for how long (its Admins). */
function RunHistoryCard() {
  const session = useSession();
  const slug = session?.workspace.slug ?? "default";
  const admin = useCan("admin");
  const h = useData(() => (admin ? api.runHistory(slug) : Promise.resolve(null)), [slug, admin]);
  if (!admin || !h.data) return null;
  const d = h.data;
  const facts = [
    `${d.runs.toLocaleString()} run${d.runs === 1 ? "" : "s"} (${size(d.runs_bytes)})`,
    `${d.output_lines.toLocaleString()} output lines (${size(d.output_bytes)})`,
    d.oldest_run_at ? `the oldest from ${new Date(d.oldest_run_at).toLocaleDateString()}` : "",
  ].filter(Boolean);
  return (
    <Card className="mb-4">
      <CardHeader title="Run history" hint={`This workspace keeps ${facts.join(", ")}.`} />
      <div className="space-y-4 px-6 pb-6 sm:px-8">
        <p className="text-sm text-ink-2">
          Now: <span className="font-medium">{describeRetention(d.effective)}</span>
          {d.retention === null && <span className="text-muted"> (the server's default)</span>}.
          {d.last_purge && (d.last_purge.runs_removed > 0 || d.last_purge.outputs_removed > 0) && (
            <span className="text-muted">
              {" "}
              The last pass, {timeAgo(d.last_purge.at)}, removed {d.last_purge.runs_removed} run(s) and the output of {d.last_purge.outputs_removed} more.
            </span>
          )}
        </p>
        <RetentionForm
          key={JSON.stringify(d.retention)}
          value={d.retention}
          inherit={d.default}
          onSave={async (r) => {
            await api.setRetention(slug, r);
            setTimeout(h.reload, 1500);
          }}
        />
      </div>
    </Card>
  );
}

const blankS3: S3Settings = { endpoint: "", region: "us-east-1", bucket: "", prefix: "opskills/", path_style: false, access_key_secret: "", secret_key_secret: "" };

/** Where ended runs' output is kept: the data folder, or an S3-compatible bucket (server admins). */
function OutputStorageCard() {
  const state = useData(() => api.outputStorage(), [], 15000);
  const shared = useData(() => api.sharedSecrets(), []);
  const [form, setForm] = useState<S3Settings | null>(null);
  const [useBucket, setUseBucket] = useState<boolean | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const d = state.data;
  if (!d) return null;
  const value = form ?? d.s3 ?? blankS3;
  const bucket = useBucket ?? d.s3 !== null;
  const set = (patch: Partial<S3Settings>) => {
    setNote(null);
    setForm({ ...value, ...patch });
  };
  const names = (shared.data ?? []).map((s) => SHARED_PREFIX + s.name);
  const secretOptions = (current: string) => (current && !names.includes(current) ? [...names, current] : names);

  async function act(what: "test" | "save" | "stop") {
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      if (what === "test") {
        await api.testOutputStorage(value);
        setNote("The bucket works: a test object was stored, read back and deleted.");
      } else if (what === "save") {
        await api.saveOutputStorage(value);
        setForm(null);
        setNote("Saved. Ended runs' output goes to the bucket from now on, and output already on disk follows.");
      } else {
        if (!window.confirm("Keep new output in the data folder? Output already in the bucket stays there and can be read only while the bucket is set up.")) return;
        await api.stopOutputBucket();
        setForm(null);
        setUseBucket(null);
        setNote("New output stays in the data folder.");
      }
      state.reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  }

  const where = [
    d.runs.file ? `${d.runs.file.toLocaleString()} run(s) in the data folder (${size(d.bytes.file)})` : "",
    d.runs.s3 ? `${d.runs.s3.toLocaleString()} run(s) in the bucket (${size(d.bytes.s3)})` : "",
    d.runs.going ? `${d.runs.going} going now` : "",
    d.pending_uploads ? `${d.pending_uploads} waiting to upload` : "",
  ].filter(Boolean);
  const labelled = "text-xs font-medium text-muted";
  return (
    <Card className="mb-4">
      <CardHeader title="Output storage" hint={`Where ended runs' output is kept. ${where.length ? `Now: ${where.join(", ")}.` : "No output stored yet."}`} />
      <div className="space-y-4 px-6 pb-6 sm:px-8">
        <div className="grid gap-2 sm:grid-cols-2" role="radiogroup" aria-label="Output storage">
          {[
            { on: false, label: "This server's data folder", hint: "Compressed files next to the database. The default." },
            { on: true, label: "An S3-compatible bucket", hint: "AWS S3, MinIO, Cloudflare R2, Backblaze B2 and others. Output goes there when a run ends." },
          ].map((o) => (
            <label key={o.label} className={cx("cursor-pointer rounded-xl border px-4 py-3 text-sm", bucket === o.on ? "border-accent bg-accent-soft" : "border-line hover:bg-surface-2")}>
              <span className="flex items-center gap-2 font-medium">
                <input type="radio" name="output-storage" checked={bucket === o.on} onChange={() => setUseBucket(o.on)} className="accent-[var(--color-accent)]" />
                {o.label}
              </span>
              <span className="mt-1 block text-xs text-muted">{o.hint}</span>
            </label>
          ))}
        </div>
        {bucket ? (
          <>
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
              <label className={labelled}>
                Endpoint
                <input value={value.endpoint} onChange={(e) => set({ endpoint: e.target.value })} placeholder="https://s3.us-east-1.amazonaws.com" className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className={labelled}>
                Region
                <input value={value.region} onChange={(e) => set({ region: e.target.value })} placeholder="us-east-1 (auto for Cloudflare R2)" className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className={labelled}>
                Bucket
                <input value={value.bucket} onChange={(e) => set({ bucket: e.target.value })} placeholder="acme-opskills-output" className={`mt-1.5 ${field} text-ink`} />
              </label>
              <label className={labelled}>
                Prefix for object names
                <input value={value.prefix} onChange={(e) => set({ prefix: e.target.value })} placeholder="opskills/" className={`mt-1.5 ${field} text-ink`} />
              </label>
              {(["access_key_secret", "secret_key_secret"] as const).map((k) => (
                <label key={k} className={labelled}>
                  {k === "access_key_secret" ? "Access key id, a shared secret" : "Secret access key, a shared secret"}
                  <select value={value[k]} onChange={(e) => set({ [k]: e.target.value })} className={`mt-1.5 ${field} text-ink`}>
                    <option value="">{names.length ? "Pick a shared secret" : "No shared secrets yet"}</option>
                    {secretOptions(value[k]).map((s) => (
                      <option key={s} value={s}>
                        {s}
                      </option>
                    ))}
                  </select>
                </label>
              ))}
            </div>
            <label className="flex items-start gap-2 text-sm">
              <input type="checkbox" checked={value.path_style} onChange={(e) => set({ path_style: e.target.checked })} className="mt-0.5 size-4 accent-[var(--color-accent)]" />
              <span>
                Path-style addresses
                <span className="block text-xs text-muted">The bucket in the path (endpoint/bucket/object), as MinIO and some others need, instead of in the host name.</span>
              </span>
            </label>
            <p className="text-xs text-muted">
              Add the keys as shared secrets first, under <a href="#/vault" className="text-accent hover:underline">Vault &gt; Shared</a>, for example as s3/ACCESS_KEY_ID and s3/SECRET_ACCESS_KEY. The key needs to put, get and delete objects under the prefix.
            </p>
            <div className="flex flex-wrap items-center gap-2">
              <Button variant="primary" disabled={busy} onClick={() => act("save")}>
                Save
              </Button>
              <Button disabled={busy} onClick={() => act("test")}>
                Test the bucket
              </Button>
            </div>
          </>
        ) : (
          d.s3 && (
            <div className="flex flex-wrap items-center gap-3">
              <Button disabled={busy} onClick={() => act("stop")}>
                Use the data folder again
              </Button>
              {d.runs.s3 > 0 && <span className="text-xs text-muted">{d.runs.s3} run(s) keep their output in the bucket.</span>}
            </div>
          )
        )}
        {note && <p className="text-sm text-emerald-600 dark:text-emerald-400">{note}</p>}
        {error && <ErrorNote>{error}</ErrorNote>}
        {d.last_error && d.pending_uploads > 0 && <ErrorNote>{`Uploads are failing (${timeAgo(d.last_error.at)}): ${d.last_error.error}. They're tried again every 5 minutes.`}</ErrorNote>}
      </div>
    </Card>
  );
}

/** The retention every workspace uses unless it sets its own (server admins). */
function RetentionDefaultCard() {
  const d = useData(() => api.retentionDefault(), []);
  if (!d.data) return null;
  return (
    <Card className="mb-4">
      <CardHeader title="Run history default" hint="How long workspaces keep runs unless their Admins choose otherwise in their own Settings." />
      <div className="px-6 pb-6 sm:px-8">
        <RetentionForm key={JSON.stringify(d.data.default)} value={d.data.default} onSave={async (r) => void (await api.setRetentionDefault(r), d.reload())} />
      </div>
    </Card>
  );
}

/** Who's in the current workspace. Its Admins add existing accounts, set roles and remove members. */
function MembersCard() {
  const session = useSession();
  const me = useMe();
  const admin = useCan("admin");
  const slug = session?.workspace.slug ?? "default";
  const members = useData(() => api.members(slug), [slug]);
  const addable = useData(() => (admin ? api.addableUsers(slug) : Promise.resolve([] as string[])), [slug, admin]);
  const [who, setWho] = useState("");
  const [role, setRole] = useState<Role>("operator");
  const [error, setError] = useState<string | null>(null);

  async function act(f: () => Promise<unknown>) {
    setError(null);
    try {
      await f();
      members.reload();
      addable.reload();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }

  const list = members.data?.members ?? [];
  const candidates = addable.data ?? [];
  return (
    <Card className="mb-4">
      <CardHeader title="Members" hint={`Who can see ${session?.workspace.name ?? "this workspace"}, and their role here`} />
      {(error || members.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? members.error}</ErrorNote>
        </div>
      )}
      <ul className="divide-y divide-line border-y border-line">
        {list.map((m) => {
          const self = m.name === me?.user;
          return (
            <li key={m.name} className="flex items-center gap-3 px-6 py-3 text-sm sm:px-8">
              <Avatar name={m.name} size="size-7" />
              <span className="min-w-0 flex-1 font-medium">
                {m.name}
                {self && <span className="ml-1.5 text-xs font-normal text-muted">(you)</span>}
              </span>
              {admin && !self ? (
                <>
                  <select aria-label={`Role of ${m.name}`} value={m.role} onChange={(e) => act(() => api.setMember(slug, m.name, e.target.value as Role))} className="h-8 rounded-lg border border-line bg-surface px-2 text-sm">
                    {ROLES.map((r) => (
                      <option key={r} value={r}>
                        {ROLE_LABELS[r]}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    onClick={() => window.confirm(`Remove ${m.name} from this workspace?`) && act(() => api.removeMember(slug, m.name))}
                    className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600"
                    aria-label={`Remove ${m.name} from the workspace`}
                  >
                    <Trash2 className="size-3.5" /> Remove
                  </button>
                </>
              ) : (
                <span className="text-muted">{ROLE_LABELS[m.role]}</span>
              )}
            </li>
          );
        })}
        {list.length === 0 && <li className="px-6 py-3 text-sm text-muted sm:px-8">No members yet.</li>}
      </ul>
      {admin && (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            act(async () => {
              await api.setMember(slug, who, role);
              setWho("");
            });
          }}
          className="flex flex-col gap-3 px-6 py-4 sm:flex-row sm:items-center sm:px-8"
        >
          <select aria-label="User to add" value={who} onChange={(e) => setWho(e.target.value)} className="h-10 min-w-0 flex-1 rounded-xl bg-surface-2 px-3 text-sm">
            <option value="">{candidates.length ? "Add an existing user..." : "Everyone is already a member"}</option>
            {candidates.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
          <select aria-label="Role for the new member" value={role} onChange={(e) => setRole(e.target.value as Role)} className="h-10 rounded-xl bg-surface-2 px-3 text-sm">
            {ROLES.map((r) => (
              <option key={r} value={r}>
                {ROLE_LABELS[r]}
              </option>
            ))}
          </select>
          <Button type="submit" disabled={!who}>
            <UserPlus className="size-3.5" /> Add
          </Button>
        </form>
      )}
      {members.data && members.data.server_admins.length > 0 && (
        <p className="px-6 pb-4 text-xs text-muted sm:px-8">Server admins can act as Admin here too: {members.data.server_admins.join(", ")}.</p>
      )}
    </Card>
  );
}

const permissions: [string, Role][] = [
  ["See runbooks, runs, output and hosts", "viewer"],
  ["Start, retry and cancel runs", "operator"],
  ["Edit runbooks, with schedules, webhooks and notifications", "editor"],
  ["Manage vault secrets", "editor"],
  ["Enroll, tag, share and remove hosts", "admin"],
  ["Manage members and the workspace's name", "admin"],
];

function RolesCard() {
  const rank = (r: Role) => ROLES.indexOf(r);
  return (
    <Card className="mb-4">
      <CardHeader title="Roles" hint="What each role can do in a workspace; each includes the roles to its left" />
      <div className="scroll-thin overflow-x-auto">
        <table className="w-full min-w-[560px] text-sm">
          <thead>
            <tr className="border-y border-line bg-surface-2 text-left text-xs text-muted">
              <th className="px-6 py-3 font-medium sm:px-8">Permission</th>
              {ROLES.map((r) => (
                <th key={r} className="px-2 py-3 text-center font-medium">
                  {ROLE_LABELS[r]}
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {permissions.map(([label, min]) => (
              <tr key={label}>
                <td className="px-6 py-3 sm:px-8">{label}</td>
                {ROLES.map((r) => (
                  <td key={r} className="px-2 py-3 text-center">
                    {rank(r) >= rank(min) ? <Check className="mx-auto size-4 text-accent" aria-label="Yes" /> : <span className="text-line-strong" aria-label="No">-</span>}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="px-6 py-4 text-xs text-muted sm:px-8">
        Editors can make a runbook run any command, as root, on every host it targets. Give that role only to people you'd trust with root on those hosts. Server admins also manage accounts, workspaces, email settings and everyone's API tokens, and are Admin in every workspace.
      </p>
    </Card>
  );
}

/** Every user's API tokens, for admins to revoke. */
function AllTokensCard() {
  const tokens = useData(() => api.allTokens(), []);
  const [error, setError] = useState<string | null>(null);
  const list = tokens.data ?? [];
  async function revoke(t: ApiToken) {
    if (!window.confirm(`Revoke "${t.name}" of ${t.user}? Anything using it stops working right away.`)) return;
    setError(null);
    try {
      await api.revokeAnyToken(t.id);
      tokens.reload();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }
  return (
    <Card className="mb-4">
      <CardHeader title="Everyone's API tokens" hint="Revoke a token of any user" />
      {(error || tokens.error) && (
        <div className="px-6 pb-4 sm:px-8">
          <ErrorNote>{error ?? tokens.error}</ErrorNote>
        </div>
      )}
      {list.length === 0 ? (
        <p className="px-6 pb-6 text-sm text-muted sm:px-8">No one has an API token.</p>
      ) : (
        <ul className="divide-y divide-line border-t border-line">
          {list.map((t) => (
            <li key={t.id} className="flex items-center gap-3 px-6 py-3 text-sm sm:px-8">
              <KeyRound className="size-3.5 text-muted" />
              <span className="min-w-0 flex-1 truncate">
                <span className="font-medium">{t.name}</span> <span className="text-muted">of {t.user}, last used {t.last_used_at ? timeAgo(t.last_used_at) : "never"}</span>
              </span>
              <button type="button" onClick={() => revoke(t)} className="inline-flex items-center gap-1 rounded-lg px-2 py-1 text-xs text-muted hover:text-rose-600" aria-label={`Revoke ${t.name} of ${t.user}`}>
                <Trash2 className="size-3.5" /> Revoke
              </button>
            </li>
          ))}
        </ul>
      )}
    </Card>
  );
}

/** One card of the page: where its address leads, hidden when another tab or the
 * search leaves it out. It stays in the page while hidden, so what someone typed into a
 * form is still there when they come back. */
function Section({ id, shown, focused, children }: { id: string; shown: boolean; focused: boolean; children: ReactNode }) {
  const s = settingsSection(id);
  return (
    <CardLinkContext.Provider value={{ path: settingsPath(id), name: s?.title ?? id }}>
      <div
        id={`settings-${id}`}
        data-testid={`settings-${id}`}
        hidden={!shown}
        className={cx("scroll-mt-6 rounded-[1.75rem] transition-shadow duration-500 empty:hidden", focused && "ring-2 ring-accent ring-offset-4 ring-offset-canvas")}
      >
        {children}
      </div>
    </CardLinkContext.Provider>
  );
}

export function SettingsPage({ group, card }: { group?: string; card?: string }) {
  const serverAdmin = useIsServerAdmin();
  const admin = useCan("admin");
  const [imports, setImports] = useState(0);
  const [query, setQuery] = useState("");
  const where = resolveSettings(group, card);
  // Another address is another question: what was searched for goes.
  useEffect(() => setQuery(""), [group, card]);

  // Whose cards these are: a group or a card of the server's is nothing to someone
  // who isn't a server admin.
  const mine = (s: SettingsSection) => s.needs === "anyone" || (s.needs === "admin" && admin) || (s.needs === "server" && serverAdmin);
  const groups = SETTINGS_GROUPS.filter((g) => !g.server || serverAdmin);
  const tab = where.group !== "all" && groups.some((g) => g.id === where.group) ? where.group : "all";
  const searching = query.trim() !== "";
  // A search looks through every group, whichever tab is open.
  const shown = (id: string) => {
    const s = settingsSection(id);
    if (!s || !mine(s)) return false;
    return searching ? settingsMatch(s, query) : tab === "all" || s.group === tab;
  };
  const visible = SETTINGS_SECTIONS.filter((s) => shown(s.id));

  // An address that names a card: bring it into view and mark it for a moment. The
  // cards above it are still loading, so look again as they take their place.
  const target = where.section && shown(where.section) ? where.section : undefined;
  const [focused, setFocused] = useState<string | undefined>(undefined);
  useEffect(() => {
    if (!target) return;
    setFocused(target);
    const show = () => document.getElementById(`settings-${target}`)?.scrollIntoView({ block: "start" });
    const timers = [0, 250, 700, 1400].map((ms) => setTimeout(show, ms));
    const done = setTimeout(() => setFocused(undefined), 3200);
    return () => {
      timers.forEach(clearTimeout);
      clearTimeout(done);
    };
  }, [target]);

  const section = (id: string, node: ReactNode) => (
    <Section key={id} id={id} shown={shown(id)} focused={focused === id}>
      {node}
    </Section>
  );
  // In "All", each group has its name above its cards.
  const heading = (id: SettingsGroupId) => {
    const g = settingsGroup(id);
    if (!g || (tab !== "all" && !searching) || !visible.some((s) => s.group === id)) return null;
    return (
      <h2 key={`heading-${id}`} data-testid={`settings-group-${id}`} className="mt-8 mb-3 px-1 text-xs font-semibold tracking-wider text-muted uppercase">
        {g.title}
      </h2>
    );
  };
  const open = settingsGroup(tab);
  // On a narrow screen the tabs scroll in their row: keep the open one in sight. Only
  // the row moves, never the page.
  const tabRow = useRef<HTMLElement>(null);
  const openTab = searching ? "all" : tab;
  useEffect(() => {
    const row = tabRow.current;
    const el = row?.querySelector<HTMLElement>('[aria-current="page"]');
    if (row && el) row.scrollLeft = el.offsetLeft - (row.clientWidth - el.offsetWidth) / 2;
  }, [openTab, groups.length]);

  return (
    <>
      <PageHeader title="Settings" subtitle={serverAdmin ? "Your account and tokens, this workspace, and the server's users, workspaces, sign-in, email and plugins." : "Your account and tokens, and this workspace."} />

      <div className="mb-4 border-b border-line">
        <nav ref={tabRow} aria-label="Settings groups" className="relative -mb-px flex gap-7 overflow-x-auto px-1">
          {[{ id: "all", title: "All" }, ...groups].map((g) => {
            const active = openTab === g.id;
            return (
              <a
                key={g.id}
                href={g.id === "all" ? "#/settings" : `#/settings/${g.id}`}
                aria-current={active ? "page" : undefined}
                data-testid={`settings-tab-${g.id}`}
                onClick={() => setQuery("")}
                className={cx("shrink-0 border-b-2 pt-1 pb-3 text-sm font-medium whitespace-nowrap transition-colors", active ? "border-accent text-accent" : "border-transparent text-muted hover:text-ink")}
              >
                {g.title}
              </a>
            );
          })}
        </nav>
      </div>

      <label className="relative mb-6 block">
        <span className="sr-only">Search the settings</span>
        <Search className="pointer-events-none absolute top-1/2 left-4 size-[18px] -translate-y-1/2 text-muted" aria-hidden="true" />
        <input
          type="search"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => e.key === "Escape" && setQuery("")}
          placeholder="Search the settings, like token, email or retention"
          data-testid="settings-search"
          className="h-12 w-full rounded-2xl border border-line bg-surface pr-4 pl-11 text-sm outline-none placeholder:text-muted focus:ring-2 focus:ring-accent"
        />
      </label>

      {searching ? (
        <p className="mb-4 px-1 text-sm text-muted" role="status" data-testid="settings-found">
          {visible.length === 0 ? (
            <>
              No setting matches "{query.trim()}".{" "}
              <button type="button" onClick={() => setQuery("")} className="font-medium text-accent hover:underline">
                Show all
              </button>
            </>
          ) : (
            `${visible.length} of ${SETTINGS_SECTIONS.filter(mine).length} settings match, from every group.`
          )}
        </p>
      ) : (
        open && <p className="mb-4 px-1 text-sm text-muted">{open.hint}</p>
      )}

      {heading("account")}
      {section("account", <AccountCard />)}
      {section("api-tokens", <ApiTokensCard />)}

      {heading("workspace")}
      {/* An archive that came in changed what these show: they are made again. */}
      <Fragment key={imports}>
        {section("workspace", <ThisWorkspaceCard />)}
        {section("pause", <PauseCard scope="workspace" />)}
        {section("git", <GitCard />)}
        {section("connections", <ConnectionsCard />)}
        {section("run-history", <RunHistoryCard />)}
      </Fragment>
      {section("archive", <ArchiveCard onImported={() => setImports((n) => n + 1)} />)}

      {heading("members")}
      <Fragment key={`members-${imports}`}>{section("members", <MembersCard />)}</Fragment>
      {section("roles", <RolesCard />)}

      {serverAdmin && (
        <>
          {heading("server")}
          {section("maintenance", <PauseCard scope="server" />)}
          {section("workspaces", <WorkspacesCard />)}
          {section("email", <EmailCard />)}
          {section("run-history-default", <RetentionDefaultCard />)}
          {section("output-storage", <OutputStorageCard />)}

          {heading("access")}
          {section("users", <UsersCard />)}
          {section("tokens", <AllTokensCard />)}
          {section("sign-in", <SignInCard />)}

          {heading("plugins")}
          {section("plugins", <PluginsCard />)}
        </>
      )}
    </>
  );
}
