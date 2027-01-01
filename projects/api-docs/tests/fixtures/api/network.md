# network

A LAN network with an optional VLAN and Wi-Fi.

## Operations

### `network_list`

List networks.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/network` | `network_list` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `cursor` | query | `string or null` | no | The nextCursor of the previous page. |
| `limit` | query | `integer (uint32)` | no | Rows per page. |
| `name` | query | `string or null` | no | Only the network with this name. |
| `q` | query | `string or null` | no | Search text. |
| `sort` | query | `NetworkSort or null` | no |  |
| `vlan` | query | `integer or null` | no | Only networks with this VLAN tag. |
| `watch` | query | `boolean` | no |  |

#### Response 200 (`Page_Network`)

| Field | Type | Required | Description |
|---|---|---|---|
| `items` | `Network[]` | yes |  |
| `nextCursor` | `string or null` | no | Absent on the last page. |
| `total` | `integer or null` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

### `network_create`

Create a network.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `POST` | `/v1/network` | `network_create` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`NetworkCreate`)

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string` | yes | The unique name. |
| `vlan` | `integer or null` | no | 802.1Q tag, 1 to 4094. |

#### Response 200 (`Network`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes | The network's UUID. |
| `name` | `string` | yes | The unique name. |
| `vlan` | `integer or null` | no | 802.1Q tag, 1 to 4094. |
| `wifi` | `Wifi or null` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

### `network_get`

Get a network.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/network/{id}` | `network_get` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |

#### Response 200 (`Network`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes | The network's UUID. |
| `name` | `string` | yes | The unique name. |
| `vlan` | `integer or null` | no | 802.1Q tag, 1 to 4094. |
| `wifi` | `Wifi or null` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

### `network_patch`

Patch a network.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/network/{id}` | `network_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Request (`NetworkPatch`)

| Field | Type | Required | Description |
|---|---|---|---|
| `name` | `string or null` | no | A new name. |
| `vlan` | `integer or null` | no | A new tag; 0 removes it. |

#### Response 200 (`Network`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes | The network's UUID. |
| `name` | `string` | yes | The unique name. |
| `vlan` | `integer or null` | no | 802.1Q tag, 1 to 4094. |
| `wifi` | `Wifi or null` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

### `network_delete`

Delete a network.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `DELETE` | `/v1/network/{id}` | `network_delete` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `id` | path | `string` | yes |  |
| `dryRun` | query | `boolean` | no |  |

#### Response 200 (`Network`)

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | `string (uuid)` | yes | The network's UUID. |
| `name` | `string` | yes | The unique name. |
| `vlan` | `integer or null` | no | 802.1Q tag, 1 to 4094. |
| `wifi` | `Wifi or null` | no |  |

#### Errors

| Status | Description | Type |
|---|---|---|
| `default` | The request failed. | `ApiError` |

## Types

### `NetworkSort`

| Field | Type | Required | Description |
|---|---|---|---|
| `dir` | `SortDir` | no | One of: `asc`, `desc`. |
| `key` | `string` | yes | One of: `id`, `name`, `vlan`. |

### `Wifi`

The Wi-Fi on a network.

| Field | Type | Required | Description |
|---|---|---|---|
| `ssid` | `string` | yes | The SSID. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/network"
```
