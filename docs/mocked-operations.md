# Mocked operations

orca serves these view models as loud mocks until the linked issue lands. Each call logs `MOCKED: <operation> is not implemented; serving mock data. Fix: <issue>`, answers with an `X-Orca-Mocked` header, and the spec marks the operation `x-orca-mocked`. The list is checked by `cargo test -p orca-views`; it only shrinks.

| Operation | Issue |
| --- | --- |
| `account.overview` | [orca#1621](https://gitea.scottkey.me/argyle-labs/orca/issues/1621) |
| `acquire.overview` | [orca#1623](https://gitea.scottkey.me/argyle-labs/orca/issues/1623) |
| `action.plan` | [orca#1590](https://gitea.scottkey.me/argyle-labs/orca/issues/1590) |
| `backup.overview` | [orca#1620](https://gitea.scottkey.me/argyle-labs/orca/issues/1620) |
| `change.overview` | [orca#1628](https://gitea.scottkey.me/argyle-labs/orca/issues/1628) |
| `dns.resolve` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `dns.view` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `draft.open` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `draft.plan` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `draft.update` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `library.overview` | [orca#1622](https://gitea.scottkey.me/argyle-labs/orca/issues/1622) |
| `log.view` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `nav.search` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `nav.view` | [orca#1617](https://gitea.scottkey.me/argyle-labs/orca/issues/1617) |
| `network.interface.list` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `network.migration.options` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `network.migration.plan` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `network.migration.view` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `network.router.view` | [orca#1627](https://gitea.scottkey.me/argyle-labs/orca/issues/1627) |
| `notify.overview` | [orca#1624](https://gitea.scottkey.me/argyle-labs/orca/issues/1624) |
| `plan.apply` | [orca#1590](https://gitea.scottkey.me/argyle-labs/orca/issues/1590) |
| `plugin.overview` | [orca#1626](https://gitea.scottkey.me/argyle-labs/orca/issues/1626) |
| `plugin.view` | [orca#1626](https://gitea.scottkey.me/argyle-labs/orca/issues/1626) |
| `rollout.overview` | [orca#1554](https://gitea.scottkey.me/argyle-labs/orca/issues/1554) |
| `route.index` | [orca#1591](https://gitea.scottkey.me/argyle-labs/orca/issues/1591) |
| `route.plan` | [orca#1591](https://gitea.scottkey.me/argyle-labs/orca/issues/1591) |
| `route.view` | [orca#1591](https://gitea.scottkey.me/argyle-labs/orca/issues/1591) |
| `secret.overview` | [orca#1625](https://gitea.scottkey.me/argyle-labs/orca/issues/1625) |
| `service.overview` | [orca#1602](https://gitea.scottkey.me/argyle-labs/orca/issues/1602) |
| `service.view` | [orca#1602](https://gitea.scottkey.me/argyle-labs/orca/issues/1602) |
| `storage.disk.list` | [orca#1585](https://gitea.scottkey.me/argyle-labs/orca/issues/1585) |
| `storage.mount.probe` | [orca#1587](https://gitea.scottkey.me/argyle-labs/orca/issues/1587) |
| `storage.mount.rank` | [orca#1587](https://gitea.scottkey.me/argyle-labs/orca/issues/1587) |
| `storage.mount.summary` | [orca#1586](https://gitea.scottkey.me/argyle-labs/orca/issues/1586) |
| `storage.mount.view` | [orca#1586](https://gitea.scottkey.me/argyle-labs/orca/issues/1586) |
| `storage.overview` | [orca#1589](https://gitea.scottkey.me/argyle-labs/orca/issues/1589) |
| `storage.replication.editor` | [orca#1588](https://gitea.scottkey.me/argyle-labs/orca/issues/1588) |
| `storage.replication.plan` | [orca#1588](https://gitea.scottkey.me/argyle-labs/orca/issues/1588) |
| `storage.replication.summary` | [orca#1588](https://gitea.scottkey.me/argyle-labs/orca/issues/1588) |
| `topology.node` | [orca#1619](https://gitea.scottkey.me/argyle-labs/orca/issues/1619) |
| `topology.view` | [orca#1619](https://gitea.scottkey.me/argyle-labs/orca/issues/1619) |
| `workload.overview` | [orca#1618](https://gitea.scottkey.me/argyle-labs/orca/issues/1618) |
| `workload.view` | [orca#1618](https://gitea.scottkey.me/argyle-labs/orca/issues/1618) |

43 mocked operations.
