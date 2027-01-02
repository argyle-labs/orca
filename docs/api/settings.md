# settings

The global settings of this mesh, one document. A system or workload can override `timezone` or `channel` on its own record.

## Operations

### `settings_get`

Read settings.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `GET` | `/v1/settings` | `settings_get` | — |

#### Response 200 (`Settings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `allowedRefs` | `map<string, string[]>` | no | Per secrets source, the scope prefixes a ref must match before it is read; each is '/'-separated segments. Omitted below `admin`. |
| `autoUpdate` | `boolean` | yes | Apply updates automatically in each system's maintenance window. |
| `channel` | `Channel` | yes | One of: `stable`, `beta`. |
| `configRepo` | `ConfigRepo or null` | no | The config repo orca reconciles to; `null` when none is set. |
| `releaseSources` | `ReleaseSource[]` | yes | Where releases come from, in the order tried. |
| `secondFactorPolicy` | `SecondFactorPolicy` | no | Who must hold a second factor. A covered user with a factor enrolled needs a fresh second factor on every step-up; a covered user without one is asked to enroll. One of: `optional`, `required_for_admins`, `required_for_all`. |
| `secretSources` | `SecretSource[]` | no | The secrets sources on this system, `inline` first, with what each can do; omitted below `admin`. |
| `timezone` | `Tz or null` | no | IANA timezone, e.g. `America/Chicago`; `null` is the system's local time. One of: `Africa/Abidjan`, `Africa/Accra`, `Africa/Addis_Ababa`, `Africa/Algiers`, `Africa/Asmara`, `Africa/Asmera`, `Africa/Bamako`, `Africa/Bangui`, `Africa/Banjul`, `Africa/Bissau`, `Africa/Blantyre`, `Africa/Brazzaville`, `Africa/Bujumbura`, `Africa/Cairo`, `Africa/Casablanca`, `Africa/Ceuta`, `Africa/Conakry`, `Africa/Dakar`, `Africa/Dar_es_Salaam`, `Africa/Djibouti`, `Africa/Douala`, `Africa/El_Aaiun`, `Africa/Freetown`, `Africa/Gaborone`, `Africa/Harare`, `Africa/Johannesburg`, `Africa/Juba`, `Africa/Kampala`, `Africa/Khartoum`, `Africa/Kigali`, `Africa/Kinshasa`, `Africa/Lagos`, `Africa/Libreville`, `Africa/Lome`, `Africa/Luanda`, `Africa/Lubumbashi`, `Africa/Lusaka`, `Africa/Malabo`, `Africa/Maputo`, `Africa/Maseru`, `Africa/Mbabane`, `Africa/Mogadishu`, `Africa/Monrovia`, `Africa/Nairobi`, `Africa/Ndjamena`, `Africa/Niamey`, `Africa/Nouakchott`, `Africa/Ouagadougou`, `Africa/Porto-Novo`, `Africa/Sao_Tome`, `Africa/Timbuktu`, `Africa/Tripoli`, `Africa/Tunis`, `Africa/Windhoek`, `America/Adak`, `America/Anchorage`, `America/Anguilla`, `America/Antigua`, `America/Araguaina`, `America/Argentina/Buenos_Aires`, `America/Argentina/Catamarca`, `America/Argentina/ComodRivadavia`, `America/Argentina/Cordoba`, `America/Argentina/Jujuy`, `America/Argentina/La_Rioja`, `America/Argentina/Mendoza`, `America/Argentina/Rio_Gallegos`, `America/Argentina/Salta`, `America/Argentina/San_Juan`, `America/Argentina/San_Luis`, `America/Argentina/Tucuman`, `America/Argentina/Ushuaia`, `America/Aruba`, `America/Asuncion`, `America/Atikokan`, `America/Atka`, `America/Bahia`, `America/Bahia_Banderas`, `America/Barbados`, `America/Belem`, `America/Belize`, `America/Blanc-Sablon`, `America/Boa_Vista`, `America/Bogota`, `America/Boise`, `America/Buenos_Aires`, `America/Cambridge_Bay`, `America/Campo_Grande`, `America/Cancun`, `America/Caracas`, `America/Catamarca`, `America/Cayenne`, `America/Cayman`, `America/Chicago`, `America/Chihuahua`, `America/Ciudad_Juarez`, `America/Coral_Harbour`, `America/Cordoba`, `America/Costa_Rica`, `America/Coyhaique`, `America/Creston`, `America/Cuiaba`, `America/Curacao`, `America/Danmarkshavn`, `America/Dawson`, `America/Dawson_Creek`, `America/Denver`, `America/Detroit`, `America/Dominica`, `America/Edmonton`, `America/Eirunepe`, `America/El_Salvador`, `America/Ensenada`, `America/Fort_Nelson`, `America/Fort_Wayne`, `America/Fortaleza`, `America/Glace_Bay`, `America/Godthab`, `America/Goose_Bay`, `America/Grand_Turk`, `America/Grenada`, `America/Guadeloupe`, `America/Guatemala`, `America/Guayaquil`, `America/Guyana`, `America/Halifax`, `America/Havana`, `America/Hermosillo`, `America/Indiana/Indianapolis`, `America/Indiana/Knox`, `America/Indiana/Marengo`, `America/Indiana/Petersburg`, `America/Indiana/Tell_City`, `America/Indiana/Vevay`, `America/Indiana/Vincennes`, `America/Indiana/Winamac`, `America/Indianapolis`, `America/Inuvik`, `America/Iqaluit`, `America/Jamaica`, `America/Jujuy`, `America/Juneau`, `America/Kentucky/Louisville`, `America/Kentucky/Monticello`, `America/Knox_IN`, `America/Kralendijk`, `America/La_Paz`, `America/Lima`, `America/Los_Angeles`, `America/Louisville`, `America/Lower_Princes`, `America/Maceio`, `America/Managua`, `America/Manaus`, `America/Marigot`, `America/Martinique`, `America/Matamoros`, `America/Mazatlan`, `America/Mendoza`, `America/Menominee`, `America/Merida`, `America/Metlakatla`, `America/Mexico_City`, `America/Miquelon`, `America/Moncton`, `America/Monterrey`, `America/Montevideo`, `America/Montreal`, `America/Montserrat`, `America/Nassau`, `America/New_York`, `America/Nipigon`, `America/Nome`, `America/Noronha`, `America/North_Dakota/Beulah`, `America/North_Dakota/Center`, `America/North_Dakota/New_Salem`, `America/Nuuk`, `America/Ojinaga`, `America/Panama`, `America/Pangnirtung`, `America/Paramaribo`, `America/Phoenix`, `America/Port-au-Prince`, `America/Port_of_Spain`, `America/Porto_Acre`, `America/Porto_Velho`, `America/Puerto_Rico`, `America/Punta_Arenas`, `America/Rainy_River`, `America/Rankin_Inlet`, `America/Recife`, `America/Regina`, `America/Resolute`, `America/Rio_Branco`, `America/Rosario`, `America/Santa_Isabel`, `America/Santarem`, `America/Santiago`, `America/Santo_Domingo`, `America/Sao_Paulo`, `America/Scoresbysund`, `America/Shiprock`, `America/Sitka`, `America/St_Barthelemy`, `America/St_Johns`, `America/St_Kitts`, `America/St_Lucia`, `America/St_Thomas`, `America/St_Vincent`, `America/Swift_Current`, `America/Tegucigalpa`, `America/Thule`, `America/Thunder_Bay`, `America/Tijuana`, `America/Toronto`, `America/Tortola`, `America/Vancouver`, `America/Virgin`, `America/Whitehorse`, `America/Winnipeg`, `America/Yakutat`, `America/Yellowknife`, `Antarctica/Casey`, `Antarctica/Davis`, `Antarctica/DumontDUrville`, `Antarctica/Macquarie`, `Antarctica/Mawson`, `Antarctica/McMurdo`, `Antarctica/Palmer`, `Antarctica/Rothera`, `Antarctica/South_Pole`, `Antarctica/Syowa`, `Antarctica/Troll`, `Antarctica/Vostok`, `Arctic/Longyearbyen`, `Asia/Aden`, `Asia/Almaty`, `Asia/Amman`, `Asia/Anadyr`, `Asia/Aqtau`, `Asia/Aqtobe`, `Asia/Ashgabat`, `Asia/Ashkhabad`, `Asia/Atyrau`, `Asia/Baghdad`, `Asia/Bahrain`, `Asia/Baku`, `Asia/Bangkok`, `Asia/Barnaul`, `Asia/Beirut`, `Asia/Bishkek`, `Asia/Brunei`, `Asia/Calcutta`, `Asia/Chita`, `Asia/Choibalsan`, `Asia/Chongqing`, `Asia/Chungking`, `Asia/Colombo`, `Asia/Dacca`, `Asia/Damascus`, `Asia/Dhaka`, `Asia/Dili`, `Asia/Dubai`, `Asia/Dushanbe`, `Asia/Famagusta`, `Asia/Gaza`, `Asia/Harbin`, `Asia/Hebron`, `Asia/Ho_Chi_Minh`, `Asia/Hong_Kong`, `Asia/Hovd`, `Asia/Irkutsk`, `Asia/Istanbul`, `Asia/Jakarta`, `Asia/Jayapura`, `Asia/Jerusalem`, `Asia/Kabul`, `Asia/Kamchatka`, `Asia/Karachi`, `Asia/Kashgar`, `Asia/Kathmandu`, `Asia/Katmandu`, `Asia/Khandyga`, `Asia/Kolkata`, `Asia/Krasnoyarsk`, `Asia/Kuala_Lumpur`, `Asia/Kuching`, `Asia/Kuwait`, `Asia/Macao`, `Asia/Macau`, `Asia/Magadan`, `Asia/Makassar`, `Asia/Manila`, `Asia/Muscat`, `Asia/Nicosia`, `Asia/Novokuznetsk`, `Asia/Novosibirsk`, `Asia/Omsk`, `Asia/Oral`, `Asia/Phnom_Penh`, `Asia/Pontianak`, `Asia/Pyongyang`, `Asia/Qatar`, `Asia/Qostanay`, `Asia/Qyzylorda`, `Asia/Rangoon`, `Asia/Riyadh`, `Asia/Saigon`, `Asia/Sakhalin`, `Asia/Samarkand`, `Asia/Seoul`, `Asia/Shanghai`, `Asia/Singapore`, `Asia/Srednekolymsk`, `Asia/Taipei`, `Asia/Tashkent`, `Asia/Tbilisi`, `Asia/Tehran`, `Asia/Tel_Aviv`, `Asia/Thimbu`, `Asia/Thimphu`, `Asia/Tokyo`, `Asia/Tomsk`, `Asia/Ujung_Pandang`, `Asia/Ulaanbaatar`, `Asia/Ulan_Bator`, `Asia/Urumqi`, `Asia/Ust-Nera`, `Asia/Vientiane`, `Asia/Vladivostok`, `Asia/Yakutsk`, `Asia/Yangon`, `Asia/Yekaterinburg`, `Asia/Yerevan`, `Atlantic/Azores`, `Atlantic/Bermuda`, `Atlantic/Canary`, `Atlantic/Cape_Verde`, `Atlantic/Faeroe`, `Atlantic/Faroe`, `Atlantic/Jan_Mayen`, `Atlantic/Madeira`, `Atlantic/Reykjavik`, `Atlantic/South_Georgia`, `Atlantic/St_Helena`, `Atlantic/Stanley`, `Australia/ACT`, `Australia/Adelaide`, `Australia/Brisbane`, `Australia/Broken_Hill`, `Australia/Canberra`, `Australia/Currie`, `Australia/Darwin`, `Australia/Eucla`, `Australia/Hobart`, `Australia/LHI`, `Australia/Lindeman`, `Australia/Lord_Howe`, `Australia/Melbourne`, `Australia/North`, `Australia/NSW`, `Australia/Perth`, `Australia/Queensland`, `Australia/South`, `Australia/Sydney`, `Australia/Tasmania`, `Australia/Victoria`, `Australia/West`, `Australia/Yancowinna`, `Brazil/Acre`, `Brazil/DeNoronha`, `Brazil/East`, `Brazil/West`, `Canada/Atlantic`, `Canada/Central`, `Canada/Eastern`, `Canada/Mountain`, `Canada/Newfoundland`, `Canada/Pacific`, `Canada/Saskatchewan`, `Canada/Yukon`, `CET`, `Chile/Continental`, `Chile/EasterIsland`, `CST6CDT`, `Cuba`, `EET`, `Egypt`, `Eire`, `EST`, `EST5EDT`, `Etc/GMT`, `Etc/GMT0`, `Etc/GMT-0`, `Etc/GMT-1`, `Etc/GMT-10`, `Etc/GMT-11`, `Etc/GMT-12`, `Etc/GMT-13`, `Etc/GMT-14`, `Etc/GMT-2`, `Etc/GMT-3`, `Etc/GMT-4`, `Etc/GMT-5`, `Etc/GMT-6`, `Etc/GMT-7`, `Etc/GMT-8`, `Etc/GMT-9`, `Etc/GMT+0`, `Etc/GMT+1`, `Etc/GMT+10`, `Etc/GMT+11`, `Etc/GMT+12`, `Etc/GMT+2`, `Etc/GMT+3`, `Etc/GMT+4`, `Etc/GMT+5`, `Etc/GMT+6`, `Etc/GMT+7`, `Etc/GMT+8`, `Etc/GMT+9`, `Etc/Greenwich`, `Etc/UCT`, `Etc/Universal`, `Etc/UTC`, `Etc/Zulu`, `Europe/Amsterdam`, `Europe/Andorra`, `Europe/Astrakhan`, `Europe/Athens`, `Europe/Belfast`, `Europe/Belgrade`, `Europe/Berlin`, `Europe/Bratislava`, `Europe/Brussels`, `Europe/Bucharest`, `Europe/Budapest`, `Europe/Busingen`, `Europe/Chisinau`, `Europe/Copenhagen`, `Europe/Dublin`, `Europe/Gibraltar`, `Europe/Guernsey`, `Europe/Helsinki`, `Europe/Isle_of_Man`, `Europe/Istanbul`, `Europe/Jersey`, `Europe/Kaliningrad`, `Europe/Kiev`, `Europe/Kirov`, `Europe/Kyiv`, `Europe/Lisbon`, `Europe/Ljubljana`, `Europe/London`, `Europe/Luxembourg`, `Europe/Madrid`, `Europe/Malta`, `Europe/Mariehamn`, `Europe/Minsk`, `Europe/Monaco`, `Europe/Moscow`, `Europe/Nicosia`, `Europe/Oslo`, `Europe/Paris`, `Europe/Podgorica`, `Europe/Prague`, `Europe/Riga`, `Europe/Rome`, `Europe/Samara`, `Europe/San_Marino`, `Europe/Sarajevo`, `Europe/Saratov`, `Europe/Simferopol`, `Europe/Skopje`, `Europe/Sofia`, `Europe/Stockholm`, `Europe/Tallinn`, `Europe/Tirane`, `Europe/Tiraspol`, `Europe/Ulyanovsk`, `Europe/Uzhgorod`, `Europe/Vaduz`, `Europe/Vatican`, `Europe/Vienna`, `Europe/Vilnius`, `Europe/Volgograd`, `Europe/Warsaw`, `Europe/Zagreb`, `Europe/Zaporozhye`, `Europe/Zurich`, `Factory`, `GB`, `GB-Eire`, `GMT`, `GMT0`, `GMT-0`, `GMT+0`, `Greenwich`, `Hongkong`, `HST`, `Iceland`, `Indian/Antananarivo`, `Indian/Chagos`, `Indian/Christmas`, `Indian/Cocos`, `Indian/Comoro`, `Indian/Kerguelen`, `Indian/Mahe`, `Indian/Maldives`, `Indian/Mauritius`, `Indian/Mayotte`, `Indian/Reunion`, `Iran`, `Israel`, `Jamaica`, `Japan`, `Kwajalein`, `Libya`, `MET`, `Mexico/BajaNorte`, `Mexico/BajaSur`, `Mexico/General`, `MST`, `MST7MDT`, `Navajo`, `NZ`, `NZ-CHAT`, `Pacific/Apia`, `Pacific/Auckland`, `Pacific/Bougainville`, `Pacific/Chatham`, `Pacific/Chuuk`, `Pacific/Easter`, `Pacific/Efate`, `Pacific/Enderbury`, `Pacific/Fakaofo`, `Pacific/Fiji`, `Pacific/Funafuti`, `Pacific/Galapagos`, `Pacific/Gambier`, `Pacific/Guadalcanal`, `Pacific/Guam`, `Pacific/Honolulu`, `Pacific/Johnston`, `Pacific/Kanton`, `Pacific/Kiritimati`, `Pacific/Kosrae`, `Pacific/Kwajalein`, `Pacific/Majuro`, `Pacific/Marquesas`, `Pacific/Midway`, `Pacific/Nauru`, `Pacific/Niue`, `Pacific/Norfolk`, `Pacific/Noumea`, `Pacific/Pago_Pago`, `Pacific/Palau`, `Pacific/Pitcairn`, `Pacific/Pohnpei`, `Pacific/Ponape`, `Pacific/Port_Moresby`, `Pacific/Rarotonga`, `Pacific/Saipan`, `Pacific/Samoa`, `Pacific/Tahiti`, `Pacific/Tarawa`, `Pacific/Tongatapu`, `Pacific/Truk`, `Pacific/Wake`, `Pacific/Wallis`, `Pacific/Yap`, `Poland`, `Portugal`, `PRC`, `PST8PDT`, `ROC`, `ROK`, `Singapore`, `Turkey`, `UCT`, `Universal`, `US/Alaska`, `US/Aleutian`, `US/Arizona`, `US/Central`, `US/East-Indiana`, `US/Eastern`, `US/Hawaii`, `US/Indiana-Starke`, `US/Michigan`, `US/Mountain`, `US/Pacific`, `US/Samoa`, `UTC`, `W-SU`, `WET`, `Zulu`. |
| `trustedProxies` | `string` | no | Comma-separated proxy addresses or CIDR ranges whose `X-Forwarded-For` sign-in believes; empty trusts no proxy. Omitted below `admin`. |
| `vaultPolicies` | `map<string, VaultPolicy[]>` | no | Per secrets source, the vaults it serves and the tool domains each admits; a source with none serves only its default vault. Omitted below `admin`. |
| `webauthnOrigin` | `string or null` | no | Comma-separated WebAuthn origins; set with `webauthnRpId`. `null` works only from a loopback client on a loopback host. |
| `webauthnRpId` | `string or null` | no | The WebAuthn relying party id, not a public suffix; set with `webauthnOrigin`. `null` works only from a loopback client on a loopback host. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

