// Typed client for the OpSkills /api/v1 HTTP API.

import { useCallback, useEffect, useRef, useState } from "react";

export type RunStatus = "pending" | "queued" | "running" | "waiting" | "succeeded" | "failed" | "cancelled" | "skipped";

/** Writes a file on the step's host. */
export interface CopyStep {
  /** Destination; a relative path is inside the run's working folder. */
  to: string;
  /** File content; {{ ... }} values are filled in as plain text. */
  content?: string;
  /** Or a vault secret the runbook lists. */
  secret?: string;
  /** Octal, like "0644". */
  mode?: string;
}

/** Runs another runbook on the step's host and waits for it. */
export interface CallStep {
  runbook: string;
  inputs: Record<string, string>;
}

/** Waits until people approve the run; asked once per run. */
export interface ApprovalStep {
  message?: string;
  /** People with at least this role may approve; Operator when neither role nor users. */
  role?: Role;
  users?: string[];
  required?: number;
  /** The API also accepts strings like "24h". */
  timeout_seconds?: number | string | null;
  allow_starter?: boolean;
}

export interface Decision {
  user: string;
  approved: boolean;
  comment: string;
  at: number;
}

/** An approval a run asked for. */
export interface Approval {
  step: number;
  name: string;
  message: string;
  host: string;
  asked_at: number;
  deadline: number;
  required: number;
  role?: Role;
  users?: string[];
  allow_starter: boolean;
  decisions: Decision[];
  outcome?: "approved" | "rejected" | "timed_out" | "cancelled";
  decided_at?: number;
}

/** A step that sends an HTTP request from the OpSkills server. */
export interface HttpStep {
  /** GET, HEAD, POST, PUT, PATCH or DELETE. */
  method: string;
  url: string;
  headers?: Record<string, string>;
  body?: string;
  /** Status codes that count as success; any 2xx when empty. */
  expect?: number[];
  follow_redirects?: boolean;
  /** Only in the editor: the header rows as they're typed. Saved as `headers`. */
  header_rows?: [string, string][];
  /** Only in the editor: the expected statuses as they're typed. Saved as `expect`. */
  expect_text?: string;
}

export const HTTP_METHODS = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/** A step an installed plugin provides: the plugin's program does the work, on the OpSkills server. */
export interface PluginStep {
  /** The plugin, like `ansible`. */
  name: string;
  /** Which of its steps, like `playbook`. */
  step: string;
  /** Its settings by key. A secret setting names one of the runbook's secrets. */
  settings?: Record<string, string>;
  /** For a step that reaches hosts through OpSkills: every host of the workspace, not only the step's. */
  all_hosts?: boolean;
  /** The enrolled host the plugin's program runs on, by id; the OpSkills server when left out. */
  on?: string | null;
  /** The workspace's connection it uses, by name; the plugin's default when left out. */
  connection?: string | null;
}

export type ConditionOp = "equals" | "not_equals" | "contains" | "not_contains" | "matches" | "not_matches" | "empty" | "not_empty" | "greater_than" | "less_than";

/** How each comparison reads between its two sides. */
export const CONDITION_OPS: { id: ConditionOp; words: string }[] = [
  { id: "equals", words: "is" },
  { id: "not_equals", words: "is not" },
  { id: "contains", words: "contains" },
  { id: "not_contains", words: "does not contain" },
  { id: "matches", words: "matches" },
  { id: "not_matches", words: "does not match" },
  { id: "empty", words: "is empty" },
  { id: "not_empty", words: "is not empty" },
  { id: "greater_than", words: "is greater than" },
  { id: "less_than", words: "is less than" },
];

/** The states a condition can find another runbook in. */
export const RUNBOOK_STATES = ["running", "succeeded", "failed", "cancelled", "never"] as const;

/** One thing that must hold for a step to run. */
export interface Condition {
  /** Text with `{{ }}` references; an output or shared value nobody set is empty. */
  value?: string;
  /** Instead of a value: the slug of a runbook of this workspace, whose state is compared. */
  runbook?: string;
  op: ConditionOp;
  /** The other side; not used by empty and not_empty. */
  to?: string;
}

/** A condition in words, as written: `{{ inputs.env }} is prod`. */
export function conditionWords(c: Condition): string {
  const subject = c.runbook !== undefined ? `the state of the runbook ${c.runbook}` : (c.value ?? "");
  const words = CONDITION_OPS.find((o) => o.id === c.op)?.words ?? c.op;
  return c.op === "empty" || c.op === "not_empty" ? `${subject} ${words}` : `${subject} ${words} ${c.to ?? ""}`;
}

/** A step that ends its host's steps, or the whole run, early. */
export interface EndStep {
  status?: "succeeded" | "failed";
  message?: string;
  /** `host` (the default): only this host stops. `run`: nothing more starts anywhere. */
  scope?: "host" | "run";
}

/** A value taken from what a command printed. */
export interface Capture {
  name: string;
  /** The first match in the output: its first group, or all of it. */
  regex?: string;
  /** A place in the standard output read as JSON, like `items.0.id`. */
  json?: string;
  /** Share it with every host of the run instead of setting a step output. */
  shared?: boolean;
}

/** Which of a step's lines are quiet: kept, but folded away unless the step fails. */
export type Quiet = "all" | "matching" | "not_matching";
export const HIGHLIGHT_COLORS = ["amber", "red", "green", "blue", "purple"] as const;
export type HighlightColor = (typeof HIGHLIGHT_COLORS)[number];
/** Text to pick out in the output: the match, or only its groups. */
export interface Highlight {
  pattern: string;
  color?: HighlightColor;
}
export const VIEW_KINDS = ["json", "csv", "keyvalue", "markdown"] as const;
export type ViewKind = (typeof VIEW_KINDS)[number];
export const VIEW_WORDS: Record<ViewKind, string> = { json: "JSON", csv: "a table (CSV)", keyvalue: "key=value lines", markdown: "Markdown" };
/** How a step's output is shown. */
export interface OutputOptions {
  quiet?: Quiet;
  quiet_pattern?: string;
  highlight?: Highlight[];
  /** Everything the step prints is one block of this kind. */
  view?: ViewKind;
}

/** A step's output options in words, for the runbook's page. */
export function outputWords(o: OutputOptions): string[] {
  const words: string[] = [];
  if (o.quiet === "all") words.push("quiet unless it fails");
  if (o.quiet === "matching") words.push(`lines matching ${o.quiet_pattern} are quiet`);
  if (o.quiet === "not_matching") words.push(`only lines matching ${o.quiet_pattern} show`);
  if (o.view) words.push(`shown as ${VIEW_WORDS[o.view]}`);
  if (o.highlight?.length) words.push(`${o.highlight.length} highlight${o.highlight.length === 1 ? "" : "s"}`);
  return words;
}

export type StepKind = "run" | "copy" | "call" | "http" | "approval" | "plugin" | "refresh" | "end";

export function stepKind(s: { copy?: CopyStep; call?: CallStep; approval?: ApprovalStep; http?: HttpStep; plugin?: PluginStep; end?: EndStep; refresh?: RefreshStep }): StepKind {
  return s.copy ? "copy" : s.call ? "call" : s.approval ? "approval" : s.http ? "http" : s.plugin ? "plugin" : s.end ? "end" : s.refresh ? "refresh" : "run";
}

/** A step that refreshes inventory sources, once for the run. */
export interface RefreshStep {
  /** The workspace's sources by name; every source that is on when left out. */
  sources?: string[];
  /** The editor's own: the names as typed, until the runbook is saved. */
  sources_text?: string;
}

/** What a refresh step does, in words. */
export function refreshWords(r: RefreshStep): string {
  const names = r.sources ?? [];
  return names.length === 0 ? "Refreshes every inventory source of the workspace" : `Refreshes the inventory source${names.length === 1 ? "" : "s"} ${names.join(", ")}`;
}

/** The id later steps read a step's outputs by: its own, or one made from its name. */
export function stepId(step: { id?: string; name: string }, index: number): string {
  if (step.id?.trim()) return step.id.trim();
  let out = "";
  for (const c of step.name.trim()) {
    if (/[A-Za-z0-9]/.test(c)) out += c.toLowerCase();
    else if (out && !out.endsWith("_")) out += "_";
  }
  return out.slice(0, 40).replace(/_+$/, "") || `step_${index + 1}`;
}

