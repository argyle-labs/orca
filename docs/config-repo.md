# Config repo

A git repository declares the fleet's configuration. Every system that has the repo configured watches it, and applies the part of each new commit that belongs to that system. A commit is validated, planned, authorized, then either applied or held for an approver. Nothing in orca names the repository; it is one typed setting.

## The setting

`orca config source repo upsert` (role `super-admin`) stores `config_source.repo`:

| Field | Meaning |
|---|---|
| `url` | Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`. |
| `branch` | The branch orca applies. Default `main`. |
| `checkout` | Absolute path of orca's working checkout. orca clones into it when it is absent and only ever fast-forwards it. |
| `webhookSecret` | Name of the secret holding the push webhook's HMAC key. Without it, every webhook delivery is refused and orca relies on polling. |
| `pollIntervalSecs` | Seconds between polls, 30 to 86400. Default 300. |
| `allowedSigners` | Absolute path of the git `allowedSignersFile` used to verify SSH-signed commits. Each principal is the email of an orca user. |
| `allowUnsigned` | Trust an unsigned commit's author email for elevated changes. Default false. |

Every problem in the setting is reported at once.

## Layout and formats

Objects live under `config/`. The native format is `config/<system-id>/*.toml`: each top-level key is a noun, and each `[[noun]]` table is one object with a string `name`. Directories that start with `_` hold fleet-wide documents (see `config/_fleet/`), not objects.

Formats are a seam. `contract::config_format::ConfigFileFormat` translates a file to and from the one declared-state model (`DeclaredObject`: owning system, noun, name, body, path). Core always provides the native TOML format; plugins register more with `contract::config_format::register`. Every format goes through the same pipeline.

## Pipeline

1. **Trigger.** A Gitea or GitHub push webhook at `POST /api/hooks/config-source` wakes the watcher at once. Polling is the fallback. `orca config source sync` does the same thing on demand.
2. **Pull.** The checkout is fast-forwarded to the branch. A diverged checkout is an error.
3. **Validate.** Every problem is collected before anything is decided:
   - the format's own problems (bad TOML, a missing `name`);
   - the noun's registered schema;
   - the same object declared twice;
   - any string that is a secret value rather than a secret ref (a sensitive field name or a secret-shaped value), so secrets are never taken from git;
   - any UUID that is not a UUIDv7.

   Any problem rejects the whole commit, and nothing applies.
4. **Plan.** Objects for this system are compared with its live config rows. The plan creates and updates objects, and deletes the objects the repo applied before and no longer declares. Live objects the repo never declared are reported as unmanaged and left alone.
5. **Authorize.** Each change needs an authority:
   - `admin` by default;
   - `elevated` for every delete;
   - a noun can declare itself `elevated` or `billable` through `config_source::authority::DeclaredNoun`.

   `admin` changes apply from any commit on the configured branch, because the forge's push and merge permissions on that branch are the admin gate. `elevated` and `billable` changes need `super-admin` authority from either the commit or an approver.
6. **Apply or hold.** An authorized plan is applied in one transaction, so it either applies whole or not at all. Otherwise it is held. `orca config source status` shows the held plan, and a `super-admin` applies it with `orca config source apply --commit <sha>`. A newer head supersedes it.

## Commit identity

The commit orca evaluates is the branch head: for a merge, the merge commit, so the person who merges is the one who authorizes.

- **Signed.** When git verifies the signature against `allowedSigners`, the signer principal is matched to an orca user's email. That user's role is the commit's authority.
- **Unsigned.** An unsigned commit carries only `admin` authority, unless `allowUnsigned` is set; then its author email is matched instead.
- **Ambiguous or missing.** An email that matches no user, or more than one, maps to no one.

## Audit and provenance

Every step is recorded with its commit and actor: webhook, pull, plan, reject, hold, apply and fail. See `orca config source event list`. Each applied object records the file that declares it and the commit that applied it; see `orca config source object list`. Config rows written by the pipeline carry `updated_by = config.source@<commit>`.

## Operator setup

1. Create a secret for the webhook key, for example `orca secrets upsert config-repo.webhook --value-stdin`.
2. Set the repo: `orca config source repo upsert --url <clone-url> --checkout <abs-path> --webhook-secret config-repo.webhook --allowed-signers <abs-path>`.
3. In the forge, add a push webhook to `https://<orca-host>/api/hooks/config-source`. Use content type `application/json`, the same key as the secret, and push events only.
4. Write the allowed-signers file with one line per approver, `<orca-user-email> <ssh-public-key>`, and give each approver's orca account that email.
5. Protect the branch so only reviewed merges land on it.