### `settings_patch`

Set fields of settings; `dryRun` returns the plan.

| Method | Path | Operation | Needs |
|---|---|---|---|
| `PATCH` | `/v1/settings` | `settings_patch` | — |

#### Parameters

| Name | In | Type | Required | Description |
|---|---|---|---|---|
| `dryRun` | query | `boolean` | no |  |

#### Request (`PatchArgs_for_Singleton_and_SettingsChanges_changes`)

| Field | Type | Required | Description |
|---|---|---|---|
| `allowPublicProxies` | `boolean` | no | Allow a trusted proxy outside private, loopback or link-local space. |
| `allowedRefs` | `object or null` | no | Allowed ref prefixes per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |
| `autoUpdate` | `boolean or null` | no |  |
| `channel` | `Channel or null` | no | One of: `stable`, `beta`. |
| `configRepo` | `ConfigRepoUpsertArgs or null` | no | The config repo to reconcile to. Setting it needs `super-admin` and a caller on this system. |
| `releaseSources` | `array or null` | no | The full ordered list of release sources, each `gitea[=URL]` or `github[=URL]`; replaces the current list. |
| `secondFactorPolicy` | `SecondFactorPolicy or null` | no | Needs `super-admin`. One of: `optional`, `required_for_admins`, `required_for_all`. |
| `timezone` | `string or null` | no | IANA timezone, e.g. `America/Chicago`. |
| `trustedProxies` | `string or null` | no | Proxy addresses or CIDR ranges, comma-separated, each no wider than /8 (IPv4) or /32 (IPv6); replaces the list. Needs `admin`. |
| `vaultPolicies` | `object or null` | no | Vault policies per secrets source; each source given has its list replaced. Setting it needs `super-admin` and a caller on this system. |
| `webauthnOrigin` | `string or null` | no | Comma-separated WebAuthn origins, each https (or http on loopback) under the relying party id; empty clears it. Needs `super-admin`. |
| `webauthnRpId` | `string or null` | no | The WebAuthn relying party id; empty clears it. Needs `super-admin`. |