export interface Step {
  /** What later steps call this step when they read its outputs; made from the name when left out. */
  id?: string;
  name: string;
  /** The shell command; empty for the other kinds of step. */
  run: string;
  copy?: CopyStep;
  call?: CallStep;
  approval?: ApprovalStep;
  http?: HttpStep;
  plugin?: PluginStep;
  end?: EndStep;
  refresh?: RefreshStep;
  /** The step runs only when all of these hold; otherwise it is skipped. */
  when?: Condition[];
  /** Outputs taken from what a command step printed. */
  capture?: Capture[];
  /** How the step's output is shown: quiet lines, highlights, a view. */
  output?: OutputOptions;
  /** Overrides the runbook's step timeout. The API also accepts strings like "10m". */
  timeout_seconds?: number | string | null;
  /** Further tries after a failure, 0 to 10. */
  retries?: number;
  /** Wait between tries. The API also accepts strings like "30s". */
  retry_delay_seconds?: number | string;
  /** A failure is recorded but the run goes on. */
  continue_on_error?: boolean;
}

export type InputKind = "text" | "number" | "boolean" | "choice" | "secret" | "file";

/** A file a run was given for a file input. */
export interface RunFile {
  input: string;
  name: string;
  size: number;
  sha256: string;
}

/** A file uploaded for a run: its `id` is the value to give for the file input. */
export interface UploadedFile {
  id: string;
  name: string;
  size: number;
  sha256: string;
  expires_at: number;
}

/** A value filled in when starting a run. */
export interface InputDef {
  name: string;
  label: string;
  description: string;
  type: InputKind;
  required: boolean;
  default: string | null;
  choices: string[];
  pattern: string | null;
}

/** What a run does after a step fails. */
export type FailurePolicy = "stop" | "finish_then_fail";

export interface OutputLimit {
  lines: number;
  action: "truncate" | "fail";
}

export const MAX_OUTPUT_LINES = 20000;

/** How a run spreads over its hosts. */
export interface Rollout {
  mode: "sequential" | "parallel" | "batches" | "tiers";
  /** Parallel and tiers: most hosts at once; 0 means all (of a tier). */
  max_parallel?: number;
  /** Batches: a number of hosts, or a percentage like "25%". */
  batch_size?: number | string;
  /** Hosts that run first, on their own. */
  canary?: number;
  /** Wait after the canary and between batches. The API also accepts "30s". */
  pause_seconds?: number | string;
  /** Unset: follows the runbook's "when a step fails" setting. */
  on_host_failure?: "stop" | "continue";
  /** The hosts run in the order of this attribute's value, or of their `name`. */
  order_by?: string;
  order?: "ascending" | "descending";
}

/** When a runbook runs by itself: a cron expression in a time zone, or once. */
export interface Schedule {
  id: string;
  name: string;
  cron?: string;
  /** Once: epoch milliseconds. */
  at?: number;
  timezone: string;
  enabled: boolean;
  inputs: Record<string, string>;
}

export type NotifyEvent = "started" | "succeeded" | "failed" | "slow" | "waiting";

/** Tell people about runs: by email, with a JSON POST to a webhook URL, or through a plugin. */
export interface Notification {
  id: string;
  on: NotifyEvent[];
  slow_after_seconds?: number;
  email?: string[];
  webhook?: string;
  /** Values may use {{ secrets.NAME }}. */
  headers?: { name: string; value: string }[];
  auth?: WebhookAuth;
  /** A JSON body to send instead of the default one, with {{ ... }} placeholders. */
  body?: string;
  /** Or one of a plugin's notifications. */
  plugin?: PluginNotify;
  enabled: boolean;
}

/** A notification a plugin sends: which one, its connection and its settings. */
export interface PluginNotify {
  name: string;
  notify: string;
  /** Left out, the plugin's default connection. */
  connection?: string;
  /** Text values may use the placeholders a custom body can; a secret setting names one of the runbook's secrets. */
  settings?: Record<string, string>;
}

export type WebhookAuth = { type: "bearer"; secret: string } | { type: "basic"; username: string; secret: string };

/** Settings > Users and sign-in > Sign-in: one OIDC provider. */
export interface OidcSettings {
  enabled: boolean;
  label: string;
  issuer: string;
  client_id: string;
  /** A shared secret, like shared/oidc/CLIENT_SECRET. */
  client_secret: string;
  link_by_email: boolean;
  create_accounts: boolean;
  allowed_domains: string[];
  trust_unverified_email: boolean;
}

export interface SignInSettings {
  oidc: OidcSettings | null;
  passwords_for_server_admins_only: boolean;
}

/** What the sign-in page offers, from /system. */
export interface SignInOptions {
  provider: string | null;
  passwords: "everyone" | "server_admins";
}

/** SMTP settings made on the Settings page; the password is a vault secret. */
export interface EmailSettings {
  smtp_host: string;
  smtp_port: number;
  security: "starttls" | "tls" | "none";
  username?: string;
  password_secret?: string;
  from: string;
}

export type EmailSource = "config" | "settings" | "off";

/** How one notification about a run went. */
export interface Notice {
  at: number;
  event: NotifyEvent;
  target: string;
  ok: boolean;
  error?: string;
  /** What a plugin said it did, like "Created ACME-123". */
  message?: string;
}

export interface ScheduleStatus {
  id: string;
  next: number[];
  last_fired_at: number | null;
  last_run_id: string | null;
  last_error: string | null;
}

export const defaultRollout: Rollout = { mode: "sequential", max_parallel: 0, canary: 0, pause_seconds: 0 };

/** Where a runbook runs. All empty: on the OpSkills server. */
export interface Targets {
  hosts: string[];
  tags: string[];
  /** A host filter expression, like "tags:web !name:db-*". */
  filter?: string;
  /** Each run goes to this many of those hosts, chosen by chance. */
  pick?: number;
}

export const LOCAL_HOST_ID = "local";

export function runsOnServer(t: Targets | undefined) {
  return !t || (t.hosts.length === 0 && t.tags.length === 0 && !t.filter?.trim());
}

export interface Runbook {
  id: string;
  workspace: string;
  /** What its file is called and how an import finds it again; unique in the workspace. */
  slug: string;
  /** Set when it comes from the workspace's Git repository: it is changed there, not here. */
  git?: { file: string };
  name: string;
  description: string;
  tags: string[];
  inputs: InputDef[];
  steps: Step[];
  on_step_failure: FailurePolicy;
  output_limit: OutputLimit;
  /** stderr goes into stdout, so lines keep their exact order. */
  exact_order?: boolean;
  /** Regular expressions whose matches are hidden in output. */
  mask?: string[];
  /** Text to pick out in every step's output. */
  highlight?: Highlight[];
  rollout: Rollout;
  schedules: Schedule[];
  notifications?: Notification[];
  secrets: string[];
  targets: Targets;
  timeout_seconds: number;
  /** The longest a whole run may take, in seconds; no limit when left out. */
  run_timeout_seconds?: number;
  /** Off: nothing starts it. */
  enabled?: boolean;
  /** A start while a run of it is still going is refused. */
  one_at_a_time?: boolean;
  created_at: number;
  updated_at: number;
}

export interface RunbookInput {
  /** Left out, a new runbook's slug comes from its name and an existing one keeps its slug. */
  slug?: string;
  name: string;
  description: string;
  tags: string[];
  inputs?: InputDef[];
  steps: Step[];
  on_step_failure?: FailurePolicy;
  output_limit?: OutputLimit;
  exact_order?: boolean;
  mask?: string[];
  /** Text to pick out in every step's output. */
  highlight?: Highlight[];
  rollout?: Rollout;
  schedules?: Schedule[];
  notifications?: Notification[];
  secrets: string[];
  targets: Targets;
  /** Seconds, or a duration string like "10m". */
  timeout_seconds?: number | string;
  /** The longest a whole run may take: seconds, or a duration string like "2h". */
  run_timeout_seconds?: number | string | null;
  enabled?: boolean;
  one_at_a_time?: boolean;
}

/** A command to run now, without a runbook. */
export interface AdhocInput {
  command: string;
  /** What the run is called in the history; the command's first line when left out. */
  name?: string;
  targets?: Targets;
  timeout_seconds?: number | string;
  run_timeout_seconds?: number | string;
  rollout?: Rollout;
  secrets?: string[];
}

