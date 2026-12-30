
        CREATE TABLE IF NOT EXISTS learning_progress (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS session_events (
            id          TEXT PRIMARY KEY,
            session     TEXT NOT NULL,
            project     TEXT,
            timestamp   TEXT NOT NULL,
            role        TEXT,
            agent       TEXT,
            content     TEXT,
            important   INTEGER NOT NULL DEFAULT 0,
            tags        TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_se_session   ON session_events(session);
        CREATE INDEX IF NOT EXISTS idx_se_project   ON session_events(project);
        CREATE INDEX IF NOT EXISTS idx_se_important ON session_events(important);
        CREATE INDEX IF NOT EXISTS idx_se_timestamp ON session_events(timestamp);

        CREATE VIRTUAL TABLE IF NOT EXISTS session_events_fts
            USING fts5(id UNINDEXED, content, content='session_events', content_rowid='rowid');

        CREATE TRIGGER IF NOT EXISTS se_fts_insert
            AFTER INSERT ON session_events BEGIN
                INSERT INTO session_events_fts(rowid, id, content)
                VALUES (new.rowid, new.id, new.content);
            END;

        CREATE TRIGGER IF NOT EXISTS se_fts_delete
            AFTER DELETE ON session_events BEGIN
                INSERT INTO session_events_fts(session_events_fts, rowid, id, content)
                VALUES ('delete', old.rowid, old.id, old.content);
            END;

        CREATE TABLE IF NOT EXISTS mcp_servers (
            name       TEXT PRIMARY KEY,
            command    TEXT NOT NULL,
            args       TEXT NOT NULL DEFAULT '[]',
            env        TEXT NOT NULL DEFAULT '{}',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS mcp_tool_mappings (
            orca_tool       TEXT PRIMARY KEY,
            mcp_name        TEXT NOT NULL REFERENCES mcp_servers(name) ON DELETE CASCADE,
            external_tool   TEXT NOT NULL,
            match_type      TEXT NOT NULL DEFAULT 'explicit',
            confidence      REAL,
            enabled         INTEGER NOT NULL DEFAULT 1,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            verified_at     TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_mtm_mcp     ON mcp_tool_mappings(mcp_name);
        CREATE INDEX IF NOT EXISTS idx_mtm_enabled ON mcp_tool_mappings(enabled);

        CREATE TABLE IF NOT EXISTS schema_databases (
            name         TEXT PRIMARY KEY,
            host         TEXT,
            port         INTEGER,
            user         TEXT NOT NULL DEFAULT '',
            password     TEXT NOT NULL DEFAULT '',
            database     TEXT NOT NULL DEFAULT '',
            container    TEXT,
            domains_file TEXT,
            driver       TEXT NOT NULL DEFAULT 'mysql',
            enabled      INTEGER NOT NULL DEFAULT 1,
            created_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS openapi_specs (
            name        TEXT PRIMARY KEY,
            url         TEXT,
            source_mcp  TEXT,
            spec_json   TEXT,
            cached_at   TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- docker_runtimes, proxmox_endpoints, homeassistant_endpoints,
        -- ntfy_endpoints, and dockge_endpoints all live in their respective
        -- plugins via
        -- `plugin_toolkit::endpoint_resource!`, registered through the
        -- SchemaFragment inventory (applied below).

        CREATE TABLE IF NOT EXISTS plugins (
            id                TEXT PRIMARY KEY,
            manifest_path     TEXT NOT NULL,
            tier              TEXT NOT NULL DEFAULT 'personal',
            -- Transport columns (mcp_command/mcp_args/mcp_env/mcp_url/mcp_token_env)
            -- and `mode` are dropped by migrations:
            --   20260530130000__plugins_drop_mode
            --   20260530140000__plugins_drop_mcp_transport
            -- Kept in CREATE TABLE so fresh + migrated dbs converge on the same
            -- final schema after migrations run.
            mcp_command       TEXT,
            mcp_args          TEXT NOT NULL DEFAULT '[]',
            mcp_env           TEXT NOT NULL DEFAULT '{}',
            mcp_url           TEXT,
            mcp_token_env     TEXT,
            context_injection TEXT NOT NULL DEFAULT 'minimal',
            command_map       TEXT NOT NULL DEFAULT '{}',
            mode              TEXT NOT NULL DEFAULT 'orca',
            nav_links         TEXT NOT NULL DEFAULT '[]',
            search_tools      TEXT NOT NULL DEFAULT '[]',
            specs_dir         TEXT,
            enabled           INTEGER NOT NULL DEFAULT 1,
            created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS plugin_credentials (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            synced_at  TEXT,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, key)
        );

        CREATE TABLE IF NOT EXISTS plugin_data (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, key)
        );

        CREATE TABLE IF NOT EXISTS plugin_deps (
            parent_id  TEXT NOT NULL,
            dep_id     TEXT NOT NULL,
            PRIMARY KEY (parent_id, dep_id)
        );

        CREATE TABLE IF NOT EXISTS plugin_types (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            type_name      TEXT NOT NULL,
            fq_type_id     TEXT NOT NULL UNIQUE,
            schema_version TEXT NOT NULL,
            schema_json    TEXT NOT NULL,
            sensitivity    TEXT NOT NULL DEFAULT 'general'
                           CHECK (sensitivity IN ('general','sensitive')),
            declared_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, type_name)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_types_fq ON plugin_types(fq_type_id);

        CREATE TABLE IF NOT EXISTS plugin_tools (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            name             TEXT NOT NULL,
            fq_name          TEXT NOT NULL UNIQUE,
            description      TEXT NOT NULL,
            input_schema     TEXT NOT NULL,
            sensitivity      TEXT NOT NULL DEFAULT 'general'
                             CHECK (sensitivity IN ('general','sensitive')),
            declared_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (plugin_id, name)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_tools_fq ON plugin_tools(fq_name);

        CREATE TABLE IF NOT EXISTS plugin_installs (
            system_id         TEXT NOT NULL,
            plugin_id         TEXT NOT NULL,
            channel           TEXT NOT NULL DEFAULT 'latest'
                              CHECK (channel IN ('latest','latest-rc','locked')),
            locked_version    TEXT,
            desired_version   TEXT,
            installed_version TEXT,
            installed_at      TEXT,
            updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (system_id, plugin_id),
            CHECK (channel != 'locked' OR locked_version IS NOT NULL)
        );
        CREATE INDEX IF NOT EXISTS idx_plugin_installs_plugin ON plugin_installs(plugin_id);

        CREATE TABLE IF NOT EXISTS oauth_tokens (
            service       TEXT PRIMARY KEY,
            access_token  TEXT NOT NULL,
            refresh_token TEXT,
            expires_at    TEXT,
            updated_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS llm_providers (
            name       TEXT PRIMARY KEY,
            url        TEXT NOT NULL,
            kind       TEXT NOT NULL DEFAULT 'lmstudio',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        CREATE TABLE IF NOT EXISTS models (
            id         TEXT PRIMARY KEY,
            provider   TEXT NOT NULL,
            endpoint   TEXT,
            model_name TEXT NOT NULL,
            is_default INTEGER NOT NULL DEFAULT 0,
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        CREATE UNIQUE INDEX IF NOT EXISTS models_one_default
            ON models(is_default) WHERE is_default = 1;

        CREATE TABLE IF NOT EXISTS doc_roots (
            name        TEXT PRIMARY KEY,
            path        TEXT NOT NULL,
            description TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        -- doc_roots ships empty. Users register their own via `fs.roots.create`.

        CREATE TABLE IF NOT EXISTS doc_ignore_patterns (
            pattern    TEXT PRIMARY KEY,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        INSERT OR IGNORE INTO doc_ignore_patterns (pattern) VALUES
            ('.git'), ('node_modules'), ('target'), ('.next'), ('dist'),
            ('build'), ('vendor'), ('.trash'), ('logs'), ('memory'),
            ('plugins'), ('.turbo'), ('coverage'), ('out'), ('.cache');

        CREATE TABLE IF NOT EXISTS bulk_plans (
            id             TEXT PRIMARY KEY,
            resource       TEXT NOT NULL,
            owner          TEXT NOT NULL,
            changes        TEXT NOT NULL,
            ids            TEXT NOT NULL,
            max_concurrent INTEGER,
            expires_at_ms  INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS secret_reveals (
            tool        TEXT NOT NULL,
            secret_name TEXT NOT NULL,
            actor       TEXT NOT NULL,
            reason      TEXT NOT NULL,
            outcome     TEXT NOT NULL CHECK (outcome IN ('allowed', 'denied', 'error')),
            at_ms       INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS secret_reveals_by_name ON secret_reveals (secret_name, at_ms);

        CREATE TABLE IF NOT EXISTS settings (
            key        TEXT PRIMARY KEY,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- Typed boolean toggles. Schema enforces enabled IN (0,1); promoted
        -- out of settings so readers don't parse free-form TEXT.
        CREATE TABLE IF NOT EXISTS feature_flags (
            name       TEXT PRIMARY KEY,
            enabled    INTEGER NOT NULL CHECK (enabled IN (0, 1)),
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );
        INSERT OR IGNORE INTO feature_flags (name, enabled) VALUES
            ('fs.allow_unrestricted',      0),
            ('ui.enabled',                 1),
            ('auth.public_signup_enabled', 0);

        CREATE TABLE IF NOT EXISTS profiles (
            id              TEXT PRIMARY KEY,
            name            TEXT NOT NULL,
            owner_user_id   TEXT NOT NULL,
            description     TEXT,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            UNIQUE (owner_user_id, name)
        );
        CREATE INDEX IF NOT EXISTS idx_profiles_owner ON profiles(owner_user_id);

        CREATE TABLE IF NOT EXISTS profile_shares (
            profile_id  TEXT NOT NULL,
            user_id     TEXT NOT NULL,
            role        TEXT NOT NULL CHECK (role IN ('viewer','collaborator')),
            shared_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (profile_id, user_id),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_profile_shares_user ON profile_shares(user_id);

        CREATE TABLE IF NOT EXISTS user_active_profile (
            user_id     TEXT PRIMARY KEY,
            profile_id  TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS profile_credentials (
            profile_id  TEXT NOT NULL,
            key         TEXT NOT NULL,
            value       TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            PRIMARY KEY (profile_id, key),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );

        CREATE TABLE IF NOT EXISTS secrets (
            name        TEXT PRIMARY KEY,
            backend     TEXT NOT NULL,
            ref_path    TEXT NOT NULL DEFAULT '',
            description TEXT,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- mesh_discovery: mDNS / manual-probe seen peers, keyed by ed25519
        -- bootstrap pubkey fingerprint (stable across restarts and IP changes).
        -- state = 'unclaimed' (no mesh CA) or 'mesh:<mesh_id>' (member of a mesh).
        -- can_invite = 1 iff that peer advertises it has the mesh CA private key
        -- AND has secure=true.
        CREATE TABLE IF NOT EXISTS mesh_discovery (
            pubkey_fp     TEXT PRIMARY KEY,
            peer_id       TEXT,
            hostname      TEXT NOT NULL,
            addr          TEXT NOT NULL,
            port          INTEGER NOT NULL,
            state         TEXT NOT NULL,
            can_invite    INTEGER NOT NULL DEFAULT 0,
            first_seen_at INTEGER NOT NULL,
            last_seen_at  INTEGER NOT NULL
        );

        -- mesh_pending_offers: outstanding pairing offers in either direction.
        -- direction='out' rows are offers WE pushed (inviter side); 'in' rows
        -- are offers WE received and are waiting for the user to `orca mesh accept`
        -- with the matching code. code_hash is sha256(code) so the raw code
        -- only lives in human memory + the wire blob.
        CREATE TABLE IF NOT EXISTS mesh_pending_offers (
            offer_id        TEXT PRIMARY KEY,
            direction       TEXT NOT NULL CHECK (direction IN ('in','out')),
            peer_pubkey_fp  TEXT NOT NULL,
            peer_hostname   TEXT NOT NULL,
            peer_addr       TEXT NOT NULL,
            peer_port       INTEGER NOT NULL,
            code_hash       TEXT NOT NULL,
            mesh_ca_cert_pem TEXT,
            inviter_peer_id TEXT,
            mesh_id          TEXT,
            expires_at      INTEGER NOT NULL,
            created_at      INTEGER NOT NULL,
            code_plain      TEXT,
            -- CSV of the inviter's self-advertised reachable addresses. The
            -- joiner tries each (pinned to peer_pubkey_fp) for join-confirm, so
            -- re-pair works even when the TLS source IP is a tunnel address
            -- rather than the inviter's bootstrap listener. Added by migration
            -- 20260716120000.
            candidate_addrs TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX IF NOT EXISTS idx_mesh_pending_offers_fp
            ON mesh_pending_offers (peer_pubkey_fp, direction);

        CREATE TABLE IF NOT EXISTS mesh_join_tokens (
            token_hash TEXT PRIMARY KEY,
            expires_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL
        );

        -- mesh_peers: paired members of the mesh. `peer_port` is the peer's mesh
        -- listen port (one port, many addresses); departed_at marks a peer that
        -- ran `orca mesh leave` and is no longer trusted until re-paired.
        --
        -- NOTE: `peer_addr` is the pre-cleanup scalar primary address. Migration
        -- 20260729000000 backfills it into `mesh_peer_addresses` (the multi-route
        -- source of truth) and DROPs the column. The baseline keeps it so the
        -- migration's backfill+drop has a column to read on a fresh DB. Peer
        -- reachability lives in `mesh_peer_addresses`; `peer_port` stays (a single
        -- listen port is a peer property, not an address smell).
        CREATE TABLE IF NOT EXISTS mesh_peers (
            peer_id       TEXT PRIMARY KEY,
            peer_hostname TEXT NOT NULL,
            peer_addr     TEXT NOT NULL DEFAULT '',
            peer_port     INTEGER NOT NULL DEFAULT 12002,
            pubkey_fp     TEXT,
            ca_cert_pem   TEXT NOT NULL,
            first_seen_at INTEGER NOT NULL,
            last_seen_at  INTEGER NOT NULL,
            departed_at   INTEGER,
            -- Set once the peer has presented a server cert naming its id; from
            -- then on a cert without that name is refused. See
            -- 20261013000000__mesh_peers_identity_pinned.
            identity_pinned_at INTEGER,
            bound_envelopes    INTEGER NOT NULL DEFAULT 0
        );

        CREATE TABLE IF NOT EXISTS mesh_seen_nonces (
            nonce      TEXT PRIMARY KEY,
            method     TEXT NOT NULL,
            sender     TEXT NOT NULL,
            expires_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_mesh_seen_nonces_expires_at
            ON mesh_seen_nonces (expires_at);

        CREATE TABLE IF NOT EXISTS mesh_nonce_counts (
            scope TEXT PRIMARY KEY,
            n     INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mesh_secure_registry (
            id         TEXT PRIMARY KEY,
            member_id  TEXT NOT NULL,
            state      TEXT NOT NULL,
            ca_fp      TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            signature  TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mesh_policy (
            id         TEXT PRIMARY KEY,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            ca_fp      TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            signature  TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mesh_demotion (
            id         INTEGER PRIMARY KEY CHECK (id = 1),
            demoted_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS mesh_self (
            id                       INTEGER PRIMARY KEY CHECK (id = 1),
            secure              INTEGER NOT NULL DEFAULT 0,
            mesh_id                   TEXT,
            ca_previous_expires_at   INTEGER,
            set_at                   INTEGER NOT NULL
        );

        -- Config store: typed, host-owned rows that drive the scheduler,
        -- services, backups, NFS watches, chown sweeps, etc.
        CREATE TABLE IF NOT EXISTS config_rows (
            id          TEXT PRIMARY KEY,
            host_owner  TEXT NOT NULL,
            noun        TEXT NOT NULL,
            name        TEXT NOT NULL,
            json        TEXT NOT NULL,
            is_replica  INTEGER NOT NULL DEFAULT 0,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_by  TEXT NOT NULL DEFAULT 'local',
            UNIQUE (noun, name, host_owner)
        );
        CREATE INDEX IF NOT EXISTS idx_config_rows_noun  ON config_rows(noun);
        CREATE INDEX IF NOT EXISTS idx_config_rows_owner ON config_rows(host_owner);

        -- Command-log for delete replication. A hard DELETE of any replicated
        -- row also appends a durable op here; the op replicates (LWW on
        -- stamp_ms) so peers replay it and physically remove their own copy,
        -- instead of gossiping the still-live row back and resurrecting it. See
        -- replication_ops.rs. op_id is a uuidv7; (entity, key_val) is the
        -- last-write-wins register key; op is 'delete' | 'upsert'.
        CREATE TABLE IF NOT EXISTS replication_ops (
            op_id     TEXT PRIMARY KEY,
            entity    TEXT NOT NULL,
            key_col   TEXT NOT NULL,
            key_val   TEXT NOT NULL,
            op        TEXT NOT NULL,
            origin    TEXT NOT NULL,
            stamp_ms  INTEGER NOT NULL,
            local_origin INTEGER NOT NULL DEFAULT 0,
            UNIQUE (entity, key_val)
        );
        CREATE INDEX IF NOT EXISTS idx_replication_ops_pending
            ON replication_ops(op) WHERE op = 'delete';

        CREATE TABLE IF NOT EXISTS config_history (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            row_id      TEXT NOT NULL,
            prior_json  TEXT NOT NULL,
            changed_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            changed_by  TEXT NOT NULL DEFAULT 'local'
        );
        CREATE INDEX IF NOT EXISTS idx_config_history_row ON config_history(row_id);

        CREATE TABLE IF NOT EXISTS config_schemas (
            noun             TEXT PRIMARY KEY,
            schema_json      TEXT NOT NULL,
            sensitive_fields TEXT NOT NULL DEFAULT '[]',
            registered_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        );

        -- Scheduler run history — one row per periodic-loop tick.
        CREATE TABLE IF NOT EXISTS scheduler_runs (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            job_name    TEXT NOT NULL,
            started_at  TEXT NOT NULL,
            finished_at TEXT NOT NULL,
            ok          INTEGER NOT NULL,
            error       TEXT,
            duration_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_scheduler_runs_job_started
            ON scheduler_runs(job_name, started_at DESC);

        -- host_addressing: this host's multi-channel routes (display name,
        -- LAN v4/v6, Tailscale, FQDN, …). PK = (key, value) so a dual-homed
        -- host can store every valid address of a kind as an equal row (e.g.
        -- both a wired and a wireless LAN IPv4). Rebuilt by the host_identity
        -- refresh job. Mirrors the dial-target snapshot mesh/ping shares with
        -- peers.
        --
        -- NOTE: `key`/`detected_at` are the pre-cleanup names; migration
        -- 20260728000000 renames them to `kind`/`last_seen_at` to match the
        -- shared `Route` model + `mesh_peer_addresses`. The baseline keeps the
        -- old names so migration 20260715120000 (which rebuilds this table and
        -- reads `key`/`detected_at`) still works on a fresh DB; the rename runs
        -- last and converges every DB on the clean names.
        CREATE TABLE IF NOT EXISTS host_addressing (
            key         TEXT NOT NULL,
            value       TEXT NOT NULL,
            source      TEXT NOT NULL,
            detected_at INTEGER NOT NULL,
            PRIMARY KEY (key, value)
        );

        -- mesh_peer_addresses: per-peer multi-channel address records, mirrored
        -- in via mesh/ping. Augments mesh_peers (which holds a single primary
        -- addr) with every kind we've seen.
        CREATE TABLE IF NOT EXISTS mesh_peer_addresses (
            peer_id      TEXT NOT NULL,
            kind         TEXT NOT NULL,
            value        TEXT NOT NULL,
            source       TEXT NOT NULL,
            last_seen_at INTEGER NOT NULL,
            PRIMARY KEY (peer_id, kind, value),
            FOREIGN KEY (peer_id) REFERENCES mesh_peers(peer_id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_mesh_peer_addresses_peer
            ON mesh_peer_addresses(peer_id);

        -- claim_identity: stable orca UUIDv7 per non-peer child a host runs
        -- (docker container, proxmox vm/lxc). Natural-key columns
        -- (provider, provider_instance, kind, native_id) are searchable
        -- ATTRIBUTES for correlation; `uuid` is a minted UUIDv7, never derived
        -- from them. See migration 20260716000000.
        CREATE TABLE IF NOT EXISTS claim_identity (
            provider          TEXT NOT NULL,
            provider_instance TEXT NOT NULL,
            kind              TEXT NOT NULL,
            native_id         TEXT NOT NULL,
            uuid              TEXT NOT NULL,
            minted_at         INTEGER NOT NULL,
            PRIMARY KEY (provider, provider_instance, kind, native_id)
        );
        CREATE INDEX IF NOT EXISTS idx_claim_identity_uuid ON claim_identity(uuid);

        -- REST/MCP API bearer tokens. token_hash is sha256(plaintext); the
        -- raw token is returned exactly once from auth.token_create and is
        -- never recoverable from the DB. See project_rest_auth_design.md.
        CREATE TABLE IF NOT EXISTS api_tokens (
            id           TEXT PRIMARY KEY,
            name         TEXT NOT NULL UNIQUE,
            token_hash   TEXT NOT NULL UNIQUE,
            -- See 20261230000000__api_tokens_super_admin.
            role         TEXT NOT NULL CHECK (role IN ('super-admin','admin','read')),
            created_at   TEXT NOT NULL,
            last_used_at TEXT,
            expires_at   TEXT,
            -- Issuing user. NULL for tokens minted before user binding existed
            -- (pre-2026-05-29). New tokens record the authenticated operator
            -- so REST bearer-auth produces a CallerIdentity for mesh/exec
            -- caller-token minting. See [[project-remote-exec-full-fix]] S4.
            user_id      TEXT,
            -- Opt-in: a read token with can_mutate = 1 may invoke DATA_MUTATION
            -- tools that would otherwise need admin. Never reaches control-plane
            -- admin tools. Default off. See 20260707000000__auth_can_mutate.
            can_mutate   INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_api_tokens_hash ON api_tokens(token_hash);

        -- Web-UI account auth. Per project_rest_auth_v2.md:
        --   * username UNIQUE is case-insensitive — username_lower is the canonical key.
        --   * password_hash is argon2id (encoded form: "$argon2id$...").
        --   * sessions slide on every authenticated request (last_used_at, expires_at refresh).
        -- users is ONE shared pool replicated across every paired host (any host
        -- may write; last-write-wins on `updated_at`), so any admin can sign in
        -- on any machine/UI. See project_unified_mesh_state.md (shared policy).
        CREATE TABLE IF NOT EXISTS users (
            id                  TEXT PRIMARY KEY,
            username            TEXT NOT NULL,
            username_lower      TEXT NOT NULL UNIQUE,
            password_hash       TEXT NOT NULL,
            -- See 20261027000000__users_role_vocabulary.
            role                TEXT NOT NULL CHECK (role IN ('admin','member','read-only','read','user','super-admin')),
            created_at          TEXT NOT NULL,
            password_updated_at TEXT NOT NULL,
            updated_at          TEXT NOT NULL DEFAULT '1970-01-01T00:00:00Z',
            -- Optional contact address for per-user notification routing. NULL
            -- until set; replicated with the row. See 20260914000000__users_email.
            email               TEXT
        );

        CREATE TABLE IF NOT EXISTS sessions (
            id           TEXT PRIMARY KEY,
            user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at   TEXT NOT NULL,
            last_used_at TEXT NOT NULL,
            expires_at   TEXT NOT NULL,
            revoked_at   TEXT,
            -- Opt-in mirror of api_tokens.can_mutate for browser sessions.
            -- Default off. See 20260707000000__auth_can_mutate.
            can_mutate   INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_sessions_user_active
            ON sessions(user_id, expires_at) WHERE revoked_at IS NULL;

        -- This host's own system-snapshot timeseries. Telemetry is local-only
        -- and fetched on demand (mesh::peer_info) — it is never mirrored across
        -- the mesh, so every row belongs to this host. snapshot_at_unix PK makes
        -- a duplicate insert a no-op (INSERT OR IGNORE). Retention cap enforced
        -- inside host_status::insert_status. See migration
        -- 20260731000000__host_status_single_host for the collapse from the old
        -- per-peer (peer_id, source) shape.
        CREATE TABLE IF NOT EXISTS host_status (
            snapshot_at_unix INTEGER PRIMARY KEY,
            payload_json     TEXT    NOT NULL,
            received_at_unix INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_host_status_time
            ON host_status (snapshot_at_unix DESC);

        -- Generic endpoint registry. ONE core-migrated table shared by every
        -- thin endpoint_resource! plugin (proxmox, docker, ntfy, dockge,
        -- homeassistant, …). Rows are provider-tagged; the derive scopes reads
        -- to its own provider client-side. Secrets are NEVER stored here — they
        -- continue to route to the secrets store. Living in apply_schema (not a
        -- per-plugin SchemaFragment) is the whole fix for subprocess plugins:
        -- their fragment is process-local to the plugin binary and never reaches
        -- the daemon, so `proxmox_endpoints` never existed → 'no such table'.
        -- See the endpoint_resource derive (shared mode) and
        -- 20260725000000__endpoints_generic_table.
        -- NOTE: `addresses` here is the pre-cleanup name; migration
        -- 20260728000000 renames it to `routes` (the Route/Routes model). The
        -- baseline keeps the old name so the historical migrations that run
        -- before it on a fresh DB still reference an existing column — the
        -- rename runs last and converges every DB (fresh + fleet) on `routes`.
        CREATE TABLE IF NOT EXISTS endpoints (
            id             TEXT PRIMARY KEY,
            provider       TEXT NOT NULL,
            name           TEXT NOT NULL,
            addresses      TEXT NOT NULL DEFAULT '[]',
            enabled        INTEGER NOT NULL DEFAULT 1,
            auth_principal TEXT,
            insecure       INTEGER,
            created_at     TEXT,
            updated_at     INTEGER,
            UNIQUE(provider, name)
        );
        