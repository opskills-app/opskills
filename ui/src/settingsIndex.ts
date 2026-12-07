/** What the Settings page holds, by group: its tabs, its search, the address of each
 * card, and the entries the command palette has for them. */

export type SettingsGroupId = "account" | "workspace" | "members" | "server" | "access" | "plugins";

export interface SettingsGroup {
  id: SettingsGroupId;
  title: string;
  /** Shown under the group's name. */
  hint: string;
  /** For server admins only. */
  server?: boolean;
}

export interface SettingsSection {
  /** Its part of the address: #/settings/<group>/<id>. */
  id: string;
  group: SettingsGroupId;
  /** How people call it, in the search and the command palette. */
  title: string;
  /** More words the search finds it by. */
  words: string;
  /** Who has the card: anyone in the workspace, its Admins, or server admins. */
  needs: "anyone" | "admin" | "server";
}

export const SETTINGS_GROUPS: SettingsGroup[] = [
  { id: "account", title: "Account", hint: "Your own password and API tokens." },
  { id: "workspace", title: "Workspace", hint: "This workspace: its name, pausing it, runbooks from Git, plugin connections, how long it keeps runs, and its archive." },
  { id: "members", title: "Members", hint: "Who is in this workspace, and what each role can do." },
  { id: "server", title: "Server", hint: "For the whole server: maintenance, workspaces, email, and where runs and their output are kept.", server: true },
  { id: "access", title: "Users and sign-in", hint: "Everyone who can sign in to this server, their tokens, and single sign-on.", server: true },
  { id: "plugins", title: "Plugins", hint: "Programs that add inventory sources and steps.", server: true },
];

export const SETTINGS_SECTIONS: SettingsSection[] = [
  { id: "account", group: "account", title: "Your account", words: "password change sign out profile name role me", needs: "anyone" },
  { id: "api-tokens", group: "account", title: "API tokens", words: "token bearer automation ci script key osk create revoke expire", needs: "anyone" },

  { id: "workspace", group: "workspace", title: "Workspace name and description", words: "rename name description id this workspace", needs: "anyone" },
  { id: "pause", group: "workspace", title: "Pause this workspace", words: "pause freeze stop hold new runs incident change resume lift", needs: "admin" },
  { id: "git", group: "workspace", title: "Git", words: "runbooks from git repository sync deploy key branch apply webhook", needs: "admin" },
  { id: "connections", group: "workspace", title: "Connections", words: "plugin connection jira servicenow site instance token account sign-in default saved settings credentials", needs: "anyone" },
  { id: "run-history", group: "workspace", title: "Run history", words: "retention keep runs output days delete old history cleanup", needs: "admin" },
  { id: "archive", group: "workspace", title: "Workspace archive", words: "export import download move backup copy another server file passphrase", needs: "admin" },

  { id: "members", group: "members", title: "Members", words: "people users add remove role access who invite", needs: "anyone" },
  { id: "roles", group: "members", title: "Roles", words: "viewer operator editor admin permissions what can do rights", needs: "anyone" },

  { id: "maintenance", group: "server", title: "Maintenance", words: "pause server upgrade stop new runs freeze resume lift", needs: "server" },
  { id: "workspaces", group: "server", title: "Workspaces", words: "add new create delete workspace team separate archive run on the server isolation wall landlock sandbox security", needs: "server" },
  { id: "email", group: "server", title: "Email", words: "smtp mail server sender from notifications test message", needs: "server" },
  { id: "run-history-default", group: "server", title: "Run history default", words: "retention keep runs days default every workspace delete old", needs: "server" },
  { id: "output-storage", group: "server", title: "Output storage", words: "s3 bucket object storage files logs output minio endpoint", needs: "server" },

  { id: "users", group: "access", title: "Users", words: "add user people password reset server admin delete account", needs: "server" },
  { id: "tokens", group: "access", title: "Everyone's API tokens", words: "revoke token all users bearer", needs: "server" },
  { id: "sign-in", group: "access", title: "Sign-in", words: "sso single sign-on oidc openid connect okta entra google keycloak identity provider passwords", needs: "server" },

  { id: "plugins", group: "plugins", title: "Plugins", words: "install upload update remove catalog ansible kubernetes ec2 official custom", needs: "server" },
];

export function settingsGroup(id: string): SettingsGroup | undefined {
  return SETTINGS_GROUPS.find((g) => g.id === id);
}

export function settingsSection(id: string): SettingsSection | undefined {
  return SETTINGS_SECTIONS.find((s) => s.id === id);
}

/** The path of a card, as the router takes it: settings/account/api-tokens. */
export function settingsPath(section: string): string {
  const s = settingsSection(section);
  return s ? `settings/${s.group}/${s.id}` : "settings";
}

/** What an address under #/settings means: a group's tab, and maybe one card in it.
 * `settings/api-tokens` works too, since each card's name is its own. */
export function resolveSettings(first?: string, second?: string): { group: SettingsGroupId | "all"; section?: string } {
  if (!first) return { group: "all" };
  const group = settingsGroup(first);
  if (group) {
    const s = second ? settingsSection(second) : undefined;
    // A card named under the wrong group is still found: its own group wins.
    return s ? { group: s.group, section: s.id } : { group: group.id };
  }
  const s = settingsSection(first);
  return s ? { group: s.group, section: s.id } : { group: "all" };
}

/** Does a card match what someone typed? Every word must be in its name, its group's
 * name, or the words it goes by. */
export function settingsMatch(section: SettingsSection, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return true;
  const text = `${section.title} ${settingsGroup(section.group)?.title ?? ""} ${section.words}`.toLowerCase();
  return words.every((w) => text.includes(w));
}