#### Response 200 (`Mutation_for_Settings`)

| Field | Type | Required | Description |
|---|---|---|---|
| `kind` | `"applied"` | no |  |
| `plan` | `ExecutionPlan` | no | What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes. |
| `value` | `Settings` | no | The global settings of this mesh, one document. A system or workload can override `timezone` or `channel` on its own record. |

#### Errors

| Status | Description | Type |
|---|---|---|
| `4XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |
| `5XX` | OrcaError: a stable code, a message, and the actions that resolve it. | `Error` |

## Types

### `ConfigRepo`

The git repository that declares this fleet's configuration. orca watches it, validates and plans every new commit, and applies it or holds it for an approver.

| Field | Type | Required | Description |
|---|---|---|---|
| `allowedSigners` | `string` | yes | Absolute path, outside the checkout, of the git `allowedSignersFile` that verifies SSH-signed commits. Each verified principal maps to an orca user through `config.source.signer`. |
| `branch` | `string` | yes | The branch orca applies. |
| `checkout` | `string` | yes | Absolute path of orca's working checkout. orca clones into it when it is absent. |
| `credential` | `SecretRef or null` | no | Secret holding an `https://` access token. git receives it through a credential helper, never in a URL or argument. |
| `credentialUsername` | `string` | yes | Username sent with `credential`. |
| `knownHosts` | `string or null` | no | Absolute path, outside the checkout, of the ssh known_hosts file that pins the server's host key. Required for ssh URLs. |
| `pollIntervalSecs` | `integer (uint64)` | yes | Seconds between polls, 30 to 86400. |
| `requireSigned` | `boolean` | yes | When true, every change needs a commit signed by a bound signer. When false, an unsigned commit authorizes `admin` changes only; elevated and billable changes always need a signed commit or an approver. |
| `revocationFile` | `string or null` | no | Absolute path, outside the checkout, of the git `gpg.ssh.revocationFile` listing retired signing keys. |
| `url` | `string` | yes | Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`. It never carries a password or token. |
| `webhookSecret` | `SecretRef or null` | no | Secret holding the push webhook's HMAC key. Without it the webhook refuses every delivery and orca relies on polling. |

### `ConfigRepoUpsertArgs`

| Field | Type | Required | Description |
|---|---|---|---|
| `allowUnsigned` | `boolean or null` | no | Let an unsigned commit authorize `admin` changes. Elevated and billable changes always need a signed commit or an approver. Default false. |
| `allowedSigners` | `string` | yes | Absolute path, outside the checkout, of the git `allowedSignersFile` for SSH-signed commits. |
| `branch` | `string or null` | no | The branch orca applies. Default `main`. |
| `checkout` | `string` | yes | Absolute path of orca's working checkout. |
| `credential` | `string or null` | no | Name of the secret holding an `https://` access token. |
| `credentialUsername` | `string or null` | no | Username sent with the access token. Default `git`. |
| `knownHosts` | `string or null` | no | Absolute path, outside the checkout, of the ssh known_hosts file pinning the server's host key. Required for ssh URLs. |
| `pollIntervalSecs` | `integer or null` | no | Seconds between polls, 30 to 86400. Default 300. |
| `revocationFile` | `string or null` | no | Absolute path, outside the checkout, of the git `gpg.ssh.revocationFile`. |
| `url` | `string` | yes | Clone URL: `https://`, `ssh://`, `git@host:path` or `file://`, without a password or token. |
| `webhookSecret` | `string or null` | no | Name of the secret holding the push webhook's HMAC key. |

