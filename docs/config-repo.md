# Config repo

A git repository declares the fleet's configuration. Every system that has the repo configured watches it, and applies the part of each new commit that belongs to that system. Each commit is validated, planned and authorized, then either applied or held for an approver. Nothing in orca names the repository; it is one typed setting.

## The setting

`orca config source repo upsert` (role `super-admin`, runs on the local system only) stores `config_source.repo`:

| Field | Meaning |
|---|---|
| `url` | Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`. An `https://` URL never carries userinfo. An `ssh://` URL may name the ssh user, but never a password. |
| `branch` | The branch orca applies. Default `main`. |
| `checkout` | Absolute path of orca's working checkout. orca clones into it when it is absent. After that it only fetches from the configured URL and fast-forwards, and it refuses a checkout whose `origin` has changed. |
| `credential` | Name of the secret holding an `https://` access token. git receives it through a credential helper, never in a URL, an argument or an error. |
| `credentialUsername` | Username sent with the token. Default `git`. |
| `webhookSecret` | Name of the secret holding the push webhook's HMAC key. Without it, every webhook delivery is refused and orca relies on polling. |
| `pollIntervalSecs` | Seconds between polls, 30 to 86400. Default 300. |
| `allowedSigners` | Required. Absolute path, outside the checkout, of the git `allowedSignersFile` that verifies SSH-signed commits. |
| `revocationFile` | Absolute path, outside the checkout, of the git `gpg.ssh.revocationFile`. List retired keys here, and remove them from `allowedSigners`. |
| `allowUnsigned` | When set, an unsigned commit may authorize `admin` changes. It never authorizes anything higher. Default false. |

Every problem in the setting is reported at once.

## How orca runs git

Every git command runs with:
- a cleared environment, keeping only `PATH`, `HOME`, `TMPDIR`, user, locale, proxy and CA-bundle variables;
- no system or global git config;
- no terminal prompt, and ssh in batch mode;
- LFS smudging skipped;
- hooks and fsmonitor off, and `core.symlinks=false`;
- `protocol.allow=never`, except the configured URL's scheme;
- `gpg.format=ssh`, with the configured allowed-signers and revocation files.

## Layout and formats

Objects live under `config/`. The native format is `config/<system-id>/*.toml`: each top-level key is a noun, and each `[[noun]]` table is one object with a string `name`. Paths under a directory whose name starts with `_` or `.` are not objects; `config/_fleet/` holds fleet-wide documents.

orca reads the committed tree at the exact commit, through `git ls-tree` and `git cat-file --batch`, never from the working tree.
- Only regular files are read. A symlink, submodule or any other mode is a problem.
- Each file is capped at 1 MiB, and the whole `config/` tree at 16 MiB.
- A file name that is not UTF-8, and a file that is not UTF-8 text, are problems.

Formats are a seam. `contract::config_format::ConfigFileFormat` translates a file to and from the one declared-state model (`DeclaredObject`: owning system, noun, name, body, path). Core always provides the native TOML format; plugins register more with `contract::config_format::register`.

## Nouns declare their rules

A noun is declared by registering its schema with `db::config_store::register_schema(conn, noun, schema, secret_fields, RequiredAuthority)`:
- The schema carries `x-orca-authority`: `admin`, `elevated` or `billable`. A missing or unknown value means `elevated`.
- Secret fields are listed in `secret_fields`, or marked in the schema with `"x-orca-secret-ref": true`. A secret field must hold the name of a secret that exists.

## Pipeline

1. **Trigger.** A Gitea or GitHub push webhook at `POST /api/hooks/config-source` wakes the watcher. Polling is the fallback, and `orca config source sync` does the same on demand.
   - The delivery is checked on a read path before anything is written: HMAC-SHA256 over the body with a cached key, a delivery id, the sending repository (it must match the configured URL), and the branch.
   - Each address may make 30 deliveries a minute.
   - A repeated delivery id is dropped.
2. **Pull.** Fast-forward the checkout to the branch. A diverged checkout is an error.
3. **Validate.** Every problem is reported at once:
   - format problems;
   - a noun with no registered schema;
   - schema violations, which name the field path and never its value;
   - a secret field that does not name an existing secret;
   - a string that looks like a secret value;
   - the same object declared twice;
   - a UUID that is not a UUIDv7.

   Any problem rejects the commit. A rejected or failed head is not planned again until a new commit arrives.
4. **Plan.** The commit's objects for this system are compared with its live config rows:
   - an object that does not exist live is created;
   - an object the repo applied before is updated, and deleted once the repo no longer declares it;
   - an object that already exists live but was never declared by the repo is adopted, explicitly;
   - live objects the repo never declared are reported as unmanaged and left alone.
5. **Authorize, per commit.** Each change is attributed to the commit on the branch's first-parent history that introduced it, counting back from the head to the last applied commit (at most 500 commits). On the first apply, every change is attributed to the head.
   - Creates and updates need the noun's authority.
   - Deletes and adoptions need at least `elevated`.
   - `elevated` and `billable` need the `super-admin` role; `admin` needs `admin`.
   - A change is authorized when its introducing commit carries the authority, or when a `super-admin` has approved that exact commit.
   - A later commit on top never lends its authority to an earlier one.
6. **Apply or hold.** An authorized plan is applied in one transaction, and replication is told once, after the commit. Otherwise the plan is held. `orca config source status` shows it, with the commits that need approval.
   - A `super-admin` approves it with `orca config source apply --commit <held commit>`.
   - That records an approval for each introducing commit, so the same changes stay authorized under later commits.

## Commit identity

- **Signed.** git verifies the signature against `allowedSigners` and `revocationFile`. The verified principal maps to an orca user only through a signer binding, `orca config source signer upsert --principal <p> --user-id <uuidv7>` (`super-admin`, local only; bindings never replicate). The bound user's role is the commit's authority.
- **Unsigned or unbound.** The commit carries nothing, or `admin` when `allowUnsigned` is set.
- **Bad signature.** The commit carries nothing.

User email addresses are never used for authorization.

## Audit and provenance

Every step is recorded with its commit and actor: webhook, pull, plan, reject, hold, apply and fail. See `orca config source event list`.
- Plan, pull and webhook events older than 90 days are pruned; apply, hold and fail events are kept.
- Each applied object records the file that declares it and the commit that applied it; see `orca config source object list`.
- Config rows written by the pipeline carry `updated_by = config.source@<commit>`.

## Operator setup

1. Create the webhook key secret: `orca secrets upsert config-repo.webhook --value-stdin`. For an `https://` repo, also create a token secret, for example `config-repo.token`.
2. Write the allowed-signers file outside the checkout, with one `<principal> namespaces="git" <ssh-public-key>` line per approver.
3. Set the repo: `orca config source repo upsert --url <clone-url> --checkout <abs-path> --allowed-signers <abs-path> --webhook-secret config-repo.webhook [--credential config-repo.token]`.
4. Bind each approver: `orca config source signer upsert --principal <principal> --user-id <orca-user-id>`.
5. In the forge, add a push webhook to `https://<orca-host>/api/hooks/config-source`. Use content type `application/json`, the same key, and push events only.
6. Protect the branch, so only reviewed merges land on it.
