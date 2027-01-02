# Images

The container images an orca release publishes, for operators who deploy orca
as a container or an LXC guest and for contributors adding another image.

Each image wraps the musl binary the release already built. `scripts/images.sh`
builds and checks them; [`release.yml`](../.github/workflows/release.yml)
pushes them before the release is published, and a failed image stops the
release. The registry is the forge's: `<registry>/argyle-labs/<image>:<version>`,
with `:latest` on stable releases only.

| Image | Source | Use it for |
|---|---|---|
| `orca` | [`images/orca`](../images/orca) | A mesh member with no host to manage: a distroless base, one static binary, an unprivileged user. |
| `orca-docker-host` | [`images/docker-host`](../images/docker-host) | A docker host run by orca: Alpine, OpenRC, docker, compose and the orca service. Also published as a root filesystem for Proxmox LXC. |

Two limits to plan around:

- **The `orca` image cannot manage docker on its host.** It holds no docker
  client, shell or package manager, and mounting the host's docker socket into
  it would hand it root on that host. Use `orca-docker-host`, or install orca
  on the host itself ([`install-runbook.md`](install-runbook.md)).
- **orca cannot yet deploy these images by itself.** Deploying and updating
  them is an operator's job, with the commands below.

Images are `linux/amd64`.

## Identity

An image carries no identity: no machine id, keys, database, SSH host keys or
passwords. The daemon creates its own on first start, in `/var/lib/orca/.orca`.
That directory holds private keys: keep it on a volume, back it up, and never
start two systems from copies of one volume.

## Run `orca`

```sh
docker run -d --name orca --restart unless-stopped \
  --network host \
  --read-only --tmpfs /tmp \
  --cap-drop ALL --security-opt no-new-privileges \
  -v orca-state:/var/lib/orca \
  <registry>/argyle-labs/orca:<version>
```

Podman takes the same options:

```sh
podman run -d --name orca --network host \
  --read-only --tmpfs /tmp \
  --cap-drop ALL --security-opt no-new-privileges \
  -v orca-state:/var/lib/orca \
  <registry>/argyle-labs/orca:<version>
```

- **Host networking.** Mesh peers dial the addresses a system advertises. On a
  bridge network orca advertises the container's bridge address, which other
  machines may be unable to reach. Host networking needs the orca ports free,
  so the host cannot also run its own orca daemon.
- **Volume.** `/var/lib/orca` is the only persistent path; the process runs as
  uid and gid 65532, and a bind mount must be writable by them.
- **`/tmp`.** orca writes temporary files there, so a read-only container needs
  the tmpfs.
- **Ports.** 12000 HTTP, 12443 HTTPS, 12002 mesh, 12003 join, 12004 federation
  invite, 12005 replication.

Health: `curl http://127.0.0.1:12000/api/health` answers `{"ok":true}`. The
image has no shell; copy files out to read them, for example the first-user
token:

```sh
docker cp orca:/var/lib/orca/.orca/bootstrap-token - | tar -xO
```

## Run `orca-docker-host`

### As a Proxmox LXC template

Each release carries `orca-docker-host_<version>_amd64.tar.zst` and its
`.sha256`. On the Proxmox node:

```sh
cd /var/lib/vz/template/cache
sha256sum -c orca-docker-host_<version>_amd64.tar.zst.sha256
pct create <vmid> local:vztmpl/orca-docker-host_<version>_amd64.tar.zst \
  --ostype alpine --hostname <name> \
  --unprivileged 1 --features nesting=1,keyctl=1 \
  --net0 name=eth0,bridge=vmbr0,ip=dhcp \
  --rootfs <storage>:16 \
  --mp0 <storage>:4,mp=/var/lib/orca/.orca \
  --mp1 <storage>:32,mp=/var/lib/docker
pct start <vmid>
```

Docker inside the guest needs `nesting=1`. The guest runs no SSH server and no
console login; open a shell with `pct enter <vmid>`.

### As a container

The container boots OpenRC and its own docker daemon, which takes privileges an
ordinary container lacks. In rootless podman they stay inside the user
namespace:

```sh
podman run -d --name orca-docker-host \
  --systemd=always --cap-add SYS_ADMIN,NET_ADMIN \
  -v orca-docker-host-state:/var/lib/orca/.orca \
  -v orca-docker-host-docker:/var/lib/docker \
  <registry>/argyle-labs/orca-docker-host:<version>
```

Give it a network with its own reachable address, such as macvlan, when mesh
peers must dial it. Host networking would let the inner docker daemon rewrite
the host's firewall rules.

### What starts

OpenRC starts docker, then orca. The orca service waits for the docker socket to
answer and gives up after 60 attempts; `rc-service orca start` retries it. orca
runs as the `orca` user, a member of the `docker` group, from
`/var/lib/orca/.local/bin/orca`, the paths a service install uses.

## Join a mesh

On a member, `orca systems join_token create --id <inviter-id>` prints a
single-use token. Run the join in the new container:

```sh
docker exec orca orca systems create --addr <inviter> --token <token>
podman exec -u orca orca-docker-host orca systems create --addr <inviter> --token <token>
pct exec <vmid> -- su orca -c 'orca systems create --addr <inviter> --token <token>'
```

[`mesh.md`](mesh.md#joining-the-mesh) explains the exchange and how to check it.

## Update

Redeploy a newer image over the same volumes. Pin the digest, so what runs is
what was reviewed:

```sh
docker pull <registry>/argyle-labs/orca:<version>
docker image inspect --format '{{index .RepoDigests 0}}' <registry>/argyle-labs/orca:<version>
docker rm -f orca
```

Then repeat the `docker run` above with `orca@<digest>` in place of
`orca:<version>`. Leave orca's self-update off for these systems: a binary
updated inside a container is gone at the next redeploy, and the `orca` image's
binary is read-only.

For an LXC guest, create a guest from the newer template and move the state and
docker mount points to it, stopping the old guest first.

## Add an image

Add one directory, `images/<name>/`:

- `Containerfile`, built with that directory as its context. The release binary
  comes from a second build context: `COPY --from=release orca <path>`.
- `image.toml`, one `key = value` per line:

  | Key | Value |
  |---|---|
  | `description` | One line, used as the image label. |
  | `binary` | The release asset to wrap, such as `orca-x86_64-unknown-linux-musl`. |
  | `platforms` | `["linux/amd64"]`. |
  | `outputs` | `["oci"]`, plus `"rootfs"` to publish the filesystem as a release asset. |

- `check.sh`, which receives the built image reference and exits non-zero when
  the image is wrong.

It publishes as `orca-<name>`. Try it with a release binary:

```sh
scripts/images.sh list
scripts/images.sh build <name> --binary <path> --version <version>
scripts/images.sh check <name>
```

`check` first verifies the labels and the absence of identity files and
passwords, then runs the image's `check.sh`. Pull requests touching `images/`
run the same build and check against the latest release binary without pushing
([`images.yml`](../.github/workflows/images.yml)).