export interface Host {
  id: string;
  name: string;
  /** The workspaces it's in that you can see. */
  workspaces: string[];
  /** It's also in workspaces you don't belong to. */
  shared_elsewhere?: boolean;
  hostname: string;
  os: string;
  arch: string;
  agent_version: string;
  tags: string[];
  enrolled_at: number;
  last_seen: number;
  online: boolean;
  builtin: boolean;
  used_by: { id: string; name: string }[];
  /** Attributes like env or region, from an Admin and inventory sources. */
  attributes?: Record<string, string>;
  /** How runs reach it: the agent, SSH (its source's settings), or "listed" when nothing can yet. */
  reach: "agent" | "ssh" | "listed";
  /** For a host reached over SSH. */
  ssh?: HostSshView;
  /** Inventory sources that list it. */
  sources: { id: string; name: string }[];
  /** Tags it has from the workspace's tag rules (also in tags). */
  rule_tags: string[];
  /** A source that lists it failed its last refresh. */
  stale: boolean;
  /** What an Admin set on an enrolled host, without what sources and rules add. */
  own_tags: string[];
  own_attributes: Record<string, string>;
}

export interface HostSshView {
  address: string;
  port: number;
  user: string;
  auth: "key" | "password";
  /** Steps run as root with sudo. */
  sudo: boolean;
  /** The jump host the connection goes through, as `user@host`, when its source names one. */
  jump?: string | null;
  /** Pinned host key fingerprints; empty until the first connection. */
  fingerprints: string[];
  pinned_at: number | null;
  pinned_by: string | null;
  /** When a connection found a different host key; cleared when an Admin accepts one. */
  key_changed_at: number | null;
  last_ok: number | null;
  last_error: string | null;
}

/** A source's SSH settings: its hosts without the agent are reached over SSH. */
export interface SourceSsh {
  user: string;
  port: number;
  auth: "key" | "password";
  /** Vault secret with the private key or password. */
  secret: string;
  sudo: boolean;
  /** Reach the hosts through this host. */
  jump?: SshJump | null;
}

/** A jump host: OpSkills connects to it, and through it to a source's hosts. */
export interface SshJump {
  host: string;
  port?: number;
  user?: string;
  /** Vault secret with the private key that signs in to the jump host. */
  secret: string;
  /** Its public keys or their fingerprints; when given, the first connection must match one. */
  host_keys?: string[];
}

/** A host as an inventory source lists it. */
export interface SourceHost {
  name: string;
  hostname?: string;
  tags?: string[];
  attributes?: Record<string, string>;
  ssh?: { user?: string; port?: number; host_keys?: string[] };
}

export type SourceKind =
  | { type: "static"; hosts: SourceHost[] }
  | { type: "url"; url: string; header?: string | null; secret?: string | null }
  | { type: "program"; command: string; args?: string[]; config?: Record<string, string>; secrets?: string[] }
  | { type: "plugin"; plugin: string; source?: string | null; settings?: Record<string, string>; connection?: string | null };

/** A setting a plugin asks for, from its manifest. */
export interface PluginSettingDef {
  key: string;
  label: string;
  type: "text" | "number" | "boolean" | "choice" | "list" | "secret" | "block";
  required?: boolean;
  default?: string;
  choices?: string[];
  help?: string;
}

/** One thing a plugin provides: an inventory source, a runbook step or a notification. */
export interface Provided {
  type: "inventory" | "step" | "notification";
  name: string;
  title: string;
  description?: string;
  /** For a step: once for each host, once for the hosts that go together, or once for the whole run. */
  scope?: "host" | "group" | "run";
  /** For a step: it runs commands on its hosts through OpSkills. */
  bridge?: boolean;
  settings: PluginSettingDef[];
}

/** What a plugin's connection holds: where and as whom it works, saved once per workspace. */
export interface ConnectionSpec {
  /** What a connection of the plugin is, like "Jira site". */
  title?: string;
  description?: string;
  /** The plugin can check a saved connection. */
  check?: string[];
  settings: PluginSettingDef[];
}

/** A plugin's connection in a workspace. */
export interface Connection {
  workspace: string;
  name: string;
  plugin: string;
  description?: string;
  settings: Record<string, string>;
  /** The one the plugin's steps and sources use when they name none. */
  default: boolean;
  created_at: number;
  updated_at: number;
  updated_by?: string | null;
  /** The plugin's title, or null when it isn't installed any more. */
  plugin_title: string | null;
  /** What a connection of the plugin is, like "Jira site". */
  what: string | null;
  can_check: boolean;
  /** The runbooks and inventory sources that rely on it, in words. */
  used_by: string[];
}

export interface ConnectionInput {
  name?: string;
  plugin?: string;
  description?: string;
  settings: Record<string, string>;
  default?: boolean;
}

/** An installed plugin a source can use. */
export interface AvailablePlugin {
  name: string;
  title: string;
  version: string;
  description: string;
  homepage?: string | null;
  settings: PluginSettingDef[];
  provides: Provided[];
  connection?: ConnectionSpec | null;
}

/** A group of runbook templates. */
export interface TemplateCategory {
  id: string;
  title: string;
  description: string;
}

/** A runbook template, as the gallery shows it. */
export interface RunbookTemplate {
  id: string;
  category: string;
  name: string;
  description: string;
  tags: string[];
  inputs: InputDef[];
  steps: Step[];
}

/** The templates the signed catalog offers this server. */
export interface RunbookTemplates {
  version: string | null;
  /** Where the release notes of this version are. */
  notes: string | null;
  categories: TemplateCategory[];
  templates: RunbookTemplate[];
  /** Why the templates are old or missing, when the catalog couldn't be read. */
  problem: string | null;
}

/** A template as a runbook of this workspace would be, not saved. */
export interface RunbookTemplateDraft {
  id: string;
  category: string;
  version: string;
  runbook: Omit<Runbook, "id" | "slug" | "workspace" | "created_at" | "updated_at" | "git">;
  /** Its runbook file, as it was written. */
  file: string;
}

/** An installed plugin with the steps it provides. */
export interface StepPlugin {
  name: string;
  title: string;
  version: string;
  description: string;
  homepage?: string | null;
  steps: Provided[];
  connection?: ConnectionSpec | null;
}

/** An installed plugin that sends notifications, for the runbook editor. */
export interface NotificationPlugin {
  name: string;
  title: string;
  version: string;
  description: string;
  homepage?: string | null;
  notifications: Provided[];
  connection?: ConnectionSpec | null;
}

export interface InstalledPlugin {
  name: string;
  title: string;
  version: string;
  description: string;
  license?: string | null;
  homepage?: string | null;
  /** official: from the signed catalog; custom: an upload a server admin confirmed; folder: plugins.dir. */
  origin: "official" | "custom" | "folder";
  installed_at: number | null;
  installed_by: string | null;
  /** The inventory sources and runbooks that use it. */
  used_by: { workspace: string; source?: string; runbook?: string }[];
  provides: { type: "inventory" | "step" | "notification"; name: string; title: string }[];
  /** The workspaces' connections for it, as "name (workspace)". */
  connections?: string[];
  /** A newer catalog version that runs on this server. */
  update: string | null;
}

export interface CatalogPlugin {
  name: string;
  title: string;
  type: string;
  description: string;
  license: string;
  homepage: string;
  /** The newest version that runs on this server, or null. */
  version: string | null;
  notes: string | null;
  newest: { version: string; min_opskills: string } | null;
}

export interface PluginsOverview {
  platform: string;
  opskills: string;
  installed: InstalledPlugin[];
  catalog: CatalogPlugin[] | null;
  catalog_error: string | null;
  catalog_url: string;
}

export type SourceInput = SourceKind & { name: string; interval_seconds?: number; enabled?: boolean; ssh?: SourceSsh | null };

export type InventorySource = SourceKind & {
  id: string;
  workspace: string;
  name: string;
  interval_seconds: number;
  enabled: boolean;
  created_at: number;
  updated_at: number;
  updated_by?: string | null;
  ssh?: SourceSsh | null;
  state: {
    last_attempt: number | null;
    last_success: number | null;
    error: string | null;
    host_count: number;
    /** The host keys pinned for the source's jump host, when it has one. */
    jump_keys?: { pinned: string[]; pinned_at: number | null; pinned_by: string | null };
  };
  hosts?: (SourceHost & { id: string; first_seen: number })[];
};

