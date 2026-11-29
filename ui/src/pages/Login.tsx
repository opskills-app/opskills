import { useState, type FormEvent } from "react";
import { Eye, EyeOff, KeyRound, LogIn } from "lucide-react";
import { api, type SignInOptions } from "../api";
import { Button, ErrorNote } from "../components/ui";

export function Logo() {
  return (
    <svg viewBox="0 0 36 36" className="size-11" aria-hidden>
      <path d="M18 2.5l13.4 7.75v15.5L18 33.5 4.6 25.75V10.25z" className="fill-none stroke-ink" strokeWidth="2.6" strokeLinejoin="round" />
      <path d="M12.5 18.2l3.8 3.8 7.4-8" className="fill-none stroke-accent" strokeWidth="3" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

/** Where to get this program's source (AGPL-3.0, section 13). The server sends the exact version's link. */
export const SOURCE_URL = "https://github.com/opskills-app/opskills";

export function SourceLink({ href, className = "" }: { href: string; className?: string }) {
  return (
    <p className={`text-[11px] text-muted ${className}`}>
      <a className="font-medium hover:text-ink" href={href} target="_blank" rel="noreferrer">
        Source code
      </a>{" "}
      · AGPL-3.0 ·{" "}
      <a
        className="hover:text-ink"
        href="https://www.gnu.org/licenses/agpl-3.0.html#section15"
        target="_blank"
        rel="noreferrer"
        title="OpSkills is free software and comes with no warranty, to the extent the law allows. See sections 15 and 16 of the license."
      >
        No warranty
      </a>
    </p>
  );
}

/**
 * Sign-in. Until an admin has replaced the generated password (`setupDone` false), it
 * explains where to find that password; after that it shows nothing about the install.
 */
/** A message the server sent back from a failed provider sign-in, once. */
function providerError(): string | null {
  const params = new URLSearchParams(window.location.search);
  const e = params.get("sign_in_error");
  if (e !== null) window.history.replaceState(null, "", window.location.pathname + window.location.hash);
  return e;
}

export function Login({ onSignedIn, sourceUrl, setupDone, signIn }: { onSignedIn: () => void; sourceUrl: string; setupDone: boolean; signIn: SignInOptions }) {
  const [username, setUsername] = useState(setupDone ? "" : "admin");
  const [password, setPassword] = useState("");
  const [show, setShow] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(providerError);
  const provider = setupDone ? signIn.provider : null;

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      await api.login(username, password);
      onSignedIn();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Sign-in failed.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="flex min-h-full items-center justify-center px-4 py-12">
      <div className="w-full max-w-[420px]">
        <div className="mb-8 flex items-center justify-center gap-3">
          <Logo />
          <span className="text-[30px] leading-none font-semibold tracking-tight">OpSkills</span>
        </div>
        <form onSubmit={submit} className="rounded-[28px] bg-surface p-8 shadow-soft">
          <h1 className="text-[22px] font-semibold tracking-tight">Sign in</h1>
          <p className="mt-1 text-sm text-muted">{setupDone ? "Sign in with your OpSkills account." : "Use the admin account created on first start."}</p>

          {provider && (
            <>
              <a href="/api/v1/auth/oidc/start" className="mt-6 flex h-11 w-full items-center justify-center gap-2 rounded-xl bg-accent text-sm font-medium text-accent-ink shadow-soft hover:opacity-95">
                <KeyRound className="size-4" /> Sign in with {provider}
              </a>
              <p className="mt-5 flex items-center gap-3 text-xs text-muted">
                <span className="h-px flex-1 bg-line" />
                {signIn.passwords === "server_admins" ? "or, for server admins, a password" : "or with a password"}
                <span className="h-px flex-1 bg-line" />
              </p>
            </>
          )}

          <label className="mt-6 block text-sm font-medium" htmlFor="username">
            Username
          </label>
          <input
            id="username"
            autoComplete="username"
            autoFocus={setupDone}
            value={username}
            onChange={(e) => setUsername(e.target.value)}
            className="mt-2 h-11 w-full rounded-xl bg-surface-2 px-4 text-sm outline-none focus:ring-2 focus:ring-accent"
          />

          <label className="mt-4 block text-sm font-medium" htmlFor="password">
            Password
          </label>
          <div className="mt-2 flex h-11 items-center rounded-xl bg-surface-2 pr-2 focus-within:ring-2 focus-within:ring-accent">
            <input
              id="password"
              type={show ? "text" : "password"}
              autoComplete="current-password"
              autoFocus={!setupDone}
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              className="h-full min-w-0 flex-1 bg-transparent px-4 font-mono text-sm outline-none"
            />
            <button type="button" onClick={() => setShow((s) => !s)} className="rounded-lg p-1.5 text-muted hover:text-ink" aria-label={show ? "Hide password" : "Show password"}>
              {show ? <EyeOff className="size-4" /> : <Eye className="size-4" />}
            </button>
          </div>

          {error && (
            <div className="mt-4">
              <ErrorNote>{error}</ErrorNote>
            </div>
          )}

          <Button variant={provider ? "outline" : "primary"} type="submit" disabled={busy || !password} className="mt-6 w-full">
            <LogIn className="size-4" />
            {busy ? "Signing in..." : "Sign in"}
          </Button>
        </form>

        {setupDone ? (
          <p className="mt-6 text-center text-xs text-muted">Forgot your password? Ask an admin to reset it.</p>
        ) : (
          <div className="mt-6 rounded-2xl bg-surface/70 p-5 text-xs leading-relaxed text-muted">
            <p className="font-medium text-ink-2">Where is the password?</p>
            <p className="mt-1">It was printed in the server log, on the first start only:</p>
            <pre className="mt-2 overflow-x-auto rounded-lg bg-surface-2 p-3 font-mono text-[11px] text-ink-2">
              {"docker logs opskills 2>&1 | grep 'Admin password'\nsudo journalctl -u opskills | grep 'Admin password'"}
            </pre>
            <p className="mt-2">
              With Docker, <code className="font-mono text-ink-2">opskills</code> is the container's name. If you named it differently, use that name: <code className="font-mono text-ink-2">docker ps</code> lists them.
            </p>
            <p className="mt-2">
              Nothing printed, or lost it? See{" "}
              <a className="font-medium text-accent" href="https://github.com/opskills-app/opskills/blob/main/docs/install.md#troubleshooting" target="_blank" rel="noreferrer">
                resetting the admin password
              </a>
              .
            </p>
          </div>
        )}
        <SourceLink href={sourceUrl} className="mt-6 text-center" />
      </div>
    </div>
  );
}
