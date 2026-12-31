# `orca media`

Manage media

## `orca media detail`

The media TYPE as an entity: both halves of the served-by/downloaded-by relation at the registration level — what *can* acquire and what *can* serve it, each server with its reachable URL and, with `--user`, the orca-managed per-user credentials to set up a device. `media detail --media-type audiobooks --user skey` returns skey's username + URL for Audiobookshelf alongside the acquirers that feed it.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--media-type` | `MEDIA_TYPE` | yes |  | Media type to resolve the relation for. |
| `--user` | `USER` | no |  | Resolve reachable URL + orca-managed credentials for this user, so a device can be set up. Omit to just list the servers. |

## `orca media library`

Manage library

### `orca media library dedupe`

Collapse duplicate copies of one identity within a scope. Each backend reports the changes it made, or under dry-run the changes it would make.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--media-type` | `MEDIA_TYPE` | yes |  | Media type whose backends are asked. |
| `--backend` | `BACKEND` | no |  | Ask only this backend. Omit to fan out to every capable backend. |
| `--library` | `LIBRARY` | no |  | Scope to one backend-local library/section. |
| `--path` | `PATH` | no |  | Scope to one filesystem path. |
| `--id` | `IDS...` | no |  | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `--title` | `TITLE` | no |  | Scope to one item by title. |

### `orca media library scan`

Scan/refresh a library scope (whole library, one section, one path, or one item) on every server of the media type that advertises `scan`, or on `--backend` only.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--media-type` | `MEDIA_TYPE` | yes |  | Media type whose backends are asked. |
| `--backend` | `BACKEND` | no |  | Ask only this backend. Omit to fan out to every capable backend. |
| `--library` | `LIBRARY` | no |  | Scope to one backend-local library/section. |
| `--path` | `PATH` | no |  | Scope to one filesystem path. |
| `--id` | `IDS...` | no |  | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `--title` | `TITLE` | no |  | Scope to one item by title. |

### `orca media library status`

What each server of the media type holds for a scope: item count and identity-keyed entries with the editions held.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--media-type` | `MEDIA_TYPE` | yes |  | Media type whose backends are asked. |
| `--backend` | `BACKEND` | no |  | Ask only this backend. Omit to fan out to every capable backend. |
| `--library` | `LIBRARY` | no |  | Scope to one backend-local library/section. |
| `--path` | `PATH` | no |  | Scope to one filesystem path. |
| `--id` | `IDS...` | no |  | Scope to one item by external id `<source>:<id>`. Repeatable. |
| `--title` | `TITLE` | no |  | Scope to one item by title. |

## `orca media list`

Every registered media provider (app × media-type × role) and its capabilities. Empty before any media plugin has bootstrapped.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--media-type` | `MEDIA_TYPE` | no |  | Filter to one media type (movies/tv/music/podcasts/audiobooks/ebooks/comics). |
| `--role` | `ROLE` | no |  | Filter to one role (`downloaded_by` / `served_by`). |
| `--limit` | `LIMIT` | no |  | Max items to return this page (clamped to [1, 200]; default 50). |
| `--cursor` | `CURSOR` | no |  | Opaque cursor from a previous page's `nextCursor`. Omit for the first page. |

## `orca media overview`

Which app serves or fetches each kind of media, counted by media type.

## `orca media series`

Manage series

### `orca media series renumber`

Rewrite a series' sequence numbers to the canonical order. Each backend reports the changes it made, or under dry-run the changes it would make.

| Arg | Type | Required | Default | Help |
|---|---|---|---|---|
| `--dry-run` | `flag` | no |  | Report what WOULD change and change nothing. Omitted, the change is applied. |
| `--media-type` | `MEDIA_TYPE` | yes |  | Media type whose backends are asked. |
| `--backend` | `BACKEND` | no |  | Ask only this backend. Omit to fan out to every capable backend. |
| `--series` | `SERIES` | no |  | Series name (case-insensitive). |

## Example

```sh
orca media detail --media-type <MEDIA_TYPE>
```
