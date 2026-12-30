# Plugin discovery, sources, and trust

The plugin catalog (`plugin.list`) is built from **plugin sources**: forges
orca scans for repos that publish plugin releases. Every source carries the
minisign key that signs its plugins, and a plugin is trusted only under the
key of the source it was found on.

## Plugin sources

A source is `{forge, host, org | repo, publicKey}`:

- `forge` is `gitea` or `github`; it picks the API shape (`<host>/api/v1` for
  Gitea, `api.github.com` or `<host>/api/v3` for GitHub).
- `host` is the forge host, e.g. `forge.example`. An `http(s)://` base is used
  as given.
- `org` scans every repo in that org; `repo` (`<owner>/<name>`) checks just that
  one repo. Exactly one of them is set.
- `publicKey` is the minisign public key that signs the source's plugins.

Sources are ordered. When two sources publish a plugin with the same name, the
first one in the list wins. The default list is the `argyle-labs` org on the
first-party Gitea host, then the same org on GitHub, both under the argyle-labs
key.

### Managing sources

```sh
orca plugin source list
orca plugin source create --forge gitea --host forge.example --org acme
orca plan apply --plan-id <planId>
orca plugin source delete --forge gitea --host forge.example --org acme
```

`create` without `--public-key` only plans. It fetches the `minisign.pub` that
the source's repos publish on their latest release and returns a trust plan
naming the key id and the repos that publish it. `plan apply` with that
`planId` pins exactly that key and stores the source. A source whose repos
publish more than one key, or none, has no plan; pass `--public-key` to pin
one explicitly. `delete` refuses to remove the last source.

## What makes a repo a plugin

A release is a plugin release only when it carries a signed manifest:
`plugin.json` and `plugin.json.minisig`. The manifest declares:

```json
{"name": "nut", "version": "0.1.0", "abi": 1, "minOrca": "0.1.0"}
```

The signature must verify against the key of the source that found the repo.
The binaries the manifest names, `<name>-v<version>-<triple>` with their own
`.minisig`, are the plugin. Repos without a `plugin.json` are skipped silently:
other repos also publish signed binaries (orca itself, CLIs), and binary names
alone never make a repo a plugin. Topics play no part.

Each entry's `status` comes from the releases with a valid manifest:

- `available`: a stable release has a signed binary for this daemon's target;
- `prerelease`: only prereleases do;
- `unreleased`: a valid manifest, but no signed binary for this target.

`docsUrl` is the repo website when it is an `https` URL, otherwise
`<repoUrl>#readme`. `repoUrl` is the repo on the source it was found on.

## Findings

`plugin.list` returns discovery findings, each with its remedy:

- `plugin.discovery.unsigned`: a repo publishes `plugin.json` but its
  signature is missing or does not verify against its source's key. The repo
  stays out of the catalog until the manifest is signed. A repo listed by
  another source under a valid manifest raises no finding.
- `plugin.discovery.untrusted_signer`: at install, a plugin binary is signed by
  a different source's key. orca refuses it: a source's key vouches only for
  that source's repos.

## Installs follow their repo

Downloads come from the source that covers the plugin's repo, never from the
orca release-source hosts. `plugin install --name <n> --repo <repoUrl>`
installs from a repo instead of the catalog entry; the repo must be covered by
a plugin source. The install records its repo, and `plugin update` follows it,
falling back to the record when the catalog has no entry for the plugin.

## Refresh and caching

The catalog is cached in-process for 10 minutes and persisted to
`$ORCA_HOME/cache/plugin-catalog.json`, which serves a cold start and covers a
failed refresh.

On each refresh, every source lists its repos once. A repo's releases are
fetched only when its forge change stamp (Gitea `updated`; GitHub `updated_at`
and `pushed_at`) differs from the one saved with the disk catalog; otherwise the
saved result is reused, including "not a plugin" and any finding. A repo that
is not a plugin therefore costs one list entry per refresh once it is known.

A source that fails keeps its previous entries and does not block the others.
A repo whose release lookup fails keeps its previous entries and marks the
refresh partial; a partial refresh is not written to disk.