/** Hosts matching the filter get the tags. */
export interface TagRule {
  filter: string;
  tags: string[];
}

export interface AgentPackage {
  format: "deb" | "rpm";
  arch: "amd64" | "arm64";
  file: string;
  bundled: boolean;
}

export type SecretKind = "password" | "token" | "ssh_key" | "certificate" | "other";

/** A secret of the workspace, by full name (`prod/db/DB_PASSWORD`), or a shared secret it can use (`shared/<path>`). */
export interface Secret {
  name: string;
  workspace?: string;
  kind: SecretKind;
  description: string;
  created_at: number;
  updated_at: number;
  updated_by?: string;
  /** Managed by server admins; usable here as `shared/<path>`. */
  shared: boolean;
  /** Its name came with a workspace archive and it has no value yet. */
  needs_value?: boolean;
  used_by: { id: string; name: string }[];
}

/** A shared secret, as server admins see it. */
export interface SharedSecret {
  name: string;
  kind: SecretKind;
  description: string;
  all_workspaces: boolean;
  workspaces: string[];
  created_at: number;
  updated_at: number;
  updated_by?: string;
  used_by: { id: string; name: string; workspace: string }[];
  /** It's the email password (Settings > Server > Email). */
  email_password: boolean;
}

/** How runbooks name a shared secret: `shared/<path>`. */
export const SHARED_PREFIX = "shared/";

/** The environment variable a secret becomes: the last part of its name. */
export const secretEnvName = (reference: string) => reference.slice(reference.lastIndexOf("/") + 1);

/** A secret's full name in a URL, one segment per folder. */
const secretPath = (name: string) => name.split("/").map(encodeURIComponent).join("/");

export interface StepResult {
  name: string;
  run: string;
  host_id: string;
  host_name: string;
  status: RunStatus;
  exit_code: number | null;
  started_at: number | null;
  finished_at: number | null;
  timeout_seconds?: number;
  retries?: number;
  retry_delay_seconds?: number;
  continue_on_error?: boolean;
  /** How many times the step was started. */
  attempts?: number;
  copy?: CopyStep;
  call?: CallStep;
  approval?: ApprovalStep;
  http?: HttpStep;
  plugin?: PluginStep;
  refresh?: RefreshStep;
  /** The version of the plugin that ran the step. */
  plugin_version?: string;
  /** The run a call step started. */
  child_run_id?: string;
  /** The step's id, for `{{ steps.<id>.outputs.<name> }}`. */
  id?: string;
  /** What the step handed on to later steps, with secrets hidden. */
  outputs?: Record<string, string>;
  end?: EndStep;
  when?: Condition[];
  capture?: Capture[];
  output?: OutputOptions;
  /** Why its conditions skipped it, or what a step that ends the run said. */
  message?: string;
}

/** Shown in place of a secret value. */
export const MASK = "••••••";

export interface Run {
  id: string;
  workspace: string;
  runbook_id: string;
  runbook_name: string;
  status: RunStatus;
  trigger: string;
  started_by: string;
  created_at: number;
  started_at: number | null;
  finished_at: number | null;
  timeout_seconds: number;
  /** The limit for the whole run, in seconds, if it has one. */
  run_timeout_seconds?: number;
  /** Set for a command run without a runbook: where it was aimed. */
  adhoc?: { targets: Targets };
  secrets: string[];
  /** Input values the run started with; secret ones are masked. */
  inputs?: Record<string, string>;
  on_step_failure?: FailurePolicy;
  output_limit?: OutputLimit;
  exact_order?: boolean;
  mask?: string[];
  /** Text to pick out in every step's output. */
  highlight?: Highlight[];
  rollout?: Rollout;
  hosts: { id: string; name: string; attributes?: Record<string, string> }[];
  /** Targeted hosts left out because nothing can reach them yet. */
  skipped_hosts?: string[];
  /** Targeted hosts this run left out because its targets pick only some, by chance. */
  not_picked?: string[];
  /** The files the run was given; the files themselves go when the run ends. */
  files?: RunFile[];
  steps: StepResult[];
  error: string | null;
  log_lines: number;
  /** Set when a call step in another run started this one. */
  parent?: { run_id: string; runbook_name: string; step: number };
  depth?: number;
  /** The run whose unfinished hosts this run retries. */
  retry_of?: string;
  /** When the retention policy removed this run's output; the run itself is kept. */
  output_removed_at?: number;
  /** Who started it (also through a token, retry or call); none for schedules and webhooks. */
  starter?: string;
  approvals?: Approval[];
  /** Values its steps shared between hosts, with secrets hidden. */
  shared?: Record<string, string>;
  /** Set when a step ended the whole run early. */
  ended?: { step: string; host: string; status: "succeeded" | "failed"; message?: string };
}

/** An inbound webhook: a secret URL that starts a run of one runbook. */
export interface Webhook {
  id: string;
  runbook_id: string;
  name: string;
  enabled: boolean;
  /** Runbook input name to a dotted path in the JSON body. */
  inputs: Record<string, string>;
  signed: boolean;
  created_at: number;
  deliveries: { at: number; status: number; run_id: string | null; error: string | null }[];
}

export interface WebhookInput {
  name: string;
  enabled: boolean;
  inputs: Record<string, string>;
  signed: boolean;
}

/** An API token for automation. Its value is shown only once, when it's created. */
/** One change in the audit log. */
export interface AuditEvent {
  id: string;
  at: number;
  actor: string;
  via?: string;
  action: string;
  workspace?: string;
  target?: { kind: string; id: string; name: string };
  detail?: string;
}

export interface AuditPage {
  events: AuditEvent[];
  next: string | null;
  retention_days: number;
}

/** What a user may do in a workspace; each role includes the ones before it. */
export type Role = "viewer" | "operator" | "editor" | "admin";
export const ROLES: Role[] = ["viewer", "operator", "editor", "admin"];

/** A workspace you can see, with your role in it. */
export interface MyWorkspace {
  slug: string;
  name: string;
  role: Role;
  /** Its runs may use the OpSkills server: steps and commands there, plugin steps without a host. */
  run_on_server: boolean;
}

/** The signed-in user. */
export interface Me {
  user: string;
  /** Server admins manage accounts, workspaces, email and everyone's tokens, and are Admin everywhere. */
  admin: boolean;
  workspaces: MyWorkspace[];
  token: string | null;
  must_change_password: boolean;
  email?: string | null;
  /** False for accounts that sign in only with the provider. */
  password: boolean;
  /** The provider's label, when this account is linked to it. */
  signs_in_with: string | null;
}

export interface Workspace {
  slug: string;
  name: string;
  description: string;
  created_at: number;
  role?: Role;
  tag_rules?: TagRule[];
  /** Null: the server's default. */
  retention?: Retention | null;
  /** Its runs may use the OpSkills server. Only server admins change it. */
  run_on_server: boolean;
}

/** Whether what the server starts for workspaces is walled off from its data. */
export interface Isolation {
  mode: "auto" | "required" | "off";
  walled: boolean;
  /** Required, and the wall can't be made: such processes are refused. */
  refused: boolean;
  detail: string;
}

/** How long runs are kept; days count from when a run ended. */
export interface Retention {
  /** Remove runs older than this; null keeps them. */
  runs_days: number | null;
  /** Remove only their output sooner; null keeps it as long as the run. */
  output_days: number | null;
  /** Always keep the newest this many runs of each runbook. */
  keep_last: number;
}

export interface RunFilter {
  runbookId?: string;
  status?: string;
  trigger?: string;
  user?: string;
  host?: string;
  since?: string;
  until?: string;
  q?: string;
}

export interface RunStats {
  total: number;
  by_status: Record<RunStatus, number>;
  success_rate: number | null;
  duration: { average_ms: number; median_ms: number; p95_ms: number; longest_ms: number; longest_run: string } | null;
  days: { date: string; total: number; succeeded: number; failed: number; cancelled: number }[];
}

export interface RunHistory {
  runs: number;
  runs_bytes: number;
  output_lines: number;
  output_bytes: number;
  outputs_removed: number;
  oldest_run_at: number | null;
  retention: Retention | null;
  default: Retention | null;
  effective: Retention | null;
  last_purge: { at: number; runs_removed: number; outputs_removed: number } | null;
}

