# SMTP notifications

The notifications `smtp` backend
([`projects/notifications/src/smtp.rs`](../projects/notifications/src/smtp.rs))
renders an event to a plain-text email and relays it with
[`mail-send`](https://crates.io/crates/mail-send) over rustls. It opens one
connection per message.

## Settings

| Setting | Meaning | Default |
| --- | --- | --- |
| `notify.smtp.host` | relay host | required |
| `notify.smtp.port` | relay port | `587` |
| `notify.smtp.from` | sender mailbox | required |
| `notify.smtp.recipients` | recipient mailboxes, separated by commas or whitespace | required |
| `notify.smtp.starttls` | `true`: plain connect, then STARTTLS, which must be offered. `false`, `0` or `no`: TLS from the first byte (SMTPS) | `true` |
| `notify.smtp.username` | login name; AUTH runs only when this and the password are both set | none |
| `notify.smtp.password` | login secret (a secret setting) | none |
| `notify.smtp.min_severity` | lowest severity that is mailed | `warn` |

The backend registers only when host, sender and at least one valid recipient
are configured. Every network operation (connect, TLS, each SMTP command) times out after one minute.

## TLS trust

Server certificates are verified with `rustls-platform-verifier`, so the trust
anchors come from the operating system's certificate store, not from roots
bundled into the binary. On Linux that is the system CA bundle, which the
`ca-certificates` package provides on Debian. orca's container images use
Debian slim and must install `ca-certificates`; without it every SMTP TLS
handshake fails with an unknown-issuer error. macOS uses the system keychain.

## Authentication

orca offers only `PLAIN`, `LOGIN` and `XOAUTH2`, whatever the server
advertises. `CRAM-MD5` and `DIGEST-MD5` (obsoleted by RFC 6331) are never used.
A server that advertises none of the three rejects the send with an
unsupported-mechanism error. Because TLS is always on, `PLAIN` and `LOGIN` never
expose the password on the wire.

## Addresses

Sender and recipients accept `local@domain` or `Display Name <local@domain>`.
A display name may be quoted (`"Ops, Prod" <ops@example.com>`), with `\"` for
a literal quote. The address itself must be an RFC 5321 dot-string at a
hostname:

- The local part is ASCII letters, digits and ``!#$%&'*+-/=?^_`{|}~``, in
  dot-separated atoms with no leading, trailing or doubled dot. Quoted local
  parts are not accepted.
- The domain is dot-separated labels of letters, digits and inner hyphens. Each
  label is 1 to 63 characters, and the whole domain is at most 255.
- Non-ASCII addresses are rejected. orca does not negotiate SMTPUTF8.

Any control character (CR, LF, NUL, tab, …) anywhere in a mailbox rejects it,
so a setting cannot inject SMTP commands or extra headers.
