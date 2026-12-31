# API cutover gaps: config, rollout, views and unmapped domains

Every legacy tool this slice deleted. Recover any of them with `git show f16fb2ebb:<file>`. REST paths are the legacy `POST /api/v1/<domain>.<verb>`; every tool also had a generated MCP tool and CLI command unless noted.

## `account.overview`

- **Tool id:** `account.overview` (`019b57ab-72a5-7d0d-8b71-28135eda9052`), `POST /api/v1/account.overview`
- **Source:** `projects/views/src/overviews.rs:795` (`fn account_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every account orca manages, counted by kind and app, with its roles.
- **Callers:** CLI generated `orca account overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `account.credential.overview`

- **Tool id:** `account.credential.overview` (`019b578a-4dc6-7409-94a8-d40f573798c1`), `POST /api/v1/account.credential.overview`
- **Source:** `projects/views/src/home.rs:374` (`fn account_credential_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`, data-mutation `false`
- **What it does:** For the signed-in person: each app login that is theirs, how to sign in to it, every way they can reach it ranked, and the reveal and change-password actions. Never carries a credential value.
- **Callers:** CLI generated `orca account credential overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `acquire.overview`

- **Tool id:** `acquire.overview` (`019b580a-4f47-7144-a91b-3f6d5e2aaf2d`), `POST /api/v1/acquire.overview`
- **Source:** `projects/views/src/overviews.rs:941` (`fn acquire_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** The download queue, wanted items and download clients. Not built yet: the acquire and download seams do not exist.
- **Callers:** CLI generated `orca acquire overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `action.plan`

- **Tool id:** `action.plan` (`019b581c-9bf7-7925-88e7-503454859528`), `POST /api/v1/action.plan`
- **Source:** `projects/views/src/actions.rs:299` (`fn action_plan_verb`)
- **Args** (`ActionPlanArgs`):
  - `offer_id: Uuid` (required) — The fix a view offered you, from its `opens.offer`.
- **Output** (`PlanView`):
  - `id: Uuid` (required)
  - `title: RichText` (required)
  - `summary: RichText` (required)
  - `risk: Status` (required)
  - `confirm_intent: ActionIntent` (required)
  - `groups: Vec<PlanGroup>` (optional)
  - `refusals: Vec<RefusalView>` (optional)
  - `confirmation: PlanConfirmation` (required)
  - `expires_at: i64` (required)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`, data-mutation `false`
- **What it does:** Plans a fix a view offered to the caller: runs that fix's verb as a dry run and answers the plan activities.patch runs. Only the person it was offered to can plan it, and the verb's own role and ownership checks apply.
- **Callers:** CLI generated `orca action plan`; `docs/quick-view.md`, `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> the per-verb `?dryRun=true` plan on each resource

## `agent.detail`

- **Tool id:** `agent.detail` (`aa7fa0d2-5cf3-7879-9f5c-703d7ac1a96a`), `POST /api/v1/agent.detail`
- **Source:** `projects/agents/src/agents.rs:74` (`fn get_agent`)
- **Args** (`GetAgentArgs`):
  - `name: String` (required)
- **Output** (`GetAgentOutput`):
  - `name: String` (required)
  - `prompt: String` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Return the full system prompt for a named orca agent.
- **Callers:** CLI generated `orca agent detail`; `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** gap -> planned `agents` resource (get)

## `agent.list`

- **Tool id:** `agent.list` (`f8136a00-24c8-7cc0-bda6-a52afd9a35e3`), `POST /api/v1/agent.list`
- **Source:** `projects/agents/src/agents.rs:43` (`fn list_agents`)
- **Args** (`ListAgentsArgs`):
  - `limit: Option<u32>` (optional) — Max items to return this page (clamped to [1, 200]; default 50).
  - `cursor: Option<String>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`ListAgentsOutput`):
  - `agents: Vec<AgentEntry>` (optional)
  - `next_cursor: Option<String>` (optional) — Opaque cursor for the next page, or absent on the last page.
  - `total: Option<u64>` (optional) — Total rows across all pages.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List all available orca agents with their names and descriptions.
- **Callers:** CLI generated `orca agent list`; `projects/contract/config-docs/AGENTS.md`, `projects/contract/config-docs/DELEGATION.md`
- **Status:** gap -> planned `agents` resource (list)

## `agent_hook.approve`

- **Tool id:** `agent_hook.approve` (`350f372b-93af-7ec7-a3bb-2c46d97d2e60`), `POST /api/v1/agent_hook.approve`
- **Source:** `projects/agents/src/hook_approval.rs:123` (`fn approve_hook`)
- **Args** (`ApproveHookArgs`):
  - `origin: String` (required) — Registering plugin (the hook's `origin`).
  - `hash: String` (required) — Hook hash as shown by `agent_hook list`.
- **Output** (`ApproveHookOutput`):
  - `origin: String` (required)
  - `hash: String` (required)
  - `command: String` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Approve a plugin hook so it is handed to agent hosts. Must name a currently registered `(origin, hash)` pair.
- **Callers:** CLI generated `orca agent_hook approve`; no other callers
- **Status:** gap -> planned `agents` sub-resource `hooks` (patch)

## `agent_hook.list`

- **Tool id:** `agent_hook.list` (`51f9026e-b681-7a4a-9143-b7f185447403`), `POST /api/v1/agent_hook.list`
- **Source:** `projects/agents/src/hook_approval.rs:98` (`fn list_hooks`)
- **Args:** none
- **Output** (`ListHooksOutput`):
  - `hooks: Vec<HookEntry>` (optional)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List every plugin-contributed hook with its hash and approval state. Unapproved hooks are never handed to an agent host.
- **Callers:** CLI generated `orca agent_hook list`; no other callers
- **Status:** gap -> planned `agents` sub-resource `hooks` (list)

## `backup.overview`

- **Tool id:** `backup.overview` (`019b5810-4055-7bf2-94db-5ee457bb93c5`), `POST /api/v1/backup.overview`
- **Source:** `projects/views/src/overviews.rs:778` (`fn backup_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every recorded backup across the fleet, counted by checksum and kind, with any system that did not answer and any backup that cannot be verified as attention.
- **Callers:** CLI generated `orca backup overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `change.overview`

- **Tool id:** `change.overview` (`019b57a9-c6a2-703f-a2f7-de175bd4a362`), `POST /api/v1/change.overview`
- **Source:** `projects/views/src/overviews.rs:907` (`fn change_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** The config repo this system follows, what it applied, and any commit held for approval.
- **Callers:** CLI generated `orca change overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `config.lint`

- **Tool id:** `config.lint` (`019d6a41-7c3e-7b52-9a1f-5e2d8c4b7a10`), `POST /api/v1/config.lint`
- **Source:** `projects/config-source/src/lint.rs:9` (`fn config_lint`)
- **Args** (`ConfigLintArgs`):
  - `path: String` (required) — Root of the fleet config tree to lint.
- **Output** (`LintReport`):
  - `root: String` (required)
  - `files: usize` (required)
  - `problems: Vec<LintProblem>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`
- **What it does:** Load a fleet config tree and report every structural problem at once: unclaimed files, TOML syntax, unknown keys, closed-set values, malformed routes and secret refs, and plain strings that look like secrets. Each problem names its file, line and column. Reads only the tree; changes nothing.
- **Callers:** CLI hand-written CLI op `orca config lint`; `projects/orca-macros-impl/src/verb_shape.rs`
- **Status:** gap -> CLI-local `settings` validate action over a config tree

## `config.source.apply`

- **Tool id:** `config.source.apply` (`c399f5e8-ae31-7d74-906d-31a84b4d2b11`), `POST /api/v1/config.source.apply`
- **Source:** `projects/config-source/src/tools.rs:271` (`fn config_source_apply`)
- **Args** (`ApplyArgs`):
  - `commit: Option<String>` (optional) — The commit that was reviewed. Required unless `dryRun`; refused unless the checkout is at exactly this commit.
- **Output** (`ApplyOutput`):
  - (pub enum ApplyOutput)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `true`
- **What it does:** Validate, plan and apply the checkout's head on this system. Every problem is reported at once and nothing applies while any remain. A change whose introducing commit lacks the authority it needs is held. An approver with that authority lifts the hold by calling this with `commit` set to the held commit; the approval covers exactly the commits that introduced the held changes. `dryRun` plans without applying.
- **Callers:** CLI generated `orca config source apply`; `docs/config-repo.md`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> `settings` action `config-repo.apply` (planned, dry-run aware)

## `config.source.diff`

- **Tool id:** `config.source.diff` (`e7551c05-a8cb-76c7-baef-b1f687372df4`), `POST /api/v1/config.source.diff`
- **Source:** `projects/config-source/src/tools.rs:220` (`fn config_source_diff`)
- **Args:** none
- **Output** (`DiffOutput`):
  - `report: RunReport` (required) — What the checkout's head would do on this system. Nothing was applied.
  - `fleet_documents: Vec<FleetDocumentCheck>` (optional) — Every fleet-wide document under `config/_fleet/`, validated against its typed schema.
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Plan the checkout's head without applying it: every object it creates, updates, adopts or deletes on this system, the authority each needs, the commit that introduced it and whether that commit carries the authority, and every problem in the commit at once. Also validates every fleet-wide document under `config/_fleet/`. Read-only.
- **Callers:** CLI generated `orca config source diff`; `projects/config-source/tests/config_repo.rs`
- **Status:** gap -> `settings` action `config-repo.diff` (planned, dry-run aware)

## `config.source.propose`

- **Tool id:** `config.source.propose` (`019f8d43-6e5c-7f0a-9b32-4c5d6e7f8093`), `POST /api/v1/config.source.propose`
- **Source:** `projects/config-source/src/propose.rs:344` (`fn config_source_propose`)
- **Args** (`ProposeArgs`):
  - `document: String` (required) — File name under `config/_fleet/`, e.g. `rollout.toml`.
  - `text: String` (required) — The whole new document. It must pass the document's typed validation.
  - `base: String` (required) — The commit the edit was made against; the proposal branch starts there, so a newer change to the document shows as a conflict on the forge.
  - `title: String` (required) — Title of the change request.
  - `setting: Option<String>` (optional) — The setting this change proposes, when a setting asked for it.
  - `value: Option<String>` (optional) — The value the setting would take once the change is merged and applied.
- **Output** (`ProposeOutput`):
  - (pub enum ProposeOutput)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `true`
- **What it does:** Propose a change to a fleet document under `config/_fleet/` for review: validate the new document against its typed schema, commit it on a new `orca/propose/<id>` branch from `base` as orca's own unsigned, non-admin identity, push the branch, and open a change request on the config repo's forge through the registered change host. Nothing changes until a person with `admin` authority merges it with a signed commit and the config pipeline applies it. `dryRun` validates and plans without writing.
- **Callers:** CLI generated `orca config source propose`; `docs/config-repo.md`, `docs/quick-view.md`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> `settings` action `config-repo.propose` (planned, dry-run aware)

## `config.source.pull`

- **Tool id:** `config.source.pull` (`6f93966a-da57-743f-8884-2391f3358510`), `POST /api/v1/config.source.pull`
- **Source:** `projects/config-source/src/tools.rs:254` (`fn config_source_pull`)
- **Args:** none
- **Output** (`PullOutput`):
  - `previous: Option<String>` (optional)
  - `head: String` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Fast-forward the checkout to the configured branch, cloning it when absent. Applies nothing; the watcher or `config.source.apply` does.
- **Callers:** CLI generated `orca config source pull`; no other callers
- **Status:** gap -> `settings` action `config-repo.pull` (planned, dry-run aware)

## `config.source.status`

- **Tool id:** `config.source.status` (`1ca5a4e3-eaee-7542-8bde-8e68558d7c89`), `POST /api/v1/config.source.status`
- **Source:** `projects/config-source/src/tools.rs:145` (`fn config_source_status`)
- **Args:** none
- **Output** (`StatusOutput`):
  - `daemon_live: bool` (required) — Whether the daemon is live enough to validate (config schemas registered).
  - `liveness: String` (required)
  - `repo: Option<ConfigRepo>` (optional) — The configured config repo; absent until one is set.
  - `checkout_present: bool` (required)
  - `head: Option<String>` (optional) — The commit the checkout is at.
  - `applied_commit: Option<String>` (optional) — The last commit this system applied.
  - `held: Option<HeldPlan>` (optional) — A commit waiting for an approver with the authority it needs.
  - `live_config_rows: usize` (required)
  - `schemas_registered: usize` (required)
  - `live_unit_ops: usize` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Report the config repo: its setting, the checkout's head, the last applied commit, any commit held for an approver, and daemon liveness. Read-only.
- **Callers:** CLI generated `orca config source status`; `projects/config-source/tests/config_repo.rs`, `projects/views/src/home.rs`, `projects/views/src/overviews.rs`, `projects/views/src/quick.rs`
- **Status:** gap -> `settings.get` (`configRepo` field plus computed checkout/applied/held health)

## `config.source.sync`

- **Tool id:** `config.source.sync` (`c2415f82-fc4d-78bb-b8cf-6679d3c69c18`), `POST /api/v1/config.source.sync`
- **Source:** `projects/config-source/src/tools.rs:362` (`fn config_source_sync`)
- **Args:** none
- **Output** (`SyncReport`):
  - `previous: Option<String>` (optional) — The commit this system had applied before the sync.
  - `head: String` (required)
  - `run: Option<RunReport>` (optional) — What the new commit did. Absent when the head was already applied, is held, or was already rejected.
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Do what the watcher does now: pull, then validate, plan and apply or hold the new head with only the authority of the commits that introduced each change. A head that is already applied, held or rejected is left alone.
- **Callers:** CLI generated `orca config source sync`; no other callers
- **Status:** gap -> `settings` action `config-repo.sync` (planned, dry-run aware)

## `config.source.event.list`

- **Tool id:** `config.source.event.list` (`01a2a5a3-c85b-700f-a136-7e7ed70701c1`), `POST /api/v1/config.source.event.list`
- **Source:** `projects/config-source/src/tools.rs:422` (`fn config_source_event_list`)
- **Args** (`EventListArgs`):
  - `limit: Option<u32>` (optional) — Most events to return, newest first. Default 100, max 1000.
- **Output** (`EventListOutput`):
  - `events: Vec<SourceEvent>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** The config repo pipeline's audit trail, newest first: webhook deliveries, pulls, plans, rejections, holds, applies and failures, each with its commit and actor.
- **Callers:** CLI generated `orca config source event list`; no other callers
- **Status:** gap -> `activity` list filtered to config-repo events

## `config.source.object.list`

- **Tool id:** `config.source.object.list` (`01a2a5a3-c85b-7e7a-8938-48057c5719cf`), `POST /api/v1/config.source.object.list`
- **Source:** `projects/config-source/src/tools.rs:438` (`fn config_source_object_list`)
- **Args:** none
- **Output** (`ObjectListOutput`):
  - `objects: Vec<ObjectSource>` (optional) — Every live object the config repo declares, with the file and commit that applied it.
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Every live object on this system that the config repo declares, with the file that declares it and the commit that applied it.
- **Callers:** CLI generated `orca config source object list`; no other callers
- **Status:** gap -> `settings` sub-resource `config-objects` (list)

## `config.source.signer.delete`

- **Tool id:** `config.source.signer.delete` (`01a2ae24-e7ac-71dc-9b86-deeba2571f82`), `POST /api/v1/config.source.signer.delete`
- **Source:** `projects/config-source/src/tools.rs:404` (`fn config_source_signer_delete`)
- **Args** (`SignerDeleteArgs`):
  - `principal: String` (required) — The principal to unbind.
- **Output** (`SignerDeleteOutput`):
  - `removed: bool` (required)
- **Flags:** role `super-admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`
- **What it does:** Remove a signing principal's binding; commits it signs then carry no authority.
- **Callers:** CLI generated `orca config source signer delete`; no other callers
- **Status:** gap -> `settings` sub-resource `signers` (list/create/patch/delete)

## `config.source.signer.list`

- **Tool id:** `config.source.signer.list` (`01a2ae24-e7ab-7ba8-892d-7d6780c1b126`), `POST /api/v1/config.source.signer.list`
- **Source:** `projects/config-source/src/tools.rs:373` (`fn config_source_signer_list`)
- **Args:** none
- **Output** (`SignerListOutput`):
  - `signers: Vec<SignerBinding>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Every signing principal bound to an orca user. A verified commit carries the bound user's authority; an unbound signer carries none.
- **Callers:** CLI generated `orca config source signer list`; no other callers
- **Status:** gap -> `settings` sub-resource `signers` (list/create/patch/delete)

## `config.source.signer.upsert`

- **Tool id:** `config.source.signer.upsert` (`01a2ae24-e7ac-7f32-b22f-f7d3fd91aad0`), `POST /api/v1/config.source.signer.upsert`
- **Source:** `projects/config-source/src/tools.rs:388` (`fn config_source_signer_upsert`)
- **Args** (`SignerUpsertArgs`):
  - `principal: String` (required) — The principal git reports for a verified signature, as listed in the allowed-signers file.
  - `user_id: utils::id::Id` (required) — Id of the orca user, a UUIDv7.
- **Output** (`SignerBinding`):
  - `id: String` (required) — UUIDv7.
  - `principal: String` (required) — The principal git reports for a verified signature.
  - `user_id: String` (required) — Id of the orca user, a UUIDv7.
  - `bound_at_ms: i64` (required)
  - `bound_by: String` (required) — The operator who made the binding.
- **Flags:** role `super-admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`
- **What it does:** Bind a signing principal from the allowed-signers file to an orca user, so commits it signs carry that user's authority. Kept on this system only; it never replicates.
- **Callers:** CLI generated `orca config source signer upsert`; no other callers
- **Status:** gap -> `settings` sub-resource `signers` (list/create/patch/delete)

## `deploy.list`

- **Tool id:** `deploy.list` (`3fcae783-38ba-7838-bdf6-1d69632d00c9`), `POST /api/v1/deploy.list`
- **Source:** `projects/system-services/src/service_tools.rs:458` (`fn deploy_list`)
- **Args:** none
- **Output** (`DeployListOutput`):
  - `targets: Vec<DeployTargetRow>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Every registered deploy target, addressed by its stable UUID.
- **Callers:** CLI generated `orca deploy list`; `projects/deploy-target/src/lib.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/plugin-loader/src/lib.rs`, `projects/plugin-loader/src/tool_call.rs`, `projects/system-plugins/src/plugin_manager.rs`
- **Status:** gap -> deploy-target seam listing under `workloads` (kind=machine, runtime filter)

## `home.view`

- **Tool id:** `home.view` (`019b580d-878c-72f0-a835-7874540ba254`), `POST /api/v1/home.view`
- **Source:** `projects/views/src/home.rs:397` (`fn home_view_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `true`, data-mutation `false`
- **What it does:** The one home for everyone: the person's own apps, and for admins what waits for their approval and how many systems answer.
- **Callers:** CLI generated `orca home view`; `docs/disk-guard.md`, `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `media.overview`

- **Tool id:** `media.overview` (`019b5804-8c4a-7f50-9d94-83345fa5806f`), `POST /api/v1/media.overview`
- **Source:** `projects/views/src/overviews.rs:812` (`fn media_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Which app serves or fetches each kind of media, counted by media type.
- **Callers:** CLI generated `orca media overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `nav.search`

- **Tool id:** `nav.search` (`019b57c2-0146-73cc-ad35-1aad56a38a97`), `POST /api/v1/nav.search`
- **Source:** `projects/views/src/nav.rs:189` (`fn nav_search_verb`)
- **Args** (`NavSearchArgs`):
  - `query: String` (required) — What the person typed.
- **Output** (`NavResults`):
  - `results: Vec<NavResult>` (optional)
  - `empty: RichText` (required)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Pages and tabs the caller may open, ranked for what they typed: label prefix first, then substring.
- **Callers:** CLI generated `orca nav search`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> server-side `q` search on each resource list

## `nav.view`

- **Tool id:** `nav.view` (`019b578c-8ed2-741c-a31e-848c556a871a`), `POST /api/v1/nav.view`
- **Source:** `projects/views/src/nav.rs:174` (`fn nav_view_verb`)
- **Args:** none
- **Output** (`NavView`):
  - `sections: Vec<NavSection>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** The app navigation for the caller: sections, items and area tabs. A member sees their media; admins also see the fleet, access and delivery.
- **Callers:** CLI generated `orca nav view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `notify.overview`

- **Tool id:** `notify.overview` (`019b5805-13d3-7a4c-8df5-32f450c6bace`), `POST /api/v1/notify.overview`
- **Source:** `projects/views/src/overviews.rs:829` (`fn notify_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** What orca has raised, counted by severity, with active warnings and errors as attention.
- **Callers:** CLI generated `orca notify overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `plugin.overview`

- **Tool id:** `plugin.overview` (`019b5794-f21a-7daa-8e7d-6fec5c4e99f7`), `POST /api/v1/plugin.overview`
- **Source:** `projects/views/src/overviews.rs:877` (`fn plugin_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Installed and available plugins, counted by state, with any that did not load as attention.
- **Callers:** CLI generated `orca plugin overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`, `projects/views/src/args.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `plugin.view`

- **Tool id:** `plugin.view` (`019b57a5-32e1-7349-b84d-a82d58c99404`), `POST /api/v1/plugin.view`
- **Source:** `projects/views/src/overviews.rs:891` (`fn plugin_view_verb`)
- **Args** (`PluginNameArgs`):
  - `name: String` (required) — The plugin's name, as plugin.overview lists it.
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** One plugin: version, state and tool count, with what to do when it did not load.
- **Callers:** CLI generated `orca plugin view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `quick.view`

- **Tool id:** `quick.view` (`019f6b21-4c3a-7d8e-9f10-2a3b4c5d6e71`), `POST /api/v1/quick.view`
- **Source:** `projects/views/src/quick.rs:634` (`fn quick_view_verb`)
- **Args:** none
- **Output** (`QuickView`):
  - `attention_count: u32` (required)
  - `highest: HealthLevel` (required)
  - `sections: Vec<QuickSection>` (optional)
  - `refreshed_at: Option<i64>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** A compact panel for thin clients: ordered sections of items, each with a status, an optional badge and the offers it allows (open-url, copy, run-plan through plan/apply, navigate). Admins see what needs attention and every system; everyone sees their apps and this mesh. Plugins add sections with a `<plugin>.quick.contribute` tool; core mints their offers and checks the caller's role. Answers from a cache refreshed every 15 seconds.
- **Callers:** CLI generated `orca quick view`; `docs/disk-guard.md`, `docs/quick-view.md`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `quick.update.apply`

- **Tool id:** `quick.update.apply` (`019f7c32-5d4b-7e9f-8a21-3b4c5d6e7f82`), `POST /api/v1/quick.update.apply`
- **Source:** `projects/views/src/updates.rs:177` (`fn update_apply`)
- **Args** (`UpdateApplyArgs`):
  - `targets: Vec<String>` (optional) — What to update, as `orca@<version>` (every system) or `plugin/<name>@<version>` (this system). Repeatable.
- **Output** (`UpdateApplyOutput`):
  - `results: Vec<UpdateApplyResult>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Apply the listed updates: `orca@<version>` rolls every system to that orca version through `system.update`; `plugin/<name>@<version>` installs that plugin version on this system through `plugin.update`. Each target runs with the caller's own role checks. Plan it first; the quick view offers it as a plan.
- **Callers:** CLI generated `orca quick update apply`; `docs/quick-view.md`
- **Status:** gap -> `workloads` update action (`apply` a pending update, planned)

## `quick.update.skip`

- **Tool id:** `quick.update.skip` (`019f7c32-5d4b-7e9f-8a21-3b4c5d6e7f83`), `POST /api/v1/quick.update.skip`
- **Source:** `projects/views/src/updates.rs:211` (`fn update_skip`)
- **Args** (`UpdateSkipArgs`):
  - `target: String` (required) — The version to stop offering, as `<target>@<version>`.
- **Output** (`UpdateSkipOutput`):
  - `skipped: String` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Stop offering one version of an update target in the quick view. A newer version is offered again.
- **Callers:** CLI generated `orca quick update skip`; `docs/quick-view.md`
- **Status:** gap -> `workloads` update action (`skip` a pending update, planned)

## `release.promote`

- **Tool id:** `release.promote` (`019b5c3e-6a41-7d2e-9f0b-3c8e1a4d7b62`), `POST /api/v1/release.promote`
- **Source:** `projects/rollout/src/promote.rs:147` (`fn release_promote`)
- **Args** (`ReleasePromoteArgs`):
  - `version: String` (required) — Plain version to promote, e.g. `0.3.1` (leading `v` optional).
  - `plugins: Vec<String>` (optional) — Plugin names whose release of the same version is promoted alongside orca.
  - `host: Option<String>` (optional) — Release host to use. Omit when exactly one is registered.
- **Output** (`ReleasePromoteOutput`):
  - `tag: String` (required)
  - `host: String` (required)
  - `applied: bool` (required) — `true` when the steps were applied; `false` for a dry run.
  - `steps: Vec<PromoteStep>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `false`
- **What it does:** Promote one plain version from beta to stable by clearing the prerelease flag on its orca release and on the same version of each named plugin, through the registered release host. Nothing rebuilds: stable gets the assets beta already has. Every release must be published with assets before anything changes. `dryRun` returns the plan without changing anything.
- **Callers:** CLI generated `orca release promote`; `projects/inventory-tests/tests/integration/dry_run_gate.rs`
- **Status:** gap -> `settings.patch` (`channel`) plus a `workloads` rollout action

## `rollout.control`

- **Tool id:** `rollout.control` (`01a2a548-1b4c-7700-a24c-562320a6cf73`), `POST /api/v1/rollout.control`
- **Source:** `projects/rollout/src/tools.rs:705` (`fn rollout_control`)
- **Args** (`RolloutControlArgs`):
  - `id: utils::id::Id` (required) — The plan id, from `rollout list`.
  - `action: ControlAction` (optional) — What to do to the plan.
  - `confirm: bool` (optional) — Confirm a `force`. Without it, `force` only describes what it would do and changes nothing.
- **Output** (`RolloutControlOutput`):
  - `outcome: ControlOutcome` (optional)
  - `state: PlanState` (optional) — The plan's state after the action (unchanged unless `applied`).
  - `message: String` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `false`
- **What it does:** Pause, resume, skip or force a roll plan. `pause` stops after the system in flight; `resume` continues in maintenance windows and retries the failed systems of a halted ring; `skip` abandons the release; `force` rolls the next ring now, ignoring windows, and needs `confirm`. Changes the recorded plan only; the controller acts on it within a minute. `dryRun` checks the action without changing anything.
- **Callers:** CLI generated `orca rollout control`; `docs/rollout.md`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/rollout_surface.rs`
- **Status:** gap -> `workloads` sub-resource `rollouts` (patch)

## `rollout.detail`

- **Tool id:** `rollout.detail` (`01a2a548-1b48-7208-b689-b7b55e595a98`), `POST /api/v1/rollout.detail`
- **Source:** `projects/rollout/src/tools.rs:632` (`fn rollout_detail`)
- **Args** (`RolloutDetailArgs`):
  - `id: utils::id::Id` (required) — The plan id, from `rollout list`.
- **Output** (`RolloutDetailOutput`):
  - `plan: RolloutPlan` (required)
  - `audit: Vec<AuditEntry>` (optional) — Every audited step of this plan, oldest first.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** One roll plan in full: the verified release, the policy revision it came from, every ring and target with its status, and every held system with the reason. Read-only.
- **Callers:** CLI generated `orca rollout detail`; `projects/inventory-tests/tests/integration/rollout_surface.rs`
- **Status:** gap -> `workloads` sub-resource `rollouts` (get)

## `rollout.list`

- **Tool id:** `rollout.list` (`01a2a548-1b43-764f-b0f4-5758d29e1758`), `POST /api/v1/rollout.list`
- **Source:** `projects/rollout/src/tools.rs:587` (`fn rollout_list`)
- **Args** (`RolloutListArgs`):
  - `scope: PlanScope` (optional) — Active plans (default), finished ones, or all.
  - `limit: Option<usize>` (optional) — Most plans to return, newest first (default 50, at most 500).
  - `cursor: Option<usize>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`RolloutListOutput`):
  - `plans: Vec<PlanSummary>` (optional)
  - `next_cursor: Option<usize>` (optional) — Cursor for the next page, absent on the last page.
  - `total: usize` (required) — Plans in this scope across every page.
  - `releases: Vec<ReleaseWatch>` (optional) — What the controller last saw on every release feed it watches.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List recorded roll plans with their progress, and what the controller last saw on each release feed it watches. `--scope history` lists finished plans. Read-only; answers from the controller's records.
- **Callers:** CLI generated `orca rollout list`; `projects/inventory-tests/tests/integration/rollout_surface.rs`, `projects/views/src/overviews.rs`
- **Status:** gap -> `workloads` sub-resource `rollouts` (list)

## `rollout.overview`

- **Tool id:** `rollout.overview` (`019b57ff-5a26-7f37-bf27-b3fe56b0aac2`), `POST /api/v1/rollout.overview`
- **Source:** `projects/views/src/overviews.rs:924` (`fn rollout_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every rollout plan and watched release, counted by state, with halted rollouts as attention.
- **Callers:** CLI generated `orca rollout overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `rollout.policy.apply`

- **Tool id:** `rollout.policy.apply` (`01a2a548-1b3a-7f10-9b1f-b9597d0da168`), `POST /api/v1/rollout.policy.apply`
- **Source:** `projects/rollout/src/tools.rs:201` (`fn rollout_policy_apply`)
- **Args** (`PolicyApplyArgs`):
  - `revision: Option<String>` (optional) — The sha256 revision that was reviewed (from a dry run). When given, the apply is refused unless the committed document is exactly that revision.
- **Output** (`PolicyApplyOutput`):
  - `outcome: PolicyApplyOutcome` (required)
  - `revision: String` (required)
  - `previous_revision: Option<String>` (optional)
  - `origin: String` (required) — The file the policy was read from.
  - `changes: Vec<PolicyChange>` (optional) — What changes relative to the applied policy; everything is `added` on a first apply.
  - `handover: Vec<HandoverResult>` (optional) — Every other system asked to drop a policy naming a different controller, so only one controller ever rolls.
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `false`
- **What it does:** Validate and apply the fleet update policy at the config repo commit this system last applied (`config/_fleet/rollout.toml`, read from that commit, never the unapplied head or a working tree), on the controller it names. The commit that last changed the document must carry `admin` authority. Every problem in the document is reported at once and nothing is applied unless it is all valid. Returns the revision and what changes; pass that revision back as `--revision` to apply exactly what was reviewed. The applying operator's authority is what automatic rolls act with, so re-applying an unchanged document renews it. Other systems holding a policy for a different controller drop it. `dryRun` validates and diffs without applying.
- **Callers:** CLI generated `orca rollout policy apply`; `docs/quick-view.md`, `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/rollout_surface.rs`
- **Status:** gap -> `settings` sub-resource `rollout-policies` (patch)

## `rollout.policy.detail`

- **Tool id:** `rollout.policy.detail` (`01a2a548-1b36-7bd7-b984-4776ebfac2db`), `POST /api/v1/rollout.policy.detail`
- **Source:** `projects/rollout/src/tools.rs:163` (`fn rollout_policy_detail`)
- **Args:** none
- **Output** (`PolicyDetailOutput`):
  - `policy: Option<PolicyView>` (optional) — The applied policy. Absent until one is applied from meerkat.
  - `note: Option<String>` (optional) — Why there is no policy, when there is none.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Show the applied fleet update policy: the meerkat document, its revision, who applied it, and what it means for every system (update mode, channel, ring, UTC maintenance window). Read-only.
- **Callers:** CLI generated `orca rollout policy detail`; `docs/quick-view.md`, `projects/inventory-tests/tests/integration/rollout_surface.rs`, `projects/views/src/quick.rs`
- **Status:** gap -> `settings` sub-resource `rollout-policies` (get)

## `rollout.policy.retire`

- **Tool id:** `rollout.policy.retire` (`01a2a548-1b3f-7292-b04b-ddd62bb2fc4f`), `POST /api/v1/rollout.policy.retire`
- **Source:** `projects/rollout/src/tools.rs:268` (`fn rollout_policy_retire`)
- **Args** (`PolicyRetireArgs`):
  - `controller: SystemId` (required) — The id of the system that is now the controller.
- **Output** (`PolicyRetireOutput`):
  - `outcome: HandoverOutcome` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Drop this system's rollout policy unless it names `controller`. Sent by `rollout.policy.apply` to every other system when a controller is named, so a former controller stops rolling.
- **Callers:** CLI generated `orca rollout policy retire`; no other callers
- **Status:** gap -> `settings` sub-resource `rollout-policies` (delete)

## `schema.create`

- **Tool id:** `schema.create` (`8cf22e48-cb03-7cec-a107-6ceff591da69`), `POST /api/v1/schema.create`
- **Source:** `projects/spec/src/schema.rs:47` (`fn add_schema`)
- **Args** (`AddSchemaArgs`):
  - `name: String` (required)
  - `database: String` (required)
  - `user: String` (required)
  - `password: String` (required)
  - `container: Option<String>` (optional)
  - `host: Option<String>` (optional)
  - `port: Option<u16>` (optional)
  - `domains_file: Option<String>` (optional)
  - `tls: Option<DbTls>` (optional) — TLS for the connection: `verify` (default) checks the server against the public root CAs; `ca_pem` trusts only the CA in the given `file`; `disabled` connects in plaintext. CLI: verify | disabled | file:<path>.
- **Output** (`SchemaMutationResult`):
  - `name: String` (required)
  - `changed: bool` (required)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Add or update a schema database in orca.db. Use container OR host/port, not both. `tls` defaults to `verify`; `disabled` sends credentials in plaintext.
- **Callers:** CLI generated `orca schema create`; `projects/inventory-tests/tests/integration/mutation_docs.rs`
- **Status:** gap -> table-backed resource `schemas` (create)

## `schema.delete`

- **Tool id:** `schema.delete` (`053e1670-e91b-7633-a8b9-9efc706682be`), `POST /api/v1/schema.delete`
- **Source:** `projects/spec/src/schema.rs:84` (`fn remove_schema`)
- **Args** (`RemoveSchemaArgs`):
  - `name: String` (required)
- **Output** (`SchemaMutationResult`):
  - `name: String` (required)
  - `changed: bool` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Remove a schema database from orca.db by name.
- **Callers:** CLI generated `orca schema delete`; no other callers
- **Status:** gap -> table-backed resource `schemas` (delete)

## `schema.detail`

- **Tool id:** `schema.detail` (`7d3256ab-5bbf-7949-8bd7-c642e4ff1028`), `POST /api/v1/schema.detail`
- **Source:** `projects/spec/src/schema.rs:104` (`fn schema_detail`)
- **Args:** none
- **Output** (`GetSchemaOutput`):
  - `tabs: Vec<SchemaTab>` (optional)
  - `show_tabs: bool` (required)
  - `errors: Option<Vec<String>>` (optional)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Multi-tab introspection across every configured database. Result is `{ tabs, showTabs, errors?, domains }` — full schema view including the flattened domain list that the old `schema.view.list` returned separately.
- **Callers:** CLI generated `orca schema detail`; no other callers
- **Status:** gap -> table-backed resource `schemas` (get)

## `schema.list`

- **Tool id:** `schema.list` (`be47e1d7-6f46-7df0-a239-6910f2e8d445`), `POST /api/v1/schema.list`
- **Source:** `projects/spec/src/schema.rs:7` (`fn list_schemas`)
- **Args** (`ListSchemasArgs`):
  - `limit: Option<u32>` (optional) — Max items to return this page (clamped to [1, 200]; default 50).
  - `cursor: Option<String>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`ListSchemasOutput`):
  - `schemas: Vec<SchemaDbEntry>` (optional)
  - `next_cursor: Option<String>` (optional) — Opaque cursor for the next page, or absent on the last page.
  - `total: Option<u64>` (optional) — Total rows across all pages.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List the registered schema databases.
- **Callers:** CLI generated `orca schema list`; `projects/config-source/src/pipeline.rs`, `projects/config-source/src/tools.rs`, `projects/db/src/config_store.rs`
- **Status:** gap -> table-backed resource `schemas` (list)

## `secret.overview`

- **Tool id:** `secret.overview` (`019b579b-9535-75b7-a5a8-8a4550798bf0`), `POST /api/v1/secret.overview`
- **Source:** `projects/views/src/overviews.rs:847` (`fn secret_overview_verb`)
- **Args:** none
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Secret references counted by the store that keeps each; values never leave the store.
- **Callers:** CLI generated `orca secret overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `service.create`

- **Tool id:** `service.create` (`da671f4d-9949-7bba-aa51-cbfaa837777d`), `POST /api/v1/service.create`
- **Source:** `projects/system-services/src/service_tools.rs:355` (`fn service_create`)
- **Args** (`ServiceCreateArgs`):
  - `action: Option<ServiceCreateAction>` (optional) — Which create action to run: `deploy` or `backup`.
  - `endpoint: EndpointArgs` (optional)
  - `target_id: Option<utils::id::Id>` (optional) — `deploy`: UUID of the deploy target to launch on (see `deploy.list`). Absent = the single target matching `--host` + `--runtime`.
  - `loopback_publish: bool` (optional) — `deploy`: also publish every port on `127.0.0.1`, for same-host clients such as a reverse proxy whose upstream is loopback.
- **Output** (`ServiceCreateOutput`):
  - (pub enum ServiceCreateOutput)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Create a service artifact. `action=deploy` builds the backend's `WorkloadSpec` and places it on a matching deploy target — the service backend describes *what* to run; the deploy target runs it (composition, not duplication). `action=backup` snapshots a service instance's config/data, delegating to the backend's own backup engine (no duplicate logic here).
- **Callers:** CLI generated `orca service create`; `projects/inventory-tests/tests/integration/inventory.rs`, `projects/mesh/src/listener.rs`, `projects/orca-macros-impl/src/tool.rs`, `projects/plugin-loader/src/lib.rs`, `projects/plugin-loader/src/tool_call.rs`, `projects/plugin-toolkit/src/tool_call.rs`, `projects/system-plugins/src/plugin_manager.rs`
- **Status:** gap -> `workloads.create` (workloads is read-only today)

## `service.detail`

- **Tool id:** `service.detail` (`4f81a65e-323f-78bf-9baa-b6b10ab51174`), `POST /api/v1/service.detail`
- **Source:** `projects/system-services/src/service_tools.rs:598` (`fn service_detail`)
- **Args** (`ServiceDetailArgs`):
  - `view: ServiceDetailView` (optional, default "status") — Which facet to report. Defaults to `status`.
  - `endpoint: EndpointArgs` (optional)
- **Output** (`ServiceStatus`):
  - `healthy: bool` (required)
  - `detail: String` (optional)
  - `info: ServiceInfo` (optional) — Plugin-specific structured detail, surfaced through `service.status`. Fully typed (never opaque JSON): a tagged enum whose variants orca owns, one per data kind, so every shape is known.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Detail for a service instance. `view=status` returns health/diagnostics.
- **Callers:** CLI generated `orca service detail`; `projects/inventory-tests/tests/integration/inventory.rs`
- **Status:** replaced-by `workloads.get`

## `service.health`

- **Tool id:** `service.health` (`9664f304-75e3-76dc-b26d-40c4f21bad4f`), `POST /api/v1/service.health`
- **Source:** `projects/system-services/src/service_tools.rs:725` (`fn service_health`)
- **Args** (`ServiceHealthArgs`):
  - `service: Option<String>` (optional) — Probe only this provider. Omit for the fleet-wide aggregate across every registered backend.
  - `instance: String` (optional, default "") — Instance name for a single-provider probe.
  - `routes: Vec<String>` (optional) — Reachability routes for a single-provider probe, repeatable, each `kind:scheme://host[:port]` (see `service.deploy --route`). Probed in priority order until one answers.
  - `host: String` (optional, default "") — Deploy-target host the instance runs on, for a single-provider probe.
  - `token: String` (optional, default "") — API token / credential for a single-provider probe.
  - `timeout_ms: Option<u64>` (optional) — Per-backend probe timeout in milliseconds (clamped to [100, 5000]; default 1000). Bounds the aggregate so one slow backend can't stall it.
- **Output** (`ServiceHealthOutput`):
  - `services: Vec<ServiceHealthRow>` (optional) — One row per probed backend, sorted by provider name.
  - `errors: Vec<String>` (optional) — Per-backend probe failures (timeouts, transport errors). Recorded, not fatal — a failing backend still appears in `services` as `unknown`.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Fleet-wide service health. With no `--service`, probes every REGISTERED INSTANCE concurrently (each under a short timeout) and returns a typed row per instance, projected into the generic `contract::health::Health` enum. A provider with no registered instance reports `unknown` and says so — it is not probed, because there is no address to probe, and a provider nobody registered is not a provider that is down. Register one with `service.instance.create --route`. With `--service`, probes just that named provider using the endpoint given on the call. This is an explicit on-demand aggregate — not a cached poll, and never wired into `service.list`/`containers.list`/`system.list` hot reads.
- **Callers:** CLI generated `orca service health`; `docs/planned/README.md`
- **Status:** replaced-by `workloads.get` (`health` field)

## `service.list`

- **Tool id:** `service.list` (`5c1cc694-bf9a-738a-9187-4fe603f458c1`), `POST /api/v1/service.list`
- **Source:** `projects/system-services/src/service_tools.rs:35` (`fn service_list`)
- **Args** (`ServiceListArgs`):
  - `limit: Option<u32>` (optional) — Max items to return this page (clamped to [1, 200]; default 50).
  - `cursor: Option<String>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`ServiceListOutput`):
  - `providers: Vec<ServiceProvider>` (optional)
  - `next_cursor: Option<String>` (optional) — Opaque cursor for the next page, or absent on the last page.
  - `total: Option<u64>` (optional) — Total providers across all pages.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Every service backend registered with this daemon, with the runtimes and lifecycle capabilities each advertises. Empty before any service plugin loads.
- **Callers:** CLI generated `orca service list`; `projects/inventory-tests/tests/integration/db_latency_budget.rs`, `projects/inventory-tests/tests/integration/inventory.rs`, `projects/service/src/lib.rs`
- **Status:** replaced-by `workloads.list`

## `service.overview`

- **Tool id:** `service.overview` (`019b57d4-fca8-7813-9a2e-d198592082ce`), `POST /api/v1/service.overview`
- **Source:** `projects/views/src/service.rs:174` (`fn service_overview_verb`)
- **Args:** none
- **Output** (`ServiceList`):
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `breakdown: Vec<Block>` (optional)
  - `services: Vec<ServiceRow>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every service instance orca manages and where it runs, counted by runtime and system, with any turned-off service as attention.
- **Callers:** CLI generated `orca service overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `service.update`

- **Tool id:** `service.update` (`9216d9be-0c8a-7b67-93b0-d440f3cd07d4`), `POST /api/v1/service.update`
- **Source:** `projects/system-services/src/service_tools.rs:522` (`fn service_update`)
- **Args** (`ServiceUpdateArgs`):
  - `action: Option<ServiceUpdateAction>` (optional) — Which update action to run: `configure` or `restore`.
  - `endpoint: EndpointArgs` (optional)
  - `config: String` (optional, default "{}") — `configure`: service-specific configuration payload (JSON the backend interprets). Defaults to `{}`.
  - `from: Option<String>` (optional) — `restore`: path of the backup artifact to restore from.
- **Output** (`OkOutput`):
  - `ok: bool` (optional)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Update a running service instance. `action=configure` applies a service-specific config payload idempotently; `action=restore` restores the instance from a backup artifact path (`--from`).
- **Callers:** CLI generated `orca service update`; `projects/inventory-tests/tests/integration/inventory.rs`, `projects/plugin-loader/src/lib.rs`
- **Status:** gap -> `workloads.patch` (workloads is read-only today)

## `service.view`

- **Tool id:** `service.view` (`019b581e-8688-7a32-a75d-e7eb51158373`), `POST /api/v1/service.view`
- **Source:** `projects/views/src/service.rs:189` (`fn service_view_verb`)
- **Args** (`ServiceIdArgs`):
  - `service_id: Uuid` (required) — The service.
- **Output** (`ServiceView`):
  - `service: Ref` (required)
  - `subtitle: RichText` (required)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `sections: Vec<ServiceSection>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** One service: where it runs, its state, and how many routes it has, by seam. Its addresses are on its routes page.
- **Callers:** CLI generated `orca service view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `service.instance.delete`

- **Tool id:** `service.instance.delete` (`d20aea4e-8460-75ea-9369-efca22303b9f`), `POST /api/v1/service.instance.delete`
- **Source:** `projects/system-services/src/service_instance.rs:177` (`fn service_instance_delete`)
- **Args** (`ServiceInstanceDeleteArgs`):
  - `name: String` (required) — Instance id or `<provider>/<instance>` name.
- **Output** (`ServiceInstanceDeleteOutput`):
  - `name: String` (required)
  - `changed: bool` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Remove a service instance and its typed endpoints.
- **Callers:** CLI generated `orca service instance delete`; `projects/inventory-tests/tests/integration/service_endpoint_delete_gate.rs`, `projects/system-services/src/service_endpoint.rs`
- **Status:** gap -> `workloads.delete` (collection is read-only today)

## `service.instance.detail`

- **Tool id:** `service.instance.detail` (`834dc98f-e71c-75d4-9bde-a9935ea5a325`), `POST /api/v1/service.instance.detail`
- **Source:** `projects/system-services/src/service_instance.rs:135` (`fn service_instance_detail`)
- **Args** (`ServiceInstanceDetailArgs`):
  - `name: String` (required) — Instance id or `<provider>/<instance>` name.
- **Output** (`ServiceInstanceDetailOutput`):
  - `endpoint: ServiceInstanceView` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Show one service instance with its typed endpoints.
- **Callers:** CLI generated `orca service instance detail`; `projects/system-services/src/service_endpoint.rs`
- **Status:** replaced-by `workloads.get`

## `service.instance.list`

- **Tool id:** `service.instance.list` (`77bf7c5c-0ebd-7421-8bba-590dbcb4b4fc`), `POST /api/v1/service.instance.list`
- **Source:** `projects/system-services/src/service_instance.rs:100` (`fn service_instance_list`)
- **Args** (`ServiceInstanceListArgs`):
  - `limit: Option<u32>` (optional) — Max instances to return this page (clamped to [1, 200]; default 50).
  - `cursor: Option<String>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`ServiceInstanceListOutput`):
  - `endpoints: Vec<ServiceInstanceView>` (optional)
  - `next_cursor: Option<String>` (optional)
  - `total: Option<u64>` (optional)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List registered service instances with their typed endpoints.
- **Callers:** CLI generated `orca service instance list`; `projects/inventory-tests/tests/integration/mesh_relay_caller.rs`, `projects/inventory-tests/tests/integration/peer_forward_execute.rs`, `projects/system-services/src/service_endpoint.rs`, `projects/views/src/home.rs`, `projects/views/src/quick.rs`, `projects/views/src/service.rs`
- **Status:** replaced-by `workloads.list`

## `service.instance.endpoint.create`

- **Tool id:** `service.instance.endpoint.create` (`8094ba9b-33b2-7212-8a4f-b106ca308f81`), `POST /api/v1/service.instance.endpoint.create`
- **Source:** `projects/system-services/src/service_endpoint.rs:537` (`fn service_instance_endpoint_create`)
- **Args** (`EndpointCreateArgs`):
  - `instance: String` (required) — Owning instance: id or `<provider>/<instance>`.
  - `url: String` (required) — Base URL: https to any host, or http to a private address or LAN name. No credentials, query, or fragment.
  - `protocol: String` (required) — Wire protocol, e.g. `http`, `openai-compatible`, `ollama`.
  - `tags: Vec<String>` (optional) — Repeatable. `llm` marks the endpoint as an LLM provider.
  - `label: Option<String>` (optional)
- **Output** (`EndpointOutput`):
  - `endpoint: Endpoint` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Add a typed endpoint to a service instance.
- **Callers:** CLI generated `orca service instance endpoint create`; no other callers
- **Status:** replaced-by `routes.create`

## `service.instance.endpoint.delete`

- **Tool id:** `service.instance.endpoint.delete` (`d31f88ee-6aee-7371-a8bd-83b26eea0c46`), `POST /api/v1/service.instance.endpoint.delete`
- **Source:** `projects/system-services/src/service_endpoint.rs:628` (`fn service_instance_endpoint_delete`)
- **Args** (`EndpointDeleteArgs`):
  - `id: Id` (required)
- **Output** (`EndpointDeleteOutput`):
  - `id: String` (required)
  - `changed: bool` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `true`, local-only `false`
- **What it does:** Remove a typed endpoint from a service instance.
- **Callers:** CLI generated `orca service instance endpoint delete`; `projects/inventory-tests/tests/integration/dry_run_gate.rs`, `projects/inventory-tests/tests/integration/service_endpoint_delete_gate.rs`
- **Status:** replaced-by `routes.delete`

## `service.instance.endpoint.list`

- **Tool id:** `service.instance.endpoint.list` (`0398a3ca-a7c3-7e62-8851-1e631268f87d`), `POST /api/v1/service.instance.endpoint.list`
- **Source:** `projects/system-services/src/service_endpoint.rs:481` (`fn service_instance_endpoint_list`)
- **Args** (`EndpointListArgs`):
  - `instance: Option<String>` (optional) — Only endpoints of this instance (id or `<provider>/<instance>`).
- **Output** (`EndpointListOutput`):
  - `endpoints: Vec<Endpoint>` (optional)
- **Flags:** role `read`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List typed endpoints on service instances.
- **Callers:** CLI generated `orca service instance endpoint list`; no other callers
- **Status:** replaced-by `routes.list`

## `service.instance.endpoint.update`

- **Tool id:** `service.instance.endpoint.update` (`6455b50c-e264-777f-b0f9-6f15171d67d0`), `POST /api/v1/service.instance.endpoint.update`
- **Source:** `projects/system-services/src/service_endpoint.rs:592` (`fn service_instance_endpoint_update`)
- **Args** (`EndpointUpdateArgs`):
  - `id: Id` (required)
  - `url: Option<String>` (optional)
  - `protocol: Option<String>` (optional)
  - `tags: Option<Vec<String>>` (optional) — Replaces the whole tag set. Repeatable; `tags: []` clears every tag.
  - `label: Option<String>` (optional) — Empty string clears the label.
- **Output** (`EndpointUpdateOutput`):
  - `endpoint: Endpoint` (required)
  - `applied: Vec<String>` (optional)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Update a typed endpoint on a service instance.
- **Callers:** CLI generated `orca service instance endpoint update`; no other callers
- **Status:** replaced-by `routes.patch`

## `spec.create`

- **Tool id:** `spec.create` (`936eb0a1-3a46-74d4-938b-3e4123749981`), `POST /api/v1/spec.create`
- **Source:** `projects/spec/src/lib.rs:217` (`fn spec_create`)
- **Args** (`RegisterSpecArgs`):
  - `name: String` (required)
  - `url: String` (required)
- **Output** (`RegisterSpecResult`):
  - `name: String` (required)
  - `url: Option<String>` (optional)
  - `source_mcp: Option<String>` (optional)
  - `path_count: Option<u32>` (optional)
  - `cached_at: Option<String>` (optional)
  - `enabled: bool` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Fetch a JSON OpenAPI spec from `url` and persist it under `name` in orca.db.
- **Callers:** CLI generated `orca spec create`; no other callers
- **Status:** gap -> table-backed resource `specs` (create)

## `spec.delete`

- **Tool id:** `spec.delete` (`d1ee7969-c098-744b-b1f9-10ecc82e1646`), `POST /api/v1/spec.delete`
- **Source:** `projects/spec/src/lib.rs:230` (`fn spec_delete`)
- **Args** (`UnregisterSpecArgs`):
  - `name: String` (required)
- **Output** (`UnregisterSpecOutput`):
  - `removed: bool` (required)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Remove a spec from orca.db. Returns `removed: true` when a row was deleted.
- **Callers:** CLI generated `orca spec delete`; no other callers
- **Status:** gap -> table-backed resource `specs` (delete)

## `spec.list`

- **Tool id:** `spec.list` (`d287de48-fbed-7f58-b650-0b436a27f27d`), `POST /api/v1/spec.list`
- **Source:** `projects/spec/src/lib.rs:196` (`fn list_specs`)
- **Args** (`ListSpecsArgs`):
  - `limit: Option<u32>` (optional) — Max items to return this page (clamped to [1, 200]; default 50).
  - `cursor: Option<String>` (optional) — Opaque cursor from a previous page's `nextCursor`. Omit for the first page.
- **Output** (`ListSpecsOutput`):
  - `specs: Vec<SpecMetaRow>` (optional)
  - `next_cursor: Option<String>` (optional) — Opaque cursor for the next page, or absent on the last page.
  - `total: Option<u64>` (optional) — Total rows across all pages.
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** List every registered OpenAPI / GraphQL spec — filesystem-resident, DB-backed, and plugin-declared — with per-source metadata.
- **Callers:** CLI generated `orca spec list`; `projects/db/src/openapi_specs_registry.rs`
- **Status:** gap -> table-backed resource `specs` (list)

## `spec.update`

- **Tool id:** `spec.update` (`8b074d46-be21-7bf1-ba34-fc4f706171d0`), `POST /api/v1/spec.update`
- **Source:** `projects/spec/src/lib.rs:378` (`fn spec_update`)
- **Args** (`SpecUpdateArgs`):
  - `format: SpecFormat` (optional, default "openapi") — Which spec surface to mutate. Defaults to `openapi`.
  - `action: Option<SpecUpdateAction>` (optional) — `format=openapi`: which registry action to run (`refresh`|`sync_mcp`).
  - `name: Option<String>` (optional) — `action=refresh`: the registered spec name to re-fetch.
  - `server: Option<String>` (optional) — `action=sync_mcp`: the MCP server to sync specs from.
  - `repo: Option<String>` (optional) — `format=graphql`: the repo whose `<repo>.graphql` schema to proxy against.
  - `shop: Option<String>` (optional) — `format=graphql`: the Shopify shop domain.
  - `token: Option<String>` (optional) — `format=graphql`: the Shopify Admin API token.
  - `query: Option<String>` (optional) — `format=graphql`: the GraphQL query to send.
  - `variables: Option<Value>` (optional) — `format=graphql`: GraphQL variables (JSON object). MCP/REST only.
  - `operation_name: Option<String>` (optional) — `format=graphql`: the GraphQL operation name.
- **Output** (`SpecUpdateOutput`):
  - (pub enum SpecUpdateOutput)
- **Flags:** role `any`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`
- **What it does:** Update a spec surface. `format=openapi` (default) drives the registry: `action=refresh` re-fetches a registered OpenAPI spec from its stored URL; `action=sync_mcp` connects to an MCP server and upserts every advertised repo. `format=graphql` proxies a GraphQL request to a Shopify shop using the supplied shop+token and returns the raw upstream JSON body.
- **Callers:** CLI generated `orca spec update`; `projects/contract/src/plan.rs`
- **Status:** gap -> table-backed resource `specs` (patch)

## `storage.overview`

- **Tool id:** `storage.overview` (`019b5818-cb2e-7b5f-aad6-11875ba6805a`), `POST /api/v1/storage.overview`
- **Source:** `projects/views/src/storage.rs:594` (`fn storage_overview_verb`)
- **Args** (`ScopeArgs`):
  - `scope_id: Option<Uuid>` (optional) — The system to scope to, or none for the fleet.
- **Output** (`StorageOverview`):
  - `title: RichText` (required)
  - `scopes: Vec<ScopeOption>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `systems: Vec<StorageSystemRow>` (optional)
  - `history: Vec<Series>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Storage for the fleet or one system: each system's disk use and mount count, mounts and shares at a glance, disks filling up as attention, and this system's disk use over time.
- **Callers:** CLI generated `orca storage overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `storage.disk.overview`

- **Tool id:** `storage.disk.overview` (`019b57eb-31d4-7be5-b92b-c5f8583a9fb8`), `POST /api/v1/storage.disk.overview`
- **Source:** `projects/views/src/storage.rs:710` (`fn storage_disk_overview_verb`)
- **Args** (`ScopeArgs`):
  - `scope_id: Option<Uuid>` (optional) — The system to scope to, or none for the fleet.
- **Output** (`DiskList`):
  - `title: RichText` (required)
  - `scopes: Vec<ScopeOption>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `groups: Vec<DiskGroup>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Each system's fullest disk and how full it is. SMART is not reported by any provider yet.
- **Callers:** CLI generated `orca storage disk overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `storage.mount.overview`

- **Tool id:** `storage.mount.overview` (`019b5802-f846-731d-8ca2-32df55008658`), `POST /api/v1/storage.mount.overview`
- **Source:** `projects/views/src/storage.rs:626` (`fn storage_mount_overview_verb`)
- **Args** (`ScopeArgs`):
  - `scope_id: Option<Uuid>` (optional) — The system to scope to, or none for the fleet.
- **Output** (`MountList`):
  - `title: RichText` (required)
  - `scopes: Vec<ScopeOption>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `mounts: Vec<MountSummary>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every mount for the fleet or one system, with its sources in rank order, its health and the fix for any that is not mounted.
- **Callers:** CLI generated `orca storage mount overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `storage.mount.view`

- **Tool id:** `storage.mount.view` (`019b57bb-2737-7c75-8dd3-891e5d6a8256`), `POST /api/v1/storage.mount.view`
- **Source:** `projects/views/src/storage.rs:641` (`fn storage_mount_view_verb`)
- **Args** (`MountIdArgs`):
  - `mount_id: Uuid` (required) — The mount.
- **Output** (`MountDetail`):
  - `summary: MountSummary` (required)
  - `rank_note: RichText` (required)
  - `facts: Vec<Fact>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** One mount: its sources in rank order, its health, where it is mounted and how.
- **Callers:** CLI generated `orca storage mount view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `storage.replication.overview`

- **Tool id:** `storage.replication.overview` (`019b57a2-41b6-7b1c-b8b3-b3cb5be0b041`), `POST /api/v1/storage.replication.overview`
- **Source:** `projects/views/src/storage.rs:685` (`fn storage_replication_overview_verb`)
- **Args** (`ScopeArgs`):
  - `scope_id: Option<Uuid>` (optional) — The system to scope to, or none for the fleet.
- **Output** (`ReplicationList`):
  - `title: RichText` (required)
  - `scopes: Vec<ScopeOption>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `pairs: Vec<ReplicationPair>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every replication pair for the fleet or one system: its engine, folder and where each copy lives. A pair whose sync state no adapter reports is attention.
- **Callers:** CLI generated `orca storage replication overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `topology.node`

- **Tool id:** `topology.node` (`019b57e2-2c0d-77dc-b486-8ac55afb847f`), `POST /api/v1/topology.node`
- **Source:** `projects/views/src/topology.rs:462` (`fn topology_node_verb`)
- **Args** (`NodeArgs`):
  - `node_id: Uuid` (required) — The system or workload in the topology.
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** One system or workload in the topology: its details and where to go from it.
- **Callers:** CLI generated `orca topology node`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `topology.view`

- **Tool id:** `topology.view` (`019b57f1-364f-77b5-b27b-e28753c2bcaa`), `POST /api/v1/topology.view`
- **Source:** `projects/views/src/topology.rs:448` (`fn topology_view_verb`)
- **Args** (`FilterArgs`):
  - `filter_id: Option<Uuid>` (optional) — The system to show the subtree of, or none for everything.
- **Output** (`TopologyView`):
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `attention: Vec<Attention>` (optional)
  - `filters: Vec<ScopeOption>` (optional)
  - `roots: Vec<TopologyNode>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** The fleet as one tree: clusters, systems and what each runs, filtered to any system, with what needs attention in the part shown.
- **Callers:** CLI generated `orca topology view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`, `docs/planned/README.md`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `workload.overview`

- **Tool id:** `workload.overview` (`019b57f6-cf9a-7c11-8958-57055deb971a`), `POST /api/v1/workload.overview`
- **Source:** `projects/views/src/topology.rs:477` (`fn workload_overview_verb`)
- **Args** (`ScopeArgs`):
  - `scope_id: Option<Uuid>` (optional) — The system to scope to, or none for the fleet.
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** Every VM, LXC, container and stack the fleet reports, grouped by the system that runs it, with counts by state and provider.
- **Callers:** CLI generated `orca workload overview`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)

## `workload.view`

- **Tool id:** `workload.view` (`019b57cb-cb26-75b5-83ea-db4956a2abfa`), `POST /api/v1/workload.view`
- **Source:** `projects/views/src/topology.rs:491` (`fn workload_view_verb`)
- **Args** (`WorkloadIdArgs`):
  - `workload_id: Uuid` (required) — The workload.
- **Output** (`SeamPage`):
  - `title: RichText` (required)
  - `subtitle: Option<RichText>` (optional)
  - `health: HealthLevel` (required)
  - `headline: RichText` (required)
  - `tiles: Vec<Tile>` (optional)
  - `attention: Vec<Attention>` (optional)
  - `blocks: Vec<Block>` (optional)
  - `actions: Vec<AllowedAction>` (optional)
- **Flags:** role `admin`, risk `none`, sensitive `false`, second-factor `false`, dry-run `false`, local-only `false`, data-mutation `false`
- **What it does:** One workload: where it runs, as what, from which image, and its state.
- **Callers:** CLI generated `orca workload view`; `projects/inventory-tests/tests/integration/view_dispatch.rs`
- **Status:** gap -> generated `x-orca-view` (views leave the API; composite page slots render in the client)