/** An S3-compatible bucket for ended runs' output. */
export interface S3Settings {
  endpoint: string;
  region: string;
  bucket: string;
  prefix: string;
  path_style: boolean;
  /** Secret names, like shared/s3/ACCESS_KEY_ID. */
  access_key_secret: string;
  secret_key_secret: string;
}

/** New runs are paused: for the whole server, or for one workspace. */
export interface Pause {
  /** For people: why, and what to expect. May be empty. */
  message: string;
  /** Who paused. */
  by: string;
  at: number;
  /** When new runs resume by themselves; left out, someone resumes. */
  until?: number;
}

/** Runs going now, by what they are doing. */
export interface RunCounts {
  running: number;
  queued: number;
  waiting: number;
}

/** What a pause request may say. */
export interface PauseInput {
  message?: string;
  /** Epoch milliseconds. */
  until?: number;
  /** Seconds from now, or text like "30m". */
  for_seconds?: number | string;
}

export interface ServerPause {
  pause: Pause | null;
  runs: RunCounts;
  paused_workspaces: number;
}

export interface WorkspacePause {
  pause: Pause | null;
  /** The server-wide pause, which holds this workspace too. */
  server: Pause | null;
  runs: RunCounts;
}

/** Tells the banner that a pause was set or lifted in this window. */
export const PAUSE_CHANGED_EVENT = "opskills:pause-changed";

export interface OutputStorageState {
  s3: S3Settings | null;
  runs: { going: number; file: number; s3: number };
  bytes: { file: number; s3: number };
  pending_uploads: number;
  last_error: { at: number; error: string } | null;
}

function runQuery(f: RunFilter): URLSearchParams {
  const q = new URLSearchParams();
  const set = (k: string, v?: string) => v && q.set(k, v);
  set("runbook_id", f.runbookId);
  set("status", f.status);
  set("trigger", f.trigger);
  set("user", f.user);
  set("host", f.host);
  set("since", f.since);
  set("until", f.until);
  set("q", f.q);
  return q;
}

export interface User {
  name: string;
  admin: boolean;
  /** Role per workspace id. */
  workspaces: Record<string, Role>;
  created_at: number;
  must_change_password: boolean;
  last_sign_in_at: number | null;
  password_changed_at: number | null;
  /** Links the account to the sign-in provider on its first sign-in there. */
  email?: string;
  /** The provider account it signs in with, once linked. */
  oidc?: { issuer: string; subject: string };
}

export interface ApiToken {
  id: string;
  name: string;
  user: string;
  created_at: number;
  expires_at: number | null;
  last_used_at: number | null;
}

export interface LogLine {
  seq: number;
  ts: number;
  step: number;
  host: string;
  stream: "stdout" | "stderr" | "system";
  line: string;
  /** One of its step's quiet lines. */
  quiet?: boolean;
  /** Stretches to highlight: start, end (as JavaScript counts) and color. */
  marks?: [number, number, HighlightColor][];
  /** The line is part of a block drawn as this. */
  view?: ViewKind;
  /** Which block: the number of the line that opened it. */
  block?: number;
}

/** What happens, or would happen, to one runbook of an import. */
export interface ImportItem {
  /** The file it came from. */
  file: string;
  slug?: string;
  name?: string;
  id?: string;
  /** From Git also `turn_off` and `delete`, for a runbook whose file is gone. */
  action: "create" | "update" | "unchanged" | "refuse" | "turn_off" | "delete";
  /** Why it is refused. */
  problems: string[];
  notes: string[];
  /** For an update: what changes in its file, as a unified diff. */
  diff?: string;
}

export interface ImportReport {
  check: boolean;
  applied: boolean;
  created: number;
  updated: number;
  unchanged: number;
  refused: number;
  /** Runbooks switched off or deleted because their file is gone; only from Git. */
  removed: number;
  runbooks: ImportItem[];
}

/** What happens, or would happen, to one thing a workspace archive brings. */
export interface ArchivePart {
  /** A source's or a webhook's name, an account, a secret's full name. */
  name: string;
  /** The archive's file it is in, when it has one of its own. */
  file?: string;
  /** For a webhook: the slug of the runbook it starts. */
  runbook?: string;
  /** For a member: the role the archive gives. */
  role?: Role;
  action: "create" | "update" | "unchanged" | "refuse" | "add" | "change" | "skip" | "fill" | "missing";
  /** For a secret: it is, or will be, a name without a value. */
  needs_value?: boolean;
  problems: string[];
  notes: string[];
  diff?: string;
  /** For a webhook the import made: the end of its address, given this once. */
  token?: string;
  signing_secret?: string;
}

/** What an archive would do, or did, part by part. */
export interface ArchiveReport {
  check: boolean;
  applied: boolean;
  /** What the archive says about itself. */
  archive: {
    workspace: string;
    name: string;
    version: string;
    exported_at: string;
    contains: { runbooks: number; inventory_sources: number; webhooks: number; members: number; secrets: number; connections?: number; secret_values: boolean };
    /** Whether it carries the vault's values, and whether the passphrase given opened them. */
    secret_values: boolean;
    secret_values_opened: boolean;
  };
  workspace: { slug: string; name: string; action: "create" | "update" | "unchanged" | "refuse"; problems: string[]; notes: string[]; diff?: string };
  runbooks: ImportReport;
  inventory_sources: ArchivePart[];
  webhooks: ArchivePart[];
  members: ArchivePart[];
  secrets: ArchivePart[];
  /** Shared secrets the workspace uses that this server doesn't have for it. */
  shared_secrets: ArchivePart[];
  /** Plugin connections, known by their name. */
  connections: ArchivePart[];
  /** How many things have a problem; with any, nothing is imported. */
  refused: number;
}

/** Where an archive goes: into a workspace that is there, or into a new one. */
export type ArchiveTarget = { into: string } | { slug: string; name: string };

/** A file's bytes as base64, in pieces small enough for any browser. */
function base64(bytes: Uint8Array): string {
  let binary = "";
  for (let i = 0; i < bytes.length; i += 0x8000) binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

/** A request whose answer is a file to save. */
async function requestFile(method: string, path: string, body?: unknown): Promise<{ name: string; blob: Blob }> {
  const headers: Record<string, string> = {};
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET") headers["X-OpSkills-Request"] = "1";
  const res = await fetch(`/api/v1${path}`, { method, credentials: "same-origin", headers, body: body === undefined ? undefined : JSON.stringify(body) });
  if (res.status === 401) window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
  if (!res.ok) {
    let detail = res.statusText || "Request failed";
    try {
      detail = (await res.json()).detail ?? detail;
    } catch {
      /* not JSON */
    }
    throw new ApiError(res.status, detail);
  }
  const name = /filename="([^"]+)"/.exec(res.headers.get("Content-Disposition") ?? "")?.[1] ?? "workspace.tar.gz";
  return { name, blob: await res.blob() };
}

/** How OpSkills signs in to a workspace's Git repository; the secret is a vault name. */
export type GitAuth = { type: "none" } | { type: "token"; username: string; secret: string } | { type: "ssh_key"; secret: string };

/** Where a workspace's runbook files come from, and what is done with them. */
export interface GitSync {
  repository: string;
  branch: string;
  /** The folder of the repository that holds the runbook files; empty for all of it. */
  folder: string;
  auth: GitAuth;
  /** Apply what a fetch finds by itself; off, a person applies. */
  automatic: boolean;
  /** Run the schedules the files have; off, they are held off in this workspace. */
  enable_schedules: boolean;
  /** What happens to a runbook whose file is gone. */
  removed: "turn_off" | "delete";
}

export interface GitCommit {
  sha: string;
  author: string;
  subject: string;
  time: number;
}

export interface GitPending {
  created: number;
  updated: number;
  removed: number;
  refused: number;
}

export interface GitStatus {
  settings: GitSync | null;
  state: {
    checked_at: number | null;
    /** The branch's newest commit at the last fetch that worked. */
    commit: GitCommit | null;
    /** Why the last fetch failed. */
    error: string | null;
    /** The commit the workspace's runbooks are at. */
    applied: GitCommit | null;
    applied_by: string | null;
    applied_at: number | null;
    pending: GitPending;
  };
  host_key_fingerprints: string[];
  /** Whether there is an address the Git host can call. */
  hook: boolean;
  interval_seconds: number;
}

