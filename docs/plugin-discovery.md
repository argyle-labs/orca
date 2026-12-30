# Plugin discovery, sources, and trust

The plugin catalog (`plugin.list`) is built from **plugin sources**: forges
orca scans for repos that publish plugin releases. Every source carries the
minisign key that signs its plugins, and a plugin is trusted only under the
key of the source it was found on.

## Plugin sources

A source is `{forge, host, org | repo, publicKey, tokenRef?}`:

- `forge` is `gitea` or `github`; it picks the API shape (`<host>/api/v1` for
  Gitea, `api.github.com` or `<host>/api/v3` for GitHub Enterprise). All
  forge-specific hosts, headers and API paths live in the forge adapter.
- `host` is the forge host, e.g. `forge.example`, or an `https://` base. Plain
  `http://` is accepted only for loopback hosts. A host with credentials, a
  path, a query or a fragment is refused, as are link-local and cloud metadata
  addresses. Hosts are compared normalized, so `Forge.Example` and
  `https://forge.example/` are the same source.
- `org` scans every repo in that org; `repo` (`<owner>/<name>`) checks just that
  one repo. Exactly one of them is set.
- `publicKey` is the minisign public key that signs the source's plugins.
- `tokenRef` optionally names the orca secret holding the source's API token
  (for example for GitHub Enterprise or a private Gitea). Public GitHub uses the
  daemon's GitHub token. A token is only ever sent to the source's own hosts.

Sources are ordered. When two sources publish a plugin with the same name, the
first one in the list wins. The default list ships as config data with orca:
the `argyle-labs` org on the first-party Gitea host, then the same org on
GitHub, both under the argyle-labs key.

On the first read with no stored sources, orca seeds the list from the
configured release sources (each becomes an org source for the default org
under the default key), followed by the defaults, and stores it.

### Managing sources

```sh
orca plugin source list
orca plugin source create --forge gitea --host forge.example --org acme
orca plan apply --plan-id <planId>
orca plugin source delete --forge gitea --host forge.example --org acme
```

`create` takes `--token-ref <secret>` to attach a token. Without
`--public-key` it only plans. It fetches the `minisign.pub` that
the source's repos publish on their latest release and returns a trust plan
naming the key id and the repos that publish it. `plan apply` with that
`planId` pins exactly that key and stores the source. A source whose repos
publish more than one key, or none, has no plan; pass `--public-key` to pin
one explicitly. `delete` refuses to remove the last source.

## What makes a repo a plugin

A release is a plugin release only when it carries signed manifests, one per
plugin: `plugin-<name>.json` and `plugin-<name>.json.minisig`. One repo may
publish many plugins (an `arr` repo publishing `sonarr`, `radarr`, `lidarr`,
...); a single-plugin repo uses the same naming. A manifest declares:

```json
{"name": "nut", "version": "0.1.0", "abi": 1, "minOrca": "0.1.0"}
```

Discovery reads every `plugin-*.json` on a release. Each signature must verify
against the key of the source that found the repo, and the manifest's `name`
must match its file name. Each valid manifest yields one catalog entry. The
binaries a manifest names, `<name>-v<version>-<triple>` with their own
`.minisig`, are the plugin. Repos without a `plugin-*.json` are skipped silently:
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

- `plugin.discovery.unsigned`: a repo publishes a `plugin-<name>.json` but its
  signature is missing or does not verify against its source's key. The repo
  stays out of the catalog until the manifest is signed. A repo listed by
  another source under a valid manifest raises no finding.
- `plugin.discovery.shadowed`: a repo publishes a plugin whose name an
  earlier source already claims from a different repo, so it is hidden. The
  same `<owner>/<name>` mirrored on two sources is not a clash.
- `plugin.discovery.untrusted_signer`: at install, a plugin binary is signed by
  a different source's key. orca refuses it: a source's key vouches only for
  that source's repos.

## Installs follow their repo

Downloads come from the source that covers the plugin's repo, never from the
orca release-source hosts. If that source fails, the download falls through, in
list order, to other sources that carry the same `<owner>/<name>`.

At install, the binary's signature must verify against the covering source's
key, its signed name and version must match the plugin and the release tag,
and the release's signed `plugin-<name>.json` must name the same plugin and
version. A binary fetched through a peer is held to the same name and version
checks. Release-time verification (`rollout`) and `orca admin plugin-trust`
use the key of the source covering the plugin's repo, falling back to the
default source key.

`plugin install --name <n>` installs only names in the catalog (or a recorded
repo-linked install); any other name is `plugin.not_found`.
`plugin install --name <n> --repo <repoUrl>` installs from a repo instead; the
repo must be covered by a plugin source, and the normalized repo URL is
recorded. `plugin update` follows the recorded repo, falling back to it when
the catalog has no entry for the plugin.

## Refresh and caching

The catalog is cached in-process for 10 minutes and persisted to
`$ORCA_HOME/cache/plugin-catalog.json`, which serves a cold start and covers a
failed refresh.

On each refresh, every source lists its repos once. A repo's releases are
fetched only when its forge change stamp (Gitea `updated`; GitHub `updated_at`
and `pushed_at`) differs from the one saved with the disk catalog; otherwise the
saved result is reused, including "not a plugin" and any finding. A cached
result is reused only while the source's key id is the one that verified it;
re-keying a source re-checks all its repos. A repo that had entries or a
finding also costs one `releases?limit=1` call per refresh: when the latest
release id or its asset names changed, the repo is re-checked. A repo that is
not a plugin costs one list entry per refresh once it is known.

A source that fails keeps its previous entries, only those verified under its
current key, and does not block the others.
A repo whose release lookup fails keeps its previous entries and marks the
refresh partial; a partial refresh is not written to disk.
