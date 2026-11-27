# 11 — Permissions, security and relay crypto

Three independent layers. Conflating them is the most common source of security bugs in this
codebase.

| Layer | Question it answers | Owner |
| --- | --- | --- |
| Transport auth | may this socket speak to the daemon at all? | password / local credential |
| Daemon authorization | may this principal perform this operation? | permission map |
| Agent tool approval | may the agent run this tool call? | the provider adapter |

## 1. Transport authentication

- Password or local credential, supplied in `hello.auth» as
  `{ kind: "password", password }» or `{ kind: "localCredential", token }».
- The same credential works as an HTTP bearer token.
- Passwords are stored bcrypt-hashed at cost 12.
- Rejections: `hello.rejected{ reason: "password_required" | "incorrect_password" |
  "incompatible_protocol", accepts: ["password"] }».
- WS close codes: `4001» hello timeout (15 s), `4002» invalid hello, `4003» incompatible
  protocol, `4401» authentication failure on some paths, `1009» oversized message,
  `1001» shutdown.
- A browser that cannot set headers sends the token through `sec-websocket-protocol».

Host-level hardening independent of the password:

- A host allowlist and DNS-rebinding guard reject requests whose `Host» header is not
  permitted (`403 Invalid Host header»).
- A CORS allowlist admits `paseo://app» and localhost variants only.
- Origin checks on the WebSocket upgrade.

## 2. Daemon authorization

Principals hold **grants**. The permission vocabulary:

```text
daemon.read      daemon.manage    tunnel.manage    access.manage
workspace.read   workspace.write  workspace.manage automation.manage  hub.execute
```

`OWNER_PERMISSIONS» is all of them.

Rules:

- **Additive allows only.** There is no deny precedence. Absence of a grant is the denial.
- **Agents and terminals share `workspace.write».** This is deliberate: both mutate the
  workspace.
- **RPC names are never authority.** Authorization classifies the *operation*; a permission
  map in `authorization/operation-permissions.ts» holds the `INBOUND» table, the `OUTBOUND»
  table, and the lookup helpers. Legacy `hub.execution.*» maps to `hub.execute».
- A denied operation produces `rpc_error» with code `permission_denied» or `access_denied».

### Session permissions

`hello.sessionPermissions» narrows what a socket may do, independently of the principal's
grants. A paired mobile client can therefore be given a read-only session over a full-access
daemon.

## 3. Agent tool approval

This layer belongs to the provider adapter, not to authorization.

### ACP

- `kind = "mode"» when the tool snapshot is `switch_mode», else `"tool"».
- Actions come from the request's own `options»; a behaviour starting with `allow» is an allow,
  anything else a deny.
- Resolution must match an existing option id **and** its behaviour. Otherwise the preference
  order is `allow_once → allow_always» / `reject_once → reject_always».
- Duplicate allow kinds with different targets become a chooser, rendered with the tool text.
- Auto-accept approves only requests that carry some `allow*» option; a request with none is
  left to the user.

### Claude

- SDK `canUseTool» plus `PermissionResult».
- `ExitPlanMode» becomes a `plan» request. Resolving it must use the native call id, or a queued
  follow-up can be skipped.
- `bypassPermissions» and `auto» bypass; everything else maps to `acceptEdits».

### Codex

- `approval_policy» is `untrusted | on-request | never» or a `granular» object with
  `sandbox_approval, rules, mcp_elicitations, request_permissions, skill_approval».
- The `sandbox» field in the thread config is the enforcement.
- `auto-review» reroutes eligible `on-request» prompts through an auto-reviewer subagent,
  gated behind version probing.

### Manager side

- `respondToPermission» resolves through the session; an unknown id throws.
- Pending permissions are cleared on turn failure and cancel, and resolved as "Interrupted" on
  interrupt.
- Resolutions arriving while a response is in flight are buffered, not dropped.

## 4. Pairing

- The daemon keypair lives in `$(PASEO_HOME)/daemon-keypair.json».
- A QR code carries `ConnectionOfferV2»:
  `{ v: 2, serverId, daemonPublicKeyB64, relay: { endpoint, useTls? },
  minimumSecurityMode?: "protected" }».
- The offer is base64url-encoded into `https://app.paseo.sh/#offer=<offer>».
- New homes keep the relay disabled until pairing consent. `DaemonConfigStore» persists the
  desired state, the runtime starts and stops the outbound transport live, and pairing reads
  current state rather than a startup snapshot.

## 5. Relay cryptography

Two modes, `legacy» and `protected». **A present-but-invalid `protected» field is a hard
failure. It never falls back to legacy.**

### Protected

`Noise_NK_25519_ChaChaPoly_SHA256», revision 34, base64 inside the existing `e2ee_hello» /
`e2ee_ready» JSON.

- Token order: `["e","es"]» then `["e","ee"]».
- The prologue `"paseo-relay-e2ee/1"» is mixed first, then the responder static public key.
- The ephemeral key is zeroed on `split()»; an all-zero DH output is rejected.

### Legacy

X25519 plus NaCl `box», random 24-byte nonce, **no replay protection**. Kept only for old
clients.

### Constants

| Constant | Value |
| --- | --- |
| `PROTECTED_MODE_REQUIRED_CLOSE_CODE» / reason | `1008» / `"protected endpoint security required"» |
| `PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE» | `4002» |
| `PROTECTED_RECORD_FAILED_CLOSE_CODE» | `4003» |
| `DAEMON_RECORD_FAILURE_CLOSE_CODE» | `1011» |
| `REHANDSHAKE_REJECTION_CODE» / reason | `1008» / `"E2EE re-handshake transcript mismatch"» |
| `NOISE_PROLOGUE» | `"paseo-relay-e2ee/1"» |
| `HANDSHAKE_RETRY_MS» | `1000» |
| `MAX_PENDING_SENDS» | `200» |
| `ENCRYPTED_PAYLOAD_OVERHEAD_BYTES» | `40» |

### Record framing

```text
header:  kind(1) || flags(1) || totalLength(u32 BE)
then:    ciphertextLength(u16 BE) || ciphertext
```

`MAX_FRAME_BYTES = 0xffff_ffff»; `MAX_CHUNK_DATA_BYTES = NOISE_MAX_MESSAGE_BYTES -
NOISE_TAG_BYTES - 6». The reader rejects reserved flag bits, a duplicate FIRST, a kind or
length change, a FINAL mismatch, and a chunk-size mismatch.

### Frame kind preservation

E2EE preserves the application frame kind: text plaintext uses base64 ciphertext in text
frames, binary plaintext uses raw ciphertext in binary frames. Mixed-version peers stay
base64-only.

### Enforcement

`daemon.relay.requireProtectedSecurity» becomes `minimumMode» on both channel types. A daemon
with it set closes any legacy handshake with `1008».

## 6. Threat model

What the design protects:

- The relay operator cannot read workspace content, prompts, or agent output.
- A LAN attacker without the credential cannot open a socket.
- A DNS-rebinding page cannot reach the daemon through a browser.
- Agent credentials stay in the agent's own config; the daemon never stores them.

What it does not protect:

- Malicious content inside a workspace that the agent executes. Approval prompts are the only
  boundary, and `bypassPermissions» removes it.
- A compromised local user account. Everything under `$(PASEO_HOME)» is readable by that user.
- Pid reuse, copied credentials, and address-takeover races. Lock metadata is not a
  cryptographic identity.
- Legacy-mode relay traffic, which has no replay protection.

## 7. Invariants

1. An invalid `protected» handshake is fatal; there is no downgrade.
2. Grants are additive; there is no deny rule to reason about.
3. Authorization classifies operations, never message names.
4. A permission decision must match an advertised option id **and** its behaviour.
5. The daemon never stores provider API keys.
6. Pairing reads live relay state, not a startup snapshot.
7. Loopback never goes through a proxy.