### `ExecutionPlan`

What a gated verb WOULD do. Returned in place of the tool's own output when the caller asked for a dry run. `dryRun` is always `true` here — it exists so a caller that cannot tell the two response shapes apart structurally still has one unambiguous field to branch on. A response without it applied changes.

| Field | Type | Required | Description |
|---|---|---|---|
| `changes` | `PlannedChange[]` | no | The changes this verb would make. **Empty means "this verb has not implemented plan detail yet"**, NOT "nothing would change" — those are very different claims and a UI must not present the first as the second. `detailed` disambiguates them. |
| `confirmation` | `Confirmation` | no | What the operator must do before `activities.patch` runs the plan. |
| `detailed` | `boolean` | yes | Whether `changes` is a real enumeration. False = the generic gate response; the verb refused nothing, it simply cannot yet describe itself. |
| `dryRun` | `boolean` | yes | Always `true`. Nothing was changed. |
| `expiresAt` | `Timestamp or null` | no | When `activities.patch` starts answering `plan_expired`. |
| `howToExecute` | `string` | yes | How to actually apply it. |
| `inputs` | `JsonAny` | yes | The arguments as received, echoed so an operator can confirm the inputs before opting in, with every secret-shaped field redacted (the key is kept, the value replaced — see [`ExecutionPlan::generic`]). Free-form by nature — it is whatever this verb's Args are — which is what `JsonAny` is for. |
| `planId` | `string or null` | no | Pass to `activities.patch` to run exactly this plan. Absent when the plan was not recorded, e.g. on a nested call. |
| `reaches` | `string[]` | no | The api-surface ops applying the plan may call. |
| `refusals` | `PlanRefusal[]` | no |  |
| `replay` | `JsonAny or null` | no | The exact args `activities.patch` replays, for a verb that pins what it planned instead of deciding again. Absent means the call's own args. |
| `revision` | `string or null` | no | Fingerprint of the target's settable fields when it was planned; applying the plan refuses if they changed since. |
| `risk` | `Risk` | no | Ordered `Low < Medium < High`. Only `High` is ever declared explicitly; derivation never produces it. One of: `low`, `medium`, `high`. |
| `summary` | `string` | yes | One-line human summary of the intent. |
| `tool` | `string` | yes | Canonical `<domain>.<verb>` name of the tool that was planned. |

### `ReleaseSource`

One place releases are listed and downloaded from, as its repo API base URL.

| Field | Type | Required | Description |
|---|---|---|---|
| `gitea` | `string` | no |  |
| `github` | `string` | no |  |

### `SecretSource`

A secrets source on this system and what it can do.

| Field | Type | Required | Description |
|---|---|---|---|
| `capabilities` | `BackendCapabilities` | yes |  |
| `name` | `string` | yes |  |

### `VaultPolicy`

A vault a secrets source serves and the tool domains that may resolve from it; empty `domains` admits no tool caller.

| Field | Type | Required | Description |
|---|---|---|---|
| `domains` | `ToolDomain[]` | yes |  |
| `vault` | `VaultName` | yes | A vault a secrets source serves, the first segment of its refs. |

## Example

```sh
curl -H "Authorization: Bearer $ORCA_TOKEN" "$ORCA_URL/v1/settings"
```