/** What applying the fetched commit would do, or did. */
export interface GitChanges {
  commit: GitCommit;
  /** YAML files in the folder that aren't runbook files. */
  other_files: number;
  report: ImportReport;
}

export const GIT_CHANGED_EVENT = "opskills:git-changed";

export class ApiError extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

export const UNAUTHORIZED_EVENT = "opskills:unauthorized";

/** The workspace the app is showing. Requests carry it as `?workspace=`, unless they name one. */
let currentWorkspace = "default";

export function setApiWorkspace(slug: string) {
  currentWorkspace = slug;
}

function withWorkspace(path: string): string {
  if (/[?&]workspace=/.test(path)) return path;
  return `${path}${path.includes("?") ? "&" : "?"}workspace=${encodeURIComponent(currentWorkspace)}`;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET") headers["X-OpSkills-Request"] = "1";
  const res = await fetch(`/api/v1${withWorkspace(path)}`, {
    method,
    credentials: "same-origin",
    headers,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (res.status === 401 && path !== "/auth/login") {
    window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
  }
  if (!res.ok) {
    let detail = res.statusText || "Request failed";
    try {
      const problem = await res.json();
      detail = problem.detail ?? detail;
    } catch {
      /* not JSON */
    }
    throw new ApiError(res.status, detail);
  }
  if (res.status === 204 || res.status === 202) return undefined as T;
  return (await res.json()) as T;
}

/** A GET that answers with text, like a runbook's file. */
async function requestText(path: string): Promise<string> {
  const res = await fetch(`/api/v1${withWorkspace(path)}`, { credentials: "same-origin" });
  if (res.status === 401) window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
  if (!res.ok) {
    let detail = res.statusText || "Request failed";
    try {
      detail = (await res.json()).detail ?? detail;
    } catch {
      /* not JSON */
    }
    throw new ApiError(res.status, detail);
  }
  return res.text();
}

export const api = {
  me: () => request<Me>("GET", "/auth/me"),
  changePassword: (current_password: string, new_password: string) => request<void>("POST", "/auth/password", { current_password, new_password }),
  users: () => request<User[]>("GET", "/users"),
  createUser: (name: string, admin: boolean, workspaces: Record<string, Role>, email?: string) =>
    request<{ user: User; password: string }>("POST", "/users", { name, admin, workspaces, ...(email ? { email } : {}) }),
  setServerAdmin: (name: string, admin: boolean) => request<User>("PUT", `/users/${encodeURIComponent(name)}`, { admin }),
  setUserEmail: (name: string, email: string) => request<User>("PUT", `/users/${encodeURIComponent(name)}`, { email }),
  unlinkSignIn: (name: string) => request<User>("PUT", `/users/${encodeURIComponent(name)}`, { unlink_sign_in: true }),
  signInSettings: () => request<{ settings: SignInSettings; redirect_url: string | null; public_url: string | null }>("GET", "/settings/sign-in"),
  saveSignInSettings: (s: SignInSettings) => request<{ settings: SignInSettings; redirect_url: string | null; public_url: string | null }>("PUT", "/settings/sign-in", s),
  testSignInProvider: (issuer: string) =>
    request<{ issuer: string; authorization_endpoint: string; token_endpoint: string | null; keys: number; redirect_url: string | null }>("POST", "/settings/sign-in/test", { issuer }),
  resetPassword: (name: string) => request<{ user: User; password: string }>("POST", `/users/${encodeURIComponent(name)}/reset-password`),
  deleteUser: (name: string) => request<void>("DELETE", `/users/${encodeURIComponent(name)}`),
  allTokens: () => request<ApiToken[]>("GET", "/tokens"),
  /** Everything for server admins (`workspace` empty), or one workspace. */
  audit: (p: { before?: string; action?: string; q?: string; limit?: number; workspace?: string }) => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(p)) if (v !== undefined && v !== "") qs.set(k, String(v));
    qs.set("workspace", p.workspace ?? "");
    return request<AuditPage>("GET", `/audit?${qs}`);
  },
  /** One workspace's events, for its Admins. */
  workspaceAudit: (slug: string, p: { before?: string; action?: string; q?: string; limit?: number }) => {
    const qs = new URLSearchParams();
    for (const [k, v] of Object.entries(p)) if (v !== undefined && v !== "") qs.set(k, String(v));
    return request<AuditPage>("GET", `/workspaces/${encodeURIComponent(slug)}/audit${qs.size ? `?${qs}` : ""}`);
  },
  workspaces: () => request<Workspace[]>("GET", "/workspaces"),
  workspace: (slug: string) => request<{ workspace: Workspace; runbooks: number; hosts: number; members: number }>("GET", `/workspaces/${encodeURIComponent(slug)}`),
  createWorkspace: (slug: string, name: string, description: string, runOnServer = false) => request<Workspace>("POST", "/workspaces", { slug, name, description, run_on_server: runOnServer }),
  updateWorkspace: (slug: string, name: string, description: string, runOnServer?: boolean) =>
    request<Workspace>("PUT", `/workspaces/${encodeURIComponent(slug)}`, runOnServer === undefined ? { name, description } : { name, description, run_on_server: runOnServer }),
  isolation: () => request<Isolation>("GET", "/isolation"),
  deleteWorkspace: (slug: string) => request<void>("DELETE", `/workspaces/${encodeURIComponent(slug)}`),
  members: (slug: string) => request<{ members: { name: string; role: Role }[]; server_admins: string[] }>("GET", `/workspaces/${encodeURIComponent(slug)}/members`),
  addableUsers: (slug: string) => request<string[]>("GET", `/workspaces/${encodeURIComponent(slug)}/addable-users`),
  setMember: (slug: string, name: string, role: Role) => request<{ name: string; role: Role }>("PUT", `/workspaces/${encodeURIComponent(slug)}/members/${encodeURIComponent(name)}`, { role }),
  removeMember: (slug: string, name: string) => request<void>("DELETE", `/workspaces/${encodeURIComponent(slug)}/members/${encodeURIComponent(name)}`),
  shareHost: (id: string, slug: string) => request<Host>("PUT", `/hosts/${encodeURIComponent(id)}/workspaces/${encodeURIComponent(slug)}`),
  unshareHost: (id: string, slug: string) => request<void>("DELETE", `/hosts/${encodeURIComponent(id)}/workspaces/${encodeURIComponent(slug)}`),
  revokeAnyToken: (id: string) => request<void>("DELETE", `/tokens/${encodeURIComponent(id)}`),
  tokens: () => request<ApiToken[]>("GET", "/me/tokens"),
  createToken: (name: string, expires_in_days: number | null) => request<{ token: ApiToken; value: string }>("POST", "/me/tokens", { name, expires_in_days }),
  revokeToken: (id: string) => request<void>("DELETE", `/me/tokens/${encodeURIComponent(id)}`),
  login: (username: string, password: string) => request<{ user: string; admin: boolean; must_change_password: boolean }>("POST", "/auth/login", { username, password }),
  logout: () => request<void>("POST", "/auth/logout"),
  runbooks: () => request<Runbook[]>("GET", "/runbooks"),
  runbook: (id: string) => request<Runbook>("GET", `/runbooks/${encodeURIComponent(id)}`),
  createRunbook: (input: RunbookInput) => request<Runbook>("POST", "/runbooks", input),
  updateRunbook: (id: string, input: RunbookInput) => request<Runbook>("PUT", `/runbooks/${encodeURIComponent(id)}`, input),
  deleteRunbook: (id: string) => request<void>("DELETE", `/runbooks/${encodeURIComponent(id)}`),
  /** The runbook as its file: YAML, as an import takes it. */
  runbookFile: (id: string) => requestText(`/runbooks/${encodeURIComponent(id)}/export`),
  /** Every runbook of the workspace in one file. */
  runbookFiles: () => requestText("/runbooks/export"),
  gitStatus: (slug: string) => request<GitStatus>("GET", `/workspaces/${encodeURIComponent(slug)}/git`),
  saveGit: (slug: string, settings: GitSync) => request<GitStatus>("PUT", `/workspaces/${encodeURIComponent(slug)}/git/settings`, settings),
  disconnectGit: (slug: string) => request<void>("DELETE", `/workspaces/${encodeURIComponent(slug)}/git/settings`),
  gitFetch: (slug: string) => request<GitStatus>("POST", `/workspaces/${encodeURIComponent(slug)}/git/fetch`),
  gitChanges: (slug: string) => request<GitChanges>("GET", `/workspaces/${encodeURIComponent(slug)}/git/changes`),
  /** Apply the commit that was looked at; refused when the repository has moved on. */
  gitApply: (slug: string, commit: string) => request<GitChanges>("POST", `/workspaces/${encodeURIComponent(slug)}/git/apply`, { commit }),
  gitHostKeys: (slug: string) => request<GitStatus>("POST", `/workspaces/${encodeURIComponent(slug)}/git/host-keys`),
  /** Make the address the Git host calls; shown this once. */
  gitHook: (slug: string) => request<{ path: string }>("POST", `/workspaces/${encodeURIComponent(slug)}/git/hook`),
  removeGitHook: (slug: string) => request<void>("DELETE", `/workspaces/${encodeURIComponent(slug)}/git/hook`),
  /** The workspace as an archive: without the vault's values, or with them, encrypted with a passphrase (server admins). */
  exportWorkspace: (slug: string, passphrase?: string) =>
    passphrase === undefined ? requestFile("GET", `/workspaces/${encodeURIComponent(slug)}/export`) : requestFile("POST", `/workspaces/${encodeURIComponent(slug)}/export`, { passphrase }),
  /** Check an archive, which changes nothing, or take it in: all of it or none. */
  importArchive: async (target: ArchiveTarget, file: ArrayBuffer, opts: { check: boolean; enableSchedules: boolean; members: boolean; passphrase?: string }) => {
    const query = new URLSearchParams({ check: String(opts.check), enable_schedules: String(opts.enableSchedules), members: String(opts.members) });
    if ("slug" in target) {
      if (target.slug.trim()) query.set("slug", target.slug.trim());
      if (target.name.trim()) query.set("name", target.name.trim());
    }
    const path = "into" in target ? `/workspaces/${encodeURIComponent(target.into)}/import` : "/workspace-archives";
    // With a passphrase the archive goes as JSON, so that the passphrase is in no address.
    const withPassphrase = opts.passphrase !== undefined && opts.passphrase !== "";
    const res = await fetch(`/api/v1${path}?${query}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "X-OpSkills-Request": "1", "Content-Type": withPassphrase ? "application/json" : "application/gzip" },
      body: withPassphrase ? JSON.stringify({ archive: base64(new Uint8Array(file)), passphrase: opts.passphrase }) : file,
    });
    if (res.status === 401) window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
    if (!res.ok) {
      let detail = res.statusText || "Import failed";
      try {
        detail = (await res.json()).detail ?? detail;
      } catch {
        /* not JSON */
      }
      throw new ApiError(res.status, detail);
    }
    return (await res.json()) as ArchiveReport;
  },
  /** Check files, which changes nothing, or take them in: all of them or none. */
  importRunbooks: (files: { name: string; content: string }[], opts: { check: boolean; enableSchedules: boolean }) =>
    request<ImportReport>("POST", `/runbooks/import?check=${opts.check}&enable_schedules=${opts.enableSchedules}`, { files }),
  startRun: (runbookId: string, inputs?: Record<string, string>) =>
    request<Run>("POST", `/runbooks/${encodeURIComponent(runbookId)}/runs`, inputs ? { inputs } : undefined),
  webhooks: (runbookId: string) => request<Webhook[]>("GET", `/runbooks/${encodeURIComponent(runbookId)}/webhooks`),
  createWebhook: (runbookId: string, w: WebhookInput) =>
    request<{ webhook: Webhook; token: string; signing_secret: string | null }>("POST", `/runbooks/${encodeURIComponent(runbookId)}/webhooks`, w),
  updateWebhook: (id: string, w: WebhookInput) => request<{ webhook: Webhook; signing_secret: string | null }>("PUT", `/webhooks/${encodeURIComponent(id)}`, w),
  rotateWebhook: (id: string) => request<{ token: string }>("POST", `/webhooks/${encodeURIComponent(id)}/rotate`),
  deleteWebhook: (id: string) => request<void>("DELETE", `/webhooks/${encodeURIComponent(id)}`),
  notificationSettings: () => request<{ email: boolean; from: string | null; source: EmailSource }>("GET", "/notifications/settings"),
  emailSettings: () => request<{ source: EmailSource; settings: EmailSettings | null }>("GET", "/settings/email"),
  saveEmailSettings: (s: EmailSettings) => request<{ source: EmailSource; settings: EmailSettings }>("PUT", "/settings/email", s),
  deleteEmailSettings: () => request<void>("DELETE", "/settings/email"),
  testNotification: (target: { email?: string[]; webhook?: string; headers?: Notification["headers"]; auth?: WebhookAuth; body?: string; plugin?: PluginNotify; inputs?: Record<string, string> }) =>
    request<{ sent: boolean; target: string; message?: string | null }>("POST", "/notifications/test", target),
  runNotices: (runId: string) => request<Notice[]>("GET", `/runs/${encodeURIComponent(runId)}/notifications`),
  scheduleStatus: (runbookId: string) => request<ScheduleStatus[]>("GET", `/runbooks/${encodeURIComponent(runbookId)}/schedules`),
  previewSchedule: (cron: string, timezone: string) => request<{ next: number[] }>("POST", "/schedules/preview", { cron, timezone }),
  runs: (opts: RunFilter & { limit?: number; before?: string } = {}) => {
    const q = runQuery(opts);
    q.set("limit", String(opts.limit ?? 200));
    if (opts.before) q.set("before", opts.before);
    return request<Run[]>("GET", `/runs?${q}`);
  },
  runStats: (f: RunFilter = {}) => {
    const q = runQuery(f);
    q.set("tz", Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC");
    return request<RunStats>("GET", `/runs/stats?${q}`);
  },
  deleteRun: (id: string) => request<void>("DELETE", `/runs/${encodeURIComponent(id)}`),
  answerApproval: (id: string, approve: boolean, comment: string, step?: number) =>
    request<{ ok: boolean }>("POST", `/runs/${encodeURIComponent(id)}/${approve ? "approve" : "reject"}`, step === undefined ? { comment } : { comment, step }),
  deleteRuns: (ids: string[]) => request<{ deleted: number }>("POST", "/runs/delete", { ids }),
  runHistory: (slug: string) => request<RunHistory>("GET", `/workspaces/${encodeURIComponent(slug)}/history`),
  setRetention: (slug: string, retention: Retention | null) => request<{ retention: Retention | null }>("PUT", `/workspaces/${encodeURIComponent(slug)}/retention`, { retention }),
  retentionDefault: () => request<{ default: Retention | null }>("GET", "/settings/retention"),
  outputStorage: () => request<OutputStorageState>("GET", "/settings/output-storage"),
  saveOutputStorage: (s3: S3Settings) => request<{ s3: S3Settings }>("PUT", "/settings/output-storage", { s3 }),
  stopOutputBucket: () => request<void>("DELETE", "/settings/output-storage"),
  testOutputStorage: (s3: S3Settings) => request<{ ok: boolean; object: string }>("POST", "/settings/output-storage/test", { s3 }),
  setRetentionDefault: (retention: Retention | null) => request<{ default: Retention | null }>("PUT", "/settings/retention", { retention }),
  /** Whether new runs are paused where the viewer is: on the server, or in their workspace. */
  pauseHere: () => request<{ server: Pause | null; workspace: Pause | null }>("GET", "/pause"),
  serverPause: () => request<ServerPause>("GET", "/system/pause"),
  pauseServer: (body: PauseInput) => request<ServerPause>("POST", "/system/pause", body),
  resumeServer: () => request<ServerPause>("POST", "/system/resume"),
  workspacePause: (slug: string) => request<WorkspacePause>("GET", `/workspaces/${encodeURIComponent(slug)}/pause`),
  pauseWorkspace: (slug: string, body: PauseInput) => request<WorkspacePause>("POST", `/workspaces/${encodeURIComponent(slug)}/pause`, body),
  resumeWorkspace: (slug: string) => request<WorkspacePause>("POST", `/workspaces/${encodeURIComponent(slug)}/resume`),
  run: (id: string) => request<Run>("GET", `/runs/${encodeURIComponent(id)}`),
  cancelRun: (id: string) => request<void>("POST", `/runs/${encodeURIComponent(id)}/cancel`),
  /** Rerun the hosts of a finished run that didn't finish well; secret inputs must be given again. */
  runAdhoc: (body: AdhocInput) => request<Run>("POST", "/runs/adhoc", body),
  retryRun: (id: string, inputs?: Record<string, string>) => request<Run>("POST", `/runs/${encodeURIComponent(id)}/retry`, inputs ? { inputs } : undefined),
  secrets: () => request<Secret[]>("GET", "/secrets"),
  createSecret: (s: { name: string; kind: SecretKind; description: string; value: string }) => request<Secret>("POST", "/secrets", s),
  /** Change details, replace the value, or move it (`name`, only while unused). */
  updateSecret: (name: string, s: { name?: string; kind?: SecretKind; description?: string; value?: string }) => request<Secret>("PUT", `/secrets/${secretPath(name)}`, s),
  deleteSecret: (name: string) => request<void>("DELETE", `/secrets/${secretPath(name)}`),
  sharedSecrets: () => request<SharedSecret[]>("GET", "/shared-secrets"),
  createSharedSecret: (s: { name: string; kind: SecretKind; description: string; value: string; all_workspaces: boolean; workspaces: string[] }) =>
    request<SharedSecret>("POST", "/shared-secrets", s),
  updateSharedSecret: (name: string, s: { name?: string; kind?: SecretKind; description?: string; value?: string; all_workspaces?: boolean; workspaces?: string[] }) =>
    request<SharedSecret>("PUT", `/shared-secrets/${secretPath(name)}`, s),
  deleteSharedSecret: (name: string) => request<void>("DELETE", `/shared-secrets/${secretPath(name)}`),
  system: () => request<{ version: string; public_url: string | null; license: string; source_url: string; setup_done: boolean; sign_in?: SignInOptions; max_file_mb?: number }>("GET", "/system"),
  /** Send a file for one of a runbook's file inputs; a run that starts within the hour can take it. */
  uploadRunFile: async (runbookId: string, file: File): Promise<UploadedFile> => {
    const res = await fetch(`/api/v1${withWorkspace(`/runbooks/${encodeURIComponent(runbookId)}/files?name=${encodeURIComponent(file.name)}`)}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "X-OpSkills-Request": "1", "Content-Type": "application/octet-stream" },
      body: file,
    });
    if (res.status === 401) window.dispatchEvent(new Event(UNAUTHORIZED_EVENT));
    if (!res.ok) {
      let detail = res.status === 413 ? "The file is too large for a run." : res.statusText || "The upload failed";
      try {
        detail = (await res.json()).detail ?? detail;
      } catch {
        /* not JSON */
      }
      throw new ApiError(res.status, detail);
    }
    return (await res.json()) as UploadedFile;
  },
  hosts: (filter?: string) => request<Host[]>("GET", filter ? `/hosts?filter=${encodeURIComponent(filter)}` : "/hosts"),
  updateHost: (id: string, h: { name?: string; tags?: string[]; attributes?: Record<string, string> }) => request<Host>("PUT", `/hosts/${encodeURIComponent(id)}`, h),
  inventorySources: () => request<InventorySource[]>("GET", "/inventory/sources"),
  inventorySource: (id: string) => request<InventorySource>("GET", `/inventory/sources/${encodeURIComponent(id)}`),
  createInventorySource: (s: SourceInput) => request<InventorySource>("POST", "/inventory/sources", s),
  updateInventorySource: (id: string, s: SourceInput) => request<InventorySource>("PUT", `/inventory/sources/${encodeURIComponent(id)}`, s),
  deleteInventorySource: (id: string) => request<void>("DELETE", `/inventory/sources/${encodeURIComponent(id)}`),
  forgetJumpKeys: (id: string) => request<void>("DELETE", `/inventory/sources/${encodeURIComponent(id)}/ssh/jump-keys`),
  refreshInventorySource: (id: string, acceptEmpty = false) => request<InventorySource>("POST", `/inventory/sources/${encodeURIComponent(id)}/refresh`, { accept_empty: acceptEmpty }),
  testSsh: (id: string) =>
    request<{ ok: boolean; output?: string[]; error: string | null; pinned_now: string[] | null; fingerprints?: string[] }>("POST", `/hosts/${encodeURIComponent(id)}/ssh/test`),
  sshKeys: (id: string) => request<{ pinned: string[]; presented: { type: string; fingerprint: string; pinned: boolean }[] }>("GET", `/hosts/${encodeURIComponent(id)}/ssh/keys`),
  acceptSshKeys: (id: string, fingerprints: string[]) => request<{ pinned: string[] }>("POST", `/hosts/${encodeURIComponent(id)}/ssh/accept`, { fingerprints }),
  plugins: (refresh = false) => request<PluginsOverview>("GET", refresh ? "/plugins?refresh=true" : "/plugins"),
  availablePlugins: () => request<AvailablePlugin[]>("GET", "/plugins/available"),
  stepPlugins: () => request<StepPlugin[]>("GET", "/plugins/steps"),
  notificationPlugins: () => request<NotificationPlugin[]>("GET", "/plugins/notifications"),
  connections: () => request<Connection[]>("GET", "/connections"),
  createConnection: (c: ConnectionInput) => request<Connection>("POST", "/connections", c),
  updateConnection: (name: string, c: ConnectionInput) => request<Connection>("PUT", `/connections/${encodeURIComponent(name)}`, c),
  deleteConnection: (name: string) => request<void>("DELETE", `/connections/${encodeURIComponent(name)}`),
  checkConnection: (name: string) => request<{ ok: boolean; message: string }>("POST", `/connections/${encodeURIComponent(name)}/check`),
  runbookTemplates: (refresh = false) => request<RunbookTemplates>("GET", `/runbook-templates${refresh ? "?refresh=true" : ""}`),
  runbookTemplate: (id: string) => request<RunbookTemplateDraft>("GET", `/runbook-templates/${encodeURIComponent(id)}`),
  installPlugin: (name: string, version?: string) => request<{ name: string; title: string; version: string; origin: string }>("POST", "/plugins/install", { name, version }),
  removePlugin: (name: string) => request<void>("DELETE", `/plugins/${encodeURIComponent(name)}`),
  uploadPlugin: async (file: File, custom: boolean) => {
    const res = await fetch(`/api/v1/plugins/upload${custom ? "?custom=true" : ""}`, {
      method: "POST",
      credentials: "same-origin",
      headers: { "X-OpSkills-Request": "1", "Content-Type": "application/gzip" },
      body: file,
    });
    if (!res.ok) {
      let detail = res.statusText || "Upload failed";
      try {
        detail = (await res.json()).detail ?? detail;
      } catch {
        /* not JSON */
      }
      throw new ApiError(res.status, detail);
    }
    return (await res.json()) as { name: string; title: string; version: string; origin: string };
  },
  setTagRules: (slug: string, rules: TagRule[]) => request<{ rules: TagRule[] }>("PUT", `/workspaces/${encodeURIComponent(slug)}/tag-rules`, { rules }),
  deleteHost: (id: string) => request<void>("DELETE", `/hosts/${encodeURIComponent(id)}`),
  createEnrollmentToken: () => request<{ token: string; expires_at: number }>("POST", "/hosts/enrollment-tokens"),
  agentPackages: () => request<{ version: string; packages: AgentPackage[] }>("GET", "/hosts/packages"),
};

/** Load data, optionally refreshing on an interval. Keeps showing the last data while refreshing. */
export function useData<T>(load: () => Promise<T>, deps: unknown[], pollMs?: number) {
  const [data, setData] = useState<T | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const loadRef = useRef(load);
  loadRef.current = load;

  const reload = useCallback(async () => {
    try {
      setData(await loadRef.current());
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  }, []);

  useEffect(() => {
    let alive = true;
    setData(undefined);
    reload();
    if (!pollMs) return;
    const t = setInterval(() => {
      if (alive && document.visibilityState === "visible") reload();
    }, pollMs);
    return () => {
      alive = false;
      clearInterval(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  return { data, error, loading: data === undefined && error === null, reload };
}

export function isActive(status: RunStatus) {
  return status === "queued" || status === "running" || status === "waiting";
}

/** The address other machines use to reach this server: its public URL when set, else this page's. */
export function useServerUrl() {
  const system = useData(() => api.system(), []);
  return (system.data?.public_url || window.location.origin).replace(/\/+$/, "");
}
