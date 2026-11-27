# 15 — Network surfaces

Five distinct outbound/inbound surfaces sit on top of the local WebSocket. They are easy to
confuse and they have different authority models.

| Surface | Direction | Purpose | Encrypted |
| --- | --- | --- | --- |
| Client WS | inbound, loopback or LAN | the protocol | TLS optional |
| Relay | daemon outbound, client outbound | remote access through a firewall | end-to-end |
| Hub | daemon outbound | hosted orchestration relationship | TLS |
| Connected hosts | daemon outbound | route RPCs to another daemon | TLS |
| Service proxy | inbound public | expose workspace scripts at public URLs | TLS |
| Push | outbound | mobile notifications | provider TLS |

## 1. Relay transport

The relay is zero-knowledge: it routes encrypted bytes and cannot read content. The production
relay is a distributed Elixir service in a separate repository; the Cloudflare Worker in
`packages/relay` is retained legacy code and is not deployed. The Worker's
`PASEO_RELAY_UPSTREAM` proxies to the real service.

### Security modes

```ts
type SecurityMode = "legacy" | "protected";
```

- **protected**: Noise `NK_25519_ChaChaPoly_SHA256` revision 34, carried base64 inside the
  existing `e2ee_hello` / `e2ee_ready` JSON.
- **legacy**: X25519 + NaCl `box`, random 24-byte nonce, **no replay protection**.
- A present-but-invalid `protected` field is a hard failure. It never falls back to legacy.

### Constants

| Constant | Value |
| --- | --- |
| `PROTECTED_MODE_REQUIRED_CLOSE_CODE` / reason | `1008` / `"protected endpoint security required"` |
| `PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE` | `4002` |
| `PROTECTED_RECORD_FAILED_CLOSE_CODE` | `4003` |
| `DAEMON_RECORD_FAILURE_CLOSE_CODE` | `1011` |
| `REHANDSHAKE_REJECTION_CODE` / reason | `1008` / `"E2EE re-handshake transcript mismatch"` |
| `NOISE_PROLOGUE` | `"paseo-relay-e2ee/1"` |
| `HANDSHAKE_RETRY_MS` | `1000` |
| `MAX_PENDING_SENDS` | `200` |
| `ENCRYPTED_PAYLOAD_OVERHEAD_BYTES` | `40` |

### Noise handshake

- Token order `["e","es"]` then `["e","ee"]`.
- The prologue is mixed first, then the responder's static public key.
- The ephemeral key is zeroed on `split()`; an all-zero DH output is rejected.

### Record framing

```text
header:  kind(1) || flags(1) || totalLength(u32 BE)
then:    ciphertextLength(u16 BE) || ciphertext
```

`MAX_FRAME_BYTES = 0xffff_ffff`; `MAX_CHUNK_DATA_BYTES = NOISE_MAX_MESSAGE_BYTES -
NOISE_TAG_BYTES - 6`. The reader rejects reserved flag bits, a duplicate FIRST, a kind or
length change, a FINAL mismatch, and a chunk-size mismatch.

### Frame kind preservation

E2EE preserves the application frame kind: text plaintext uses base64 ciphertext in text frames,
binary plaintext uses raw ciphertext in binary frames. Mixed-version peers remain base64-only.

### Configuration

- `daemon.relay.requireProtectedSecurity` → `minimumMode` on both channel types.
- `daemon.relay.useTls` / `PASEO_RELAY_USE_TLS` for a self-hosted relay.
- `daemon.relay.publicUseTls` / `PASEO_RELAY_PUBLIC_USE_TLS` overrides the client-facing half.
- New homes keep the relay disabled until pairing consent. `DaemonConfigStore` persists the
  desired state; the runtime starts/stops the outbound transport live; pairing reads current
  state, not a startup snapshot.

### Pairing

A QR code transfers the daemon's public key to the client. The daemon keypair lives in
`$PASEO_HOME/daemon-keypair.json`.

## 2. Hub

An optional daemon-outbound relationship, separate from the relay. It has its own connection,
authorization, ownership, persistence and lifecycle contract (`docs/hub.md`), plus a public
security guide for trust boundaries, untrusted triggers, provider controls and output authority.
Legacy consumers of creation keep their existing response contract through Hub.

## 3. Connected hosts

Daemon-owned host registrations with routed SDK scopes and explicit identity/authority
boundaries (`docs/connected-hosts.md`). The purpose: one client session can address several
daemons. Authority is per-host; a routed scope never borrows another host's credentials.

## 4. Network tunnel

`server/network-tunnel/` (1 131 LOC, 4 files) exposes a local service through an outbound
tunnel. `server/network/` (109 LOC) owns the transport primitives.

## 5. Service proxy

Workspace scripts can be exposed at public URLs. `docs/service-proxy.md` owns DNS setup and
reverse-proxy configuration. Requests are attributed to a workspace and a script run.

## 6. Outbound proxy handling

The daemon and its plugin processes honour `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`,
including lowercase forms (which take precedence). Fetch, relay, Hub and connected-host
WebSockets share this policy.

- Loopback (`localhost`, `127.0.0.1`, `::1`) always goes direct.
- A proxy without a scheme is treated as HTTP.
- Invalid values and unsupported schemes are treated as unset, with one warning naming the
  variable in `daemon.log`.
- Agent and terminal environments are unchanged.
- System proxy settings and SOCKS-only `ALL_PROXY` are not supported.

## 7. Push

`$PASEO_HOME/push-tokens.json` holds mobile push tokens; `server/push/` (398 LOC) sends
notifications. The client advertises `capabilities.pushNotifications` in `hello`.

## 8. Invariants

1. The relay never sees plaintext, and an invalid protected handshake is fatal.
2. The relay never trusts a client-supplied identity; only the Noise session establishes it.
3. Loopback traffic never goes through a proxy.
4. Hub and connected hosts never share credentials across hosts.
5. A relay-disabled home must not open an outbound relay connection, even briefly.
