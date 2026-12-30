# meerkat anonymization

This page explains how a private config repo publishes [meerkat](https://github.com/argyle-labs/meerkat), an anonymized example config repo that these docs link to.

Status: Proposal.

meerkat has the same layout, types and tree as the private config repo it is produced from, with every identifying value replaced. It passes `orca config lint` on its own, so you can clone it and use it as a starting point.

## The publish pipeline

On every merge to the private config repo's main branch:

1. **Lint.** The config repo's CI runs stage 1.
2. **Anonymize.** `orca config anonymize` rewrites the tree with a keyed, deterministic mapping. The same real value always becomes the same placeholder, so references still line up and diffs between publishes stay small. The rewrite covers path segments as well as file contents: folders and file names named after a system, device, app or person are renamed too (a node folder becomes `node-a/`, a switch file becomes `core-switch.toml`).
3. **Lint the result.** meerkat must pass stage 1. If anonymizing broke a reference, the publish stops.
4. **Leak scan.** The publish is blocked if any value from the private config repo's real-value set appears in the output: an IP, MAC, hostname, domain, vault name, item path, username, email or serial.
5. **Publish.** The result is pushed as a signed commit to `argyle-labs/meerkat`, mirrored, and tagged with the orca schema version it matches.

## The mapping

| Real value | Becomes |
|---|---|
| IPv4 subnets and addresses | documentation ranges (`192.0.2.0/24`, `198.51.100.0/24`, `203.0.113.0/24`), each host keeping its offset |
| IPv6 prefixes | `2001:db8::/32` |
| Tailscale addresses and tailnet | `100.64.x.x` and `example-tailnet.ts.net` |
| MAC addresses | locally administered `02:00:00:…` |
| Domain and FQDNs | `example.com`, keeping subdomain structure |
| Vaults and secret refs | `example-vault/<item>/<field>` |
| Cluster, org and user names, emails | neutral placeholders |
| Personal names | neutral role names |
| Path segments (folders, file names) | the same placeholders as the values they name |
| Private release hosts | `git.example.com`; public `argyle-labs` sources are kept |
| Kept as-is | structure, kinds, roles, plugins, images and tags, dataset paths, schedules, VLAN ids, policies |

The mapping key is a SecretRef in the fleet's vault. The mapping itself is never written anywhere, so meerkat cannot be reversed without the key.

## Keeping these docs in step

The list under "meerkat files referenced" in [README.md](README.md) is the set of files meerkat must contain. Add a path there whenever a page links to a new meerkat file.
