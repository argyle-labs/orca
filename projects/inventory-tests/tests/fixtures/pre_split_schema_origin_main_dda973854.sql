CREATE TABLE learning_progress (
            key   TEXT PRIMARY KEY,
            value TEXT NOT NULL
        , uuidv7 TEXT);
CREATE TABLE session_events (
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
CREATE INDEX idx_se_session   ON session_events(session);
CREATE INDEX idx_se_project   ON session_events(project);
CREATE INDEX idx_se_important ON session_events(important);
CREATE INDEX idx_se_timestamp ON session_events(timestamp);
CREATE VIRTUAL TABLE session_events_fts
            USING fts5(id UNINDEXED, content, content='session_events', content_rowid='rowid');
CREATE TRIGGER se_fts_insert
            AFTER INSERT ON session_events BEGIN
                INSERT INTO session_events_fts(rowid, id, content)
                VALUES (new.rowid, new.id, new.content);
            END;
CREATE TRIGGER se_fts_delete
            AFTER DELETE ON session_events BEGIN
                INSERT INTO session_events_fts(session_events_fts, rowid, id, content)
                VALUES ('delete', old.rowid, old.id, old.content);
            END;
CREATE TABLE mcp_servers (
            name       TEXT PRIMARY KEY,
            command    TEXT NOT NULL,
            args       TEXT NOT NULL DEFAULT '[]',
            env        TEXT NOT NULL DEFAULT '{}',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE mcp_tool_mappings (
            orca_tool       TEXT PRIMARY KEY,
            mcp_name        TEXT NOT NULL REFERENCES mcp_servers(name) ON DELETE CASCADE,
            external_tool   TEXT NOT NULL,
            match_type      TEXT NOT NULL DEFAULT 'explicit',
            confidence      REAL,
            enabled         INTEGER NOT NULL DEFAULT 1,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            verified_at     TEXT
        , uuidv7 TEXT);
CREATE INDEX idx_mtm_mcp     ON mcp_tool_mappings(mcp_name);
CREATE INDEX idx_mtm_enabled ON mcp_tool_mappings(enabled);
CREATE TABLE schema_databases (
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
        , uuidv7 TEXT, tls TEXT);
CREATE TABLE openapi_specs (
            name        TEXT PRIMARY KEY,
            url         TEXT,
            source_mcp  TEXT,
            spec_json   TEXT,
            cached_at   TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE plugins (
            id                TEXT PRIMARY KEY,
            manifest_path     TEXT NOT NULL,
            tier              TEXT NOT NULL DEFAULT 'personal',
            -- Transport columns (mcp_command/mcp_args/mcp_env/mcp_url/mcp_token_env)
            -- and `mode` are dropped by migrations:
            --   20260530130000__plugins_drop_mode
            --   20260530140000__plugins_drop_mcp_transport
            -- Kept in CREATE TABLE so fresh + migrated dbs converge on the same
            -- final schema after migrations run.
            context_injection TEXT NOT NULL DEFAULT 'minimal',
            command_map       TEXT NOT NULL DEFAULT '{}',
            nav_links         TEXT NOT NULL DEFAULT '[]',
            search_tools      TEXT NOT NULL DEFAULT '[]',
            specs_dir         TEXT,
            enabled           INTEGER NOT NULL DEFAULT 1,
            created_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE plugin_credentials (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            synced_at  TEXT,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (plugin_id, key)
        );
CREATE TABLE plugin_data (
            plugin_id  TEXT NOT NULL,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (plugin_id, key)
        );
CREATE TABLE plugin_deps (
            parent_id  TEXT NOT NULL,
            dep_id     TEXT NOT NULL, uuidv7 TEXT,
            PRIMARY KEY (parent_id, dep_id)
        );
CREATE TABLE plugin_types (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            type_name      TEXT NOT NULL,
            fq_type_id     TEXT NOT NULL UNIQUE,
            schema_version TEXT NOT NULL,
            schema_json    TEXT NOT NULL,
            sensitivity    TEXT NOT NULL DEFAULT 'general'
                           CHECK (sensitivity IN ('general','sensitive')),
            declared_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (plugin_id, type_name)
        );
CREATE INDEX idx_plugin_types_fq ON plugin_types(fq_type_id);
CREATE TABLE plugin_tools (
            plugin_id        TEXT NOT NULL,
            plugin_namespace TEXT NOT NULL DEFAULT '',
            name             TEXT NOT NULL,
            fq_name          TEXT NOT NULL UNIQUE,
            description      TEXT NOT NULL,
            input_schema     TEXT NOT NULL,
            sensitivity      TEXT NOT NULL DEFAULT 'general'
                             CHECK (sensitivity IN ('general','sensitive')),
            declared_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT, tool_id TEXT,
            PRIMARY KEY (plugin_id, name)
        );
CREATE INDEX idx_plugin_tools_fq ON plugin_tools(fq_name);
CREATE TABLE plugin_installs (
            system_id         TEXT NOT NULL,
            plugin_id         TEXT NOT NULL,
            channel           TEXT NOT NULL DEFAULT 'latest'
                              CHECK (channel IN ('latest','latest-rc','locked')),
            locked_version    TEXT,
            desired_version   TEXT,
            installed_version TEXT,
            installed_at      TEXT,
            updated_at        TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (system_id, plugin_id),
            CHECK (channel != 'locked' OR locked_version IS NOT NULL)
        );
CREATE INDEX idx_plugin_installs_plugin ON plugin_installs(plugin_id);
CREATE TABLE oauth_tokens (
            service       TEXT PRIMARY KEY,
            access_token  TEXT NOT NULL,
            refresh_token TEXT,
            expires_at    TEXT,
            updated_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE llm_providers (
            name       TEXT PRIMARY KEY,
            url        TEXT NOT NULL,
            kind       TEXT NOT NULL DEFAULT 'lmstudio',
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE models (
            id         TEXT PRIMARY KEY,
            provider   TEXT NOT NULL,
            endpoint   TEXT,
            model_name TEXT NOT NULL,
            is_default INTEGER NOT NULL DEFAULT 0,
            enabled    INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE UNIQUE INDEX models_one_default
            ON models(is_default) WHERE is_default = 1;
CREATE TABLE doc_roots (
            name        TEXT PRIMARY KEY,
            path        TEXT NOT NULL,
            description TEXT,
            enabled     INTEGER NOT NULL DEFAULT 1,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE doc_ignore_patterns (
            pattern    TEXT PRIMARY KEY,
            created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE settings (
            key        TEXT PRIMARY KEY,
            value      TEXT NOT NULL,
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE feature_flags (
            name       TEXT PRIMARY KEY,
            enabled    INTEGER NOT NULL CHECK (enabled IN (0, 1)),
            updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE profiles (
            id              TEXT PRIMARY KEY,
            name            TEXT NOT NULL,
            owner_user_id   TEXT NOT NULL,
            description     TEXT,
            created_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at      TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            UNIQUE (owner_user_id, name)
        );
CREATE INDEX idx_profiles_owner ON profiles(owner_user_id);
CREATE TABLE profile_shares (
            profile_id  TEXT NOT NULL,
            user_id     TEXT NOT NULL,
            role        TEXT NOT NULL CHECK (role IN ('viewer','collaborator')),
            shared_at   TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (profile_id, user_id),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );
CREATE INDEX idx_profile_shares_user ON profile_shares(user_id);
CREATE TABLE user_active_profile (
            user_id     TEXT PRIMARY KEY,
            profile_id  TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );
CREATE TABLE profile_credentials (
            profile_id  TEXT NOT NULL,
            key         TEXT NOT NULL,
            value       TEXT NOT NULL,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')), uuidv7 TEXT,
            PRIMARY KEY (profile_id, key),
            FOREIGN KEY (profile_id) REFERENCES profiles(id) ON DELETE CASCADE
        );
CREATE TABLE secrets (
            name        TEXT PRIMARY KEY,
            backend     TEXT NOT NULL,
            ref_path    TEXT NOT NULL DEFAULT '',
            description TEXT,
            created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE mesh_pending_offers (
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
CREATE INDEX idx_mesh_pending_offers_fp
            ON mesh_pending_offers (peer_pubkey_fp, direction);
CREATE TABLE mesh_join_tokens (
            token_hash TEXT PRIMARY KEY,
            expires_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL
        );
CREATE TABLE mesh_peers (
            peer_id       TEXT PRIMARY KEY,
            peer_hostname TEXT NOT NULL,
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
CREATE TABLE mesh_seen_nonces (
            nonce      TEXT PRIMARY KEY,
            method     TEXT NOT NULL,
            sender     TEXT NOT NULL,
            expires_at INTEGER NOT NULL
        );
CREATE INDEX idx_mesh_seen_nonces_expires_at
            ON mesh_seen_nonces (expires_at);
CREATE TABLE mesh_nonce_counts (
            scope TEXT PRIMARY KEY,
            n     INTEGER NOT NULL
        );
CREATE TABLE mesh_secure_registry (
            id         TEXT PRIMARY KEY,
            member_id  TEXT NOT NULL,
            state      TEXT NOT NULL,
            ca_fp      TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            signature  TEXT NOT NULL
        );
CREATE TABLE mesh_policy (
            id         TEXT PRIMARY KEY,
            key        TEXT NOT NULL,
            value      TEXT NOT NULL,
            ca_fp      TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            signature  TEXT NOT NULL
        );
CREATE TABLE mesh_demotion (
            id         INTEGER PRIMARY KEY CHECK (id = 1),
            demoted_at INTEGER NOT NULL
        );
CREATE TABLE mesh_self (
            id                       INTEGER PRIMARY KEY CHECK (id = 1),
            secure              INTEGER NOT NULL DEFAULT 0,
            mesh_id                   TEXT,
            ca_previous_expires_at   INTEGER,
            set_at                   INTEGER NOT NULL
        );
CREATE TABLE config_rows (
            id          TEXT PRIMARY KEY,
            host_owner  TEXT NOT NULL,
            noun        TEXT NOT NULL,
            name        TEXT NOT NULL,
            json        TEXT NOT NULL,
            is_replica  INTEGER NOT NULL DEFAULT 0,
            updated_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            updated_by  TEXT NOT NULL DEFAULT 'local', uuidv7 TEXT,
            UNIQUE (noun, name, host_owner)
        );
CREATE INDEX idx_config_rows_noun  ON config_rows(noun);
CREATE INDEX idx_config_rows_owner ON config_rows(host_owner);
CREATE TABLE replication_ops (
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
CREATE INDEX idx_replication_ops_pending
            ON replication_ops(op) WHERE op = 'delete';
CREATE TABLE config_history (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            row_id      TEXT NOT NULL,
            prior_json  TEXT NOT NULL,
            changed_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
            changed_by  TEXT NOT NULL DEFAULT 'local'
        , uuidv7 TEXT);
CREATE INDEX idx_config_history_row ON config_history(row_id);
CREATE TABLE config_schemas (
            noun             TEXT PRIMARY KEY,
            schema_json      TEXT NOT NULL,
            sensitive_fields TEXT NOT NULL DEFAULT '[]',
            registered_at    TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
        , uuidv7 TEXT);
CREATE TABLE scheduler_runs (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            job_name    TEXT NOT NULL,
            started_at  TEXT NOT NULL,
            finished_at TEXT NOT NULL,
            ok          INTEGER NOT NULL,
            error       TEXT,
            duration_ms INTEGER NOT NULL
        , uuidv7 TEXT);
CREATE INDEX idx_scheduler_runs_job_started
            ON scheduler_runs(job_name, started_at DESC);
CREATE TABLE mesh_peer_addresses (
            peer_id      TEXT NOT NULL,
            kind         TEXT NOT NULL,
            value        TEXT NOT NULL,
            source       TEXT NOT NULL,
            last_seen_at INTEGER NOT NULL, uuidv7 TEXT,
            PRIMARY KEY (peer_id, kind, value),
            FOREIGN KEY (peer_id) REFERENCES mesh_peers(peer_id) ON DELETE CASCADE
        );
CREATE INDEX idx_mesh_peer_addresses_peer
            ON mesh_peer_addresses(peer_id);
CREATE TABLE claim_identity (
            provider          TEXT NOT NULL,
            provider_instance TEXT NOT NULL,
            kind              TEXT NOT NULL,
            native_id         TEXT NOT NULL,
            uuid              TEXT NOT NULL,
            minted_at         INTEGER NOT NULL,
            PRIMARY KEY (provider, provider_instance, kind, native_id)
        );
CREATE INDEX idx_claim_identity_uuid ON claim_identity(uuid);
CREATE TABLE api_tokens (
            id           TEXT PRIMARY KEY,
            name         TEXT NOT NULL UNIQUE,
            token_hash   TEXT NOT NULL UNIQUE,
            role         TEXT NOT NULL CHECK (role IN ('admin','read')),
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
CREATE INDEX idx_api_tokens_hash ON api_tokens(token_hash);
CREATE TABLE sessions (
            id           TEXT PRIMARY KEY,
            user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            created_at   TEXT NOT NULL,
            last_used_at TEXT NOT NULL,
            expires_at   TEXT NOT NULL,
            revoked_at   TEXT,
            -- Opt-in mirror of api_tokens.can_mutate for browser sessions.
            -- Default off. See 20260707000000__auth_can_mutate.
            can_mutate   INTEGER NOT NULL DEFAULT 0
        , client TEXT CHECK (client IS NULL OR client <> ''), client_verified INTEGER NOT NULL DEFAULT 0, insecure INTEGER NOT NULL DEFAULT 0);
CREATE INDEX idx_sessions_user_active
            ON sessions(user_id, expires_at) WHERE revoked_at IS NULL;
CREATE TABLE endpoints (
            id             TEXT PRIMARY KEY,
            provider       TEXT NOT NULL,
            name           TEXT NOT NULL,
            routes      TEXT NOT NULL DEFAULT '[]',
            enabled        INTEGER NOT NULL DEFAULT 1,
            auth_principal TEXT,
            insecure       INTEGER,
            created_at     TEXT,
            updated_at     INTEGER, config TEXT NOT NULL DEFAULT '{}',
            UNIQUE(provider, name)
        );
CREATE TABLE unit_identities (
    name TEXT PRIMARY KEY,
    uuid TEXT NOT NULL,
    routes TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE INDEX unit_identities_uuid ON unit_identities(uuid);
CREATE TABLE mounts (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    share_id TEXT NOT NULL,
    host TEXT NOT NULL,
    target TEXT NOT NULL,
    guest TEXT,
    remount_policy TEXT,
    health TEXT NOT NULL DEFAULT 'missing',
    active_route TEXT,
    active_options TEXT,
    drift INTEGER NOT NULL DEFAULT 0,
    multi_mounted INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at INTEGER NOT NULL DEFAULT 0,
    UNIQUE(host, name)
);
CREATE TABLE managed_mounts (
    name TEXT PRIMARY KEY,
    backend TEXT NOT NULL,
    kind TEXT NOT NULL,
    source TEXT NOT NULL,
    failover_sources TEXT,
    target TEXT NOT NULL,
    fstype TEXT NOT NULL,
    options TEXT,
    credential TEXT,
    remount_policy TEXT,
    routes TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE TABLE shares (
    name TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    backend TEXT NOT NULL,
    fstype TEXT NOT NULL,
    options TEXT NOT NULL,
    credential TEXT,
    replication TEXT,
    sync_targets TEXT NOT NULL DEFAULT '[]',
    fleet_export INTEGER NOT NULL DEFAULT 0,
    routes TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE replications (
    name TEXT PRIMARY KEY,
    id TEXT NOT NULL,
    provider TEXT NOT NULL,
    folder TEXT NOT NULL,
    mode TEXT,
    source TEXT,
    members TEXT,
    routes TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE config_source_signers (
    id TEXT PRIMARY KEY,
    principal TEXT NOT NULL UNIQUE,
    user_id TEXT NOT NULL,
    bound_at_ms INTEGER NOT NULL,
    bound_by TEXT NOT NULL
);
CREATE TABLE config_source_objects (
    host_owner TEXT NOT NULL,
    noun TEXT NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    applied_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host_owner, noun, name)
);
CREATE TABLE config_source_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    applied_commit TEXT,
    held_json TEXT,
    refused_commit TEXT
);
CREATE TABLE config_source_events (
    id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL,
    commit_sha TEXT NOT NULL,
    step TEXT NOT NULL,
    actor TEXT NOT NULL,
    detail TEXT NOT NULL
);
CREATE TABLE config_source_grants (
    commit_sha TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    username TEXT NOT NULL,
    authority TEXT NOT NULL,
    approved_at_ms INTEGER NOT NULL
);
CREATE TABLE config_source_retries (
    id TEXT PRIMARY KEY,
    commit_sha TEXT NOT NULL UNIQUE,
    count INTEGER NOT NULL
);
CREATE TABLE config_source_deliveries (
    id TEXT PRIMARY KEY,
    at_ms INTEGER NOT NULL
);
CREATE TABLE config_source_proposals (
    id TEXT PRIMARY KEY,
    setting TEXT,
    value TEXT,
    document TEXT NOT NULL,
    branch TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    repo_url TEXT NOT NULL,
    number INTEGER NOT NULL,
    url TEXT NOT NULL,
    status TEXT NOT NULL,
    opened_at_ms INTEGER NOT NULL
);
CREATE TABLE rollout_releases (
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    latest TEXT,
    error TEXT,
    checked_at TEXT NOT NULL,
    PRIMARY KEY (artifact, channel)
);
CREATE TABLE rollout_release_checks (
    artifact TEXT NOT NULL,
    version TEXT NOT NULL,
    rejected INTEGER NOT NULL,
    reason TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    retry_after INTEGER NOT NULL,
    PRIMARY KEY (artifact, version)
);
CREATE TABLE rollout_plans (
    id TEXT PRIMARY KEY,
    artifact TEXT NOT NULL,
    channel TEXT NOT NULL,
    version TEXT NOT NULL,
    state TEXT NOT NULL,
    seq INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    policy_revision TEXT NOT NULL,
    plan TEXT NOT NULL,
    UNIQUE (artifact, channel, version, policy_revision)
);
CREATE INDEX rollout_plans_state ON rollout_plans(state, created_at);
CREATE TABLE rollout_policy (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    source TEXT NOT NULL,
    revision TEXT NOT NULL,
    origin TEXT NOT NULL,
    applied_at TEXT NOT NULL,
    applied_by_user_id TEXT NOT NULL,
    applied_by_username TEXT NOT NULL
);
CREATE TABLE rollout_notices (
    key TEXT PRIMARY KEY,
    message TEXT NOT NULL,
    at INTEGER NOT NULL
);
CREATE TABLE rollout_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id TEXT NOT NULL,
    at TEXT NOT NULL,
    entry TEXT NOT NULL
);
CREATE INDEX rollout_audit_plan ON rollout_audit(plan_id, id);
CREATE TABLE view_offers (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    verb TEXT NOT NULL,
    args TEXT NOT NULL,
    offered_at INTEGER NOT NULL,
    UNIQUE (user_id, verb, args)
);
CREATE TABLE schema_migrations (
            version    INTEGER PRIMARY KEY,
            slug       TEXT NOT NULL,
            applied_at INTEGER NOT NULL
        );
CREATE TABLE ntfy_endpoints (
    name       TEXT PRIMARY KEY,
    base_url   TEXT NOT NULL,
    topic      TEXT NOT NULL,
    token      TEXT,
    enabled    INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);
CREATE TABLE host_capabilities (
    provider     TEXT PRIMARY KEY,
    state        TEXT NOT NULL,
    last_probed  INTEGER NOT NULL,
    reason       TEXT,
    detail       TEXT
);
CREATE TABLE dismissable_notifications (
    key         TEXT PRIMARY KEY,
    -- Origin of the notification, e.g. `unraid@<host>`, `diagnostics:proxmox`.
    source      TEXT NOT NULL,
    -- The source's own id for this notification, used to dismiss it back at the
    -- source (e.g. an unraid notification id). NULL when the source has no
    -- addressable id or cannot be dismissed remotely.
    source_ref  TEXT,
    -- `info` | `warn` | `error` | `critical`.
    severity    TEXT NOT NULL,
    -- Whether the user can act on this (drives audience + surfaces a fix link).
    actionable  INTEGER NOT NULL DEFAULT 0,
    -- Optional remediation, JSON: external URL and/or in-orca deep link
    -- (provider + repair_id, or unit + action). NULL when not fixable.
    fix         TEXT,
    title       TEXT NOT NULL,
    body        TEXT,
    -- `user` | `system`. Derived on raise: user iff severity>=error OR actionable.
    audience    TEXT NOT NULL,
    -- `active` | `dismissed` | `suppressed`.
    state       TEXT NOT NULL DEFAULT 'active',
    -- Optional user targeting; NULL = not targeted at a specific user.
    user_id     TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE INDEX idx_dismissable_notifications_state_audience
    ON dismissable_notifications (state, audience, updated_at);
CREATE TABLE "host_addressing" (
    kind         TEXT NOT NULL,
    value       TEXT NOT NULL,
    source      TEXT NOT NULL,
    last_seen_at INTEGER NOT NULL, uuidv7 TEXT,
    PRIMARY KEY (kind, value)
);
CREATE UNIQUE INDEX idx_plugins_uuidv7 ON plugins(uuidv7);
CREATE TRIGGER plugins_uuidv7_autofill
AFTER INSERT ON plugins
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugins SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_mcp_servers_uuidv7 ON mcp_servers(uuidv7);
CREATE TRIGGER mcp_servers_uuidv7_autofill
AFTER INSERT ON mcp_servers
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE mcp_servers SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_mcp_tool_mappings_uuidv7 ON mcp_tool_mappings(uuidv7);
CREATE TRIGGER mcp_tool_mappings_uuidv7_autofill
AFTER INSERT ON mcp_tool_mappings
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE mcp_tool_mappings SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_schema_databases_uuidv7 ON schema_databases(uuidv7);
CREATE TRIGGER schema_databases_uuidv7_autofill
AFTER INSERT ON schema_databases
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE schema_databases SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_openapi_specs_uuidv7 ON openapi_specs(uuidv7);
CREATE TRIGGER openapi_specs_uuidv7_autofill
AFTER INSERT ON openapi_specs
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE openapi_specs SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_oauth_tokens_uuidv7 ON oauth_tokens(uuidv7);
CREATE TRIGGER oauth_tokens_uuidv7_autofill
AFTER INSERT ON oauth_tokens
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE oauth_tokens SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_llm_providers_uuidv7 ON llm_providers(uuidv7);
CREATE TRIGGER llm_providers_uuidv7_autofill
AFTER INSERT ON llm_providers
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE llm_providers SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_models_uuidv7 ON models(uuidv7);
CREATE TRIGGER models_uuidv7_autofill
AFTER INSERT ON models
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE models SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_doc_roots_uuidv7 ON doc_roots(uuidv7);
CREATE TRIGGER doc_roots_uuidv7_autofill
AFTER INSERT ON doc_roots
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE doc_roots SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_doc_ignore_patterns_uuidv7 ON doc_ignore_patterns(uuidv7);
CREATE TRIGGER doc_ignore_patterns_uuidv7_autofill
AFTER INSERT ON doc_ignore_patterns
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE doc_ignore_patterns SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_settings_uuidv7 ON settings(uuidv7);
CREATE TRIGGER settings_uuidv7_autofill
AFTER INSERT ON settings
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE settings SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_feature_flags_uuidv7 ON feature_flags(uuidv7);
CREATE TRIGGER feature_flags_uuidv7_autofill
AFTER INSERT ON feature_flags
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE feature_flags SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_secrets_uuidv7 ON secrets(uuidv7);
CREATE TRIGGER secrets_uuidv7_autofill
AFTER INSERT ON secrets
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE secrets SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_config_schemas_uuidv7 ON config_schemas(uuidv7);
CREATE TRIGGER config_schemas_uuidv7_autofill
AFTER INSERT ON config_schemas
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE config_schemas SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_learning_progress_uuidv7 ON learning_progress(uuidv7);
CREATE TRIGGER learning_progress_uuidv7_autofill
AFTER INSERT ON learning_progress
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE learning_progress SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_user_active_profile_uuidv7 ON user_active_profile(uuidv7);
CREATE TRIGGER user_active_profile_uuidv7_autofill
AFTER INSERT ON user_active_profile
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE user_active_profile SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_credentials_uuidv7 ON plugin_credentials(uuidv7);
CREATE TRIGGER plugin_credentials_uuidv7_autofill
AFTER INSERT ON plugin_credentials
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_credentials SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_data_uuidv7 ON plugin_data(uuidv7);
CREATE TRIGGER plugin_data_uuidv7_autofill
AFTER INSERT ON plugin_data
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_data SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_deps_uuidv7 ON plugin_deps(uuidv7);
CREATE TRIGGER plugin_deps_uuidv7_autofill
AFTER INSERT ON plugin_deps
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_deps SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_types_uuidv7 ON plugin_types(uuidv7);
CREATE TRIGGER plugin_types_uuidv7_autofill
AFTER INSERT ON plugin_types
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_types SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_tools_uuidv7 ON plugin_tools(uuidv7);
CREATE TRIGGER plugin_tools_uuidv7_autofill
AFTER INSERT ON plugin_tools
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_tools SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_plugin_installs_uuidv7 ON plugin_installs(uuidv7);
CREATE TRIGGER plugin_installs_uuidv7_autofill
AFTER INSERT ON plugin_installs
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE plugin_installs SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_profile_shares_uuidv7 ON profile_shares(uuidv7);
CREATE TRIGGER profile_shares_uuidv7_autofill
AFTER INSERT ON profile_shares
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE profile_shares SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_profile_credentials_uuidv7 ON profile_credentials(uuidv7);
CREATE TRIGGER profile_credentials_uuidv7_autofill
AFTER INSERT ON profile_credentials
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE profile_credentials SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_host_addressing_uuidv7 ON host_addressing(uuidv7);
CREATE TRIGGER host_addressing_uuidv7_autofill
AFTER INSERT ON host_addressing
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE host_addressing SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_mesh_peer_addresses_uuidv7 ON mesh_peer_addresses(uuidv7);
CREATE TRIGGER mesh_peer_addresses_uuidv7_autofill
AFTER INSERT ON mesh_peer_addresses
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE mesh_peer_addresses SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_config_history_uuidv7 ON config_history(uuidv7);
CREATE TRIGGER config_history_uuidv7_autofill
AFTER INSERT ON config_history
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE config_history SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_scheduler_runs_uuidv7 ON scheduler_runs(uuidv7);
CREATE TRIGGER scheduler_runs_uuidv7_autofill
AFTER INSERT ON scheduler_runs
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE scheduler_runs SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE UNIQUE INDEX idx_config_rows_uuidv7 ON config_rows(uuidv7);
CREATE TRIGGER config_rows_uuidv7_autofill
AFTER INSERT ON config_rows
WHEN NEW.uuidv7 IS NULL
BEGIN
    UPDATE config_rows SET uuidv7 = uuidv7() WHERE rowid = NEW.rowid;
END;
CREATE TABLE secret_grants (
    holder      TEXT NOT NULL,
    secret_name TEXT NOT NULL,
    granted_by  TEXT NOT NULL,
    created_at  TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now')),
    PRIMARY KEY (holder, secret_name)
);
CREATE TABLE schedule_owners (
    name       TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    role       TEXT NOT NULL,
    row_sha256 TEXT NOT NULL
, custody_cleared INTEGER NOT NULL DEFAULT 0);
CREATE TABLE "users" (
    id                  TEXT PRIMARY KEY,
    username            TEXT NOT NULL,
    username_lower      TEXT NOT NULL UNIQUE,
    password_hash       TEXT NOT NULL,
    role                TEXT NOT NULL CHECK (role IN ('admin','member','read-only','read','user','super-admin')),
    created_at          TEXT NOT NULL,
    password_updated_at TEXT NOT NULL,
    updated_at          TEXT NOT NULL DEFAULT '1970-01-01T00:00:00Z',
    email               TEXT
);
CREATE TRIGGER users_delete_revokes_credentials
    BEFORE DELETE ON users BEGIN
        DELETE FROM api_tokens WHERE user_id = old.id;
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = old.id AND revoked_at IS NULL;
    END;
CREATE TRIGGER users_demotion_revokes_credentials
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        DELETE FROM api_tokens
         WHERE user_id = new.id
           AND role = 'admin'
           AND new.role NOT IN ('super-admin', 'admin');
        UPDATE sessions
           SET revoked_at = strftime('%Y-%m-%dT%H:%M:%SZ', 'now')
         WHERE user_id = new.id AND revoked_at IS NULL;
    END;
CREATE TABLE approval_requests (
    id                TEXT PRIMARY KEY,
    correlation_id    TEXT NOT NULL,
    tool              TEXT NOT NULL,
    action            TEXT,
    args_hash         TEXT NOT NULL,
    risk              TEXT NOT NULL CHECK (risk IN ('low', 'medium', 'high')),
    requester_user_id TEXT NOT NULL,
    target_summary    TEXT NOT NULL,
    plan_summary      TEXT NOT NULL,
    state             TEXT NOT NULL
        CHECK (state IN ('pending', 'approved', 'denied', 'expired', 'executed')),
    created_at        INTEGER NOT NULL,
    expires_at        INTEGER NOT NULL,
    decided_by        TEXT,
    decided_at        INTEGER,
    decided_factor    TEXT
);
CREATE INDEX idx_approval_requests_state ON approval_requests(state, created_at);
CREATE INDEX idx_approval_requests_correlation ON approval_requests(correlation_id);
CREATE TABLE user_two_factor (
    user_id            TEXT PRIMARY KEY,
    enrolled           INTEGER NOT NULL DEFAULT 0,
    step_up_from_risk  TEXT CHECK (step_up_from_risk IN ('low', 'medium', 'high')),
    step_up_tools      TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX idx_plugin_tools_tool_id ON plugin_tools(tool_id);
CREATE TABLE service_endpoints (
    id          TEXT PRIMARY KEY,
    instance_id TEXT NOT NULL,
    url         TEXT NOT NULL,
    protocol    TEXT NOT NULL,
    tags        TEXT NOT NULL DEFAULT '[]',
    label       TEXT,
    updated_at  INTEGER NOT NULL,
    -- The system that created the row; only it may change where the row points over the mesh.
    origin_system_id TEXT NOT NULL
, deleted_at INTEGER);
CREATE INDEX idx_service_endpoints_instance ON service_endpoints(instance_id);
CREATE TABLE invites (
    id              TEXT PRIMARY KEY,
    token_hash      TEXT NOT NULL UNIQUE,
    created_by      TEXT NOT NULL,
    created_by_name TEXT NOT NULL,
    note            TEXT,
    grants          TEXT NOT NULL,
    send_to_kind    TEXT CHECK (send_to_kind IN ('email', 'phone')),
    send_to         TEXT,
    device_access   TEXT,
    max_uses        INTEGER NOT NULL CHECK (max_uses >= 1),
    uses            INTEGER NOT NULL DEFAULT 0 CHECK (uses >= 0 AND uses <= max_uses),
    created_at      INTEGER NOT NULL,
    expires_at      INTEGER NOT NULL,
    revoked_at      INTEGER,
    CHECK ((send_to_kind IS NULL) = (send_to IS NULL))
);
CREATE TABLE invite_redemptions (
    invite_id   TEXT NOT NULL REFERENCES invites(id) ON DELETE CASCADE,
    user_id     TEXT NOT NULL,
    username    TEXT NOT NULL,
    redeemed_at INTEGER NOT NULL
);
CREATE INDEX idx_invite_redemptions_invite ON invite_redemptions(invite_id);
CREATE TRIGGER users_delete_revokes_invites
    AFTER DELETE ON users BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END;
CREATE TRIGGER users_demotion_revokes_invites
    AFTER UPDATE OF role ON users
    WHEN (CASE new.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
       < (CASE old.role WHEN 'super-admin' THEN 4 WHEN 'admin' THEN 3
                        WHEN 'user' THEN 2 WHEN 'member' THEN 2
                        WHEN 'read-only' THEN 1 WHEN 'read' THEN 1 ELSE 0 END)
    BEGIN
        UPDATE invites
           SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER) * 1000
         WHERE created_by = old.id AND revoked_at IS NULL;
    END;
CREATE TABLE action_items (
    id          TEXT PRIMARY KEY,
    dedup_key   TEXT NOT NULL,
    tool        TEXT NOT NULL,
    code        TEXT,
    detail      TEXT NOT NULL,
    steps       TEXT NOT NULL,
    principal   TEXT,
    role        TEXT,
    state       TEXT NOT NULL DEFAULT 'pending',
    outcome     TEXT,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_action_items_pending_dedup
    ON action_items (dedup_key) WHERE state IN ('pending', 'running');
CREATE TABLE accounts (
    id          TEXT PRIMARY KEY CHECK (length(id) = 36 AND id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    unit_id     TEXT NOT NULL CHECK (length(unit_id) = 36 AND unit_id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    name        TEXT NOT NULL CHECK (name <> ''),
    kind        TEXT NOT NULL CHECK (kind IN ('os_user', 'app_user', 'api_key', 'service_token', 'ssh_key')),
    provider    TEXT NOT NULL CHECK (provider <> ''),
    roles       TEXT NOT NULL DEFAULT '[]',
    secret_ref  TEXT NOT NULL UNIQUE CHECK (secret_ref <> ''),
    managed     INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1,
    state       TEXT NOT NULL CHECK (state IN ('pending', 'active')),
    tags        TEXT NOT NULL DEFAULT '[]',
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL, owner_user_id TEXT CHECK (owner_user_id IS NULL OR owner_user_id <> ''),
    UNIQUE (unit_id, name)
);
CREATE INDEX idx_accounts_unit ON accounts(unit_id);
CREATE TABLE account_holders (
    account_id        TEXT NOT NULL REFERENCES accounts(id) ON DELETE RESTRICT,
    consumer_unit_id  TEXT NOT NULL CHECK (length(consumer_unit_id) = 36 AND consumer_unit_id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    provider          TEXT NOT NULL CHECK (provider <> ''),
    setting           TEXT NOT NULL CHECK (setting <> ''),
    created_at        INTEGER NOT NULL,
    PRIMARY KEY (account_id, consumer_unit_id, setting)
);
CREATE TABLE account_rotations (
    id          TEXT PRIMARY KEY CHECK (length(id) = 36 AND id GLOB '[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'),
    account_id  TEXT NOT NULL,
    secret_ref  TEXT NOT NULL,
    step        TEXT NOT NULL CHECK (step IN ('started', 'stored', 'applied', 'verified', 'rolling_back', 'done')),
    status      TEXT NOT NULL CHECK (status IN ('running', 'rotated', 'failed', 'rolled_back', 'rollback_incomplete', 'recovered')),
    error       TEXT,
    started_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_account_rotations_running_account
    ON account_rotations(account_id) WHERE status = 'running';
CREATE UNIQUE INDEX idx_account_rotations_running_secret
    ON account_rotations(secret_ref) WHERE status = 'running';
CREATE TABLE credential_generation (
    id          INTEGER PRIMARY KEY CHECK (id = 1),
    generation  INTEGER NOT NULL
);
CREATE TRIGGER credential_generation_session_revoke
    AFTER UPDATE OF revoked_at, user_id, can_mutate ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_session_shorten
    AFTER UPDATE OF expires_at ON sessions WHEN NEW.expires_at < OLD.expires_at BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_session_delete
    AFTER DELETE ON sessions BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_token_update
    AFTER UPDATE OF role, can_mutate, expires_at, user_id, token_hash ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_token_delete
    AFTER DELETE ON api_tokens BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_user_update
    AFTER UPDATE OF role, password_hash, username ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TRIGGER credential_generation_user_delete
    AFTER DELETE ON users BEGIN
        UPDATE credential_generation SET generation = generation + 1 WHERE id = 1;
    END;
CREATE TABLE "mesh_discovery" (
    pubkey_fp     TEXT PRIMARY KEY,
    candidate_id  TEXT NOT NULL,
    candidate_minted_at INTEGER NOT NULL DEFAULT (CAST(strftime('%s', 'now') AS INTEGER)),
    peer_id       TEXT,
    hostname      TEXT NOT NULL,
    addr          TEXT NOT NULL,
    port          INTEGER NOT NULL,
    state         TEXT NOT NULL,
    can_invite    INTEGER NOT NULL DEFAULT 0,
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL
, mesh_id TEXT, mesh_fp TEXT, mesh_name TEXT, api TEXT, tls_fp TEXT, verified_at INTEGER);
CREATE UNIQUE INDEX idx_mesh_discovery_candidate_id ON mesh_discovery(candidate_id);
CREATE TABLE foreign_meshes (
    id            TEXT PRIMARY KEY,
    mesh_id       TEXT NOT NULL,
    mesh_fp       TEXT NOT NULL,
    mesh_name     TEXT,
    verified      INTEGER NOT NULL DEFAULT 0,
    first_seen_at INTEGER NOT NULL,
    last_seen_at  INTEGER NOT NULL,
    UNIQUE (mesh_id, mesh_fp)
);
CREATE TABLE host_status (
            snapshot_at_unix INTEGER PRIMARY KEY,
            payload_json     TEXT    NOT NULL,
            received_at_unix INTEGER NOT NULL
        );
CREATE INDEX idx_host_status_time
            ON host_status (snapshot_at_unix DESC);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260523180522, 'mesh_pending_offers_code_plain', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260528120000, 'users_updated_at', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260529120000, 'api_tokens_user_id', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260530120000, 'plugin_tools_namespace', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260530130000, 'plugins_drop_mode', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260530140000, 'plugins_drop_mcp_transport', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260602120000, 'peer_update_state', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260602180000, 'peer_detail_state', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260611024546, 'ntfy_endpoints', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260615200000, 'host_capabilities', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260707000000, 'auth_can_mutate', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260714000000, 'dismissable_notifications', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260715120000, 'host_addressing_multivalue', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260716000000, 'claim_identity', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260716120000, 'pending_offer_candidate_addrs', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260724000000, 'replication_ops_command_log', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260725000000, 'endpoints_generic_table', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260728000000, 'routes_column_cleanup', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260729000000, 'mesh_peers_drop_peer_addr', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260730000000, 'drop_peer_state_tables', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260731000000, 'host_status_single_host', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000000, 'plugins_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000001, 'mcp_servers_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000002, 'mcp_tool_mappings_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000003, 'schema_databases_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000004, 'openapi_specs_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000005, 'oauth_tokens_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000006, 'llm_providers_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000007, 'models_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000008, 'doc_roots_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000009, 'doc_ignore_patterns_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000010, 'settings_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000011, 'feature_flags_uuidv7', 1798525826);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000012, 'secrets_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000013, 'config_schemas_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000014, 'learning_progress_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000015, 'user_active_profile_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000016, 'plugin_credentials_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000017, 'plugin_data_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000018, 'plugin_deps_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000019, 'plugin_types_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000020, 'plugin_tools_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000021, 'plugin_installs_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000022, 'profile_shares_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000023, 'profile_credentials_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000024, 'host_addressing_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000025, 'mesh_peer_addresses_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000026, 'config_history_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000027, 'scheduler_runs_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000028, 'config_rows_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260803000029, 'drop_orphan_peer_detail_state', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260818000001, 'heal_mesh_peer_port', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260831000000, 'drop_host_status_moved_to_metrics_db', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260914000000, 'users_email', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260926000000, 'config_rows_id_is_uuidv7', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20260927000000, 'mesh_tables_rename', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261013000000, 'mesh_peers_identity_pinned', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261016000000, 'secret_grants', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261016120000, 'endpoints_config', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261016180000, 'orca_github_token_rename', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261017000000, 'replication_ops_local_origin', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261017000001, 'replication_ops_purge_foreign', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261019000000, 'schedule_owners', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261020000000, 'replication_ops_mesh_entities', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261021000000, 'replication_ops_mesh_key_col', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261022000000, 'users_delete_revokes_credentials', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261023000000, 'mesh_join_tokens', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261025000000, 'drop_mesh_trust', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261026000000, 'mesh_seen_nonces', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261026000001, 'schedule_owners_custody_cleared', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261027000000, 'users_role_vocabulary', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261101000000, 'users_demotion_revokes_credentials', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261105000000, 'approval_requests', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261106000000, 'plugin_tools_id', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261201000000, 'service_endpoints', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261202000000, 'service_endpoints_tombstones', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261206000000, 'invites', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261208000000, 'action_items', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261209000000, 'accounts', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261217000000, 'credential_generation', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261218000000, 'schedule_cron_unix_dow', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261223000000, 'schema_databases_tls', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261225000000, 'mesh_discovery_candidate_id', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261225000001, 'account_owner', 1798525827);
INSERT INTO schema_migrations (version, slug, applied_at) VALUES (20261226000000, 'discovery_native_signin', 1798525827);
