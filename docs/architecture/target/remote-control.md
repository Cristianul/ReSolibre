# Remote control target

## Timing and scope

The [Android/desktop prototype](../features/mobile.md) accepts requests from either side. The first network scope is the same LAN, without mandatory
ReSolibre accounts or a central identity service. Internet connectivity is later.

The playback device owns music access, session, queue, output, app volume and EQ. A
controller sends authorized commands and displays confirmed state. A phone
changing the PC's EQ changes processing on the PC.
Source credentials remain with the playback device.

Controllers browse the target device's authorized library/playlists through
bounded queries and display its actual queue. A desktop track ID never becomes
a phone-local path. Pause/resume, skip, seek and volume target that session;
volume always follows the [application-only contract](audio-processing.md).

Remote control does not imply audio casting, handoff, file transfer, synchronized
multiroom playback or cloud libraries. Handoff/transfers have later scopes below;
multiroom remains outside this plan.

## Pairing experience and identity

1. Start private LAN discovery on desktop launch and on first use of Devices
   on mobile. Desktop Off persists even with a saved route. Keep loopback
   available. Either side can select a Suggested device or add an IP with +.
2. The receiver shows a short-lived request with device name and comparison
   code. Approve or decline. The initiator checks the same code.
3. Choose a connected device to use the main player, EQ and Library with its
   session. Disconnect ends the session and keeps trust.
4. Automatically restore the last verified connection on startup or link loss.
   The original caller retries on the private subnet or loopback. Accept a
   retry only for matching saved routes and mutually pinned Noise static keys.
   Never show an approval prompt for a background retry. Restore the selected
   player only with fresh state. Disconnect cancels retries and retains pins.
   Forget device revokes the connected peer. Forget all clears local pins.
   A changed, unknown or revoked key requires both users to compare again.

Use established authenticated/encrypted transport and cryptographic libraries.
Do not design a custom cryptographic protocol, share one permanent master-key
file across devices, or treat LAN discovery as authorization. The current prototype assumes hostile LAN peers. It uses snow Noise XX
with fresh session keys, a versioned prologue and first-use comparison of
48 bits of the handshake hash. Only mutual approval enables sharing. A user who skips comparison can authorize the wrong device.
PC receives on 43187, Android on 43188. UDP announces a bounded name
and role on the local subnet. TCP carries pairing and controls. Allow a single request
at a time. Confirmation expires after 60 seconds. The name is an unverified
hint. Never publish these ports on the internet. Each fresh encrypted channel
scopes ordered frames and target revisions. Version 4 queues one action
plus the latest volume. Records allow 60,000 bytes, 48 labels and 150 ms
idle or 35 ms interactive pacing. A 512 × 512 RGB cover
uses 32 ordered chunks at 15 ms pacing. No peer paths or image URLs.
Store the local identity and up to eight pins in Secret Service or Windows
Credential Manager, or encrypted by an Android Keystore key. Keep the last
address, role, label and player choice with the corresponding pin. Never persist
codes, commands or plaintext keys in the profile.

## Commands and state

Expose a narrow versioned allowlist for playback, seek, queue, app volume, EQ
and authorized library/playlist queries.
Do not expose shell execution, arbitrary paths, raw libmpv commands, database
queries or general filesystem writes.

The playback device serializes state transitions. Use session IDs, revisions
and request IDs to reject stale commands and deduplicate retried mutations.
After reconnect, send an authoritative snapshot before incremental events.
Define backpressure, size/rate limits, timeouts and revocation propagation.

mDNS is an optional discovery mechanism, not the control protocol or authorization.
Evaluate WebSocket or another suitable transport for the same logical commands,
snapshots and events over direct reachable LAN and optional companion routing.
Keep domain handling shared; transport adapters must preserve authorization,
request identity and replay/stale rejection. Browser transport remains open.

```mermaid
sequenceDiagram
    participant U as User
    participant C as Controller
    participant P as Playback device
    participant E as Core / audio
    U->>C: Connect to device
    C->>P: Request association
    P-->>U: Show requesting device and comparison code
    U->>P: Approve matching request
    U->>C: Confirm matching code
    P-->>C: Establish device authorization
    C->>P: Typed seek or EQ command
    P->>E: Validate and apply
    E-->>P: Confirmed state
    P-->>C: Updated state / revision
```

This is a product flow, not a cryptographic handshake specification.

## Native versus browser

Native clients may support LAN discovery with a manual-address fallback.
Discovery is optional and must not reveal source credentials.
A general browser cannot be assumed to provide native multicast discovery,
trust arbitrary self-signed certificates, or connect from HTTPS to insecure
LAN services. Decide secure transport, browser permission and deployment
strategy with real-browser evidence. Account-free LAN control remains the
goal; a particular browser connection mechanism is not yet selected.

Internet control needs a separate NAT/reachability, privacy and deployment
decision, potentially involving user-managed networking or a relay. Do not
silently expose LAN ports publicly or add a mandatory account.

## Later handoff and explicit file transfers

Handoff transfers playback responsibility, unlike controlling another session.
Resolve the destination's available/authorized representation and position, or
use a separately permitted stream. Do not assume shared filenames or silently
replace versions. Define acknowledgement/failure behavior before stopping the
original session; unavailable destination audio must be reported honestly.

File transfer is opt-in and lower priority. Preview selected files/destinations,
check available storage and existing/duplicate candidates, bound work and verify
integrity. Recheck permissions and destination identity before finalizing; no
automatic deletion, overwrite or uncontrolled whole-library synchronization.
File-write authorization is separate from pairing for playback control.

## Optional companion and web clients

An optional self-hosted companion may host a web UI, playlist synchronization,
device registry/coordination, remote routing and persistent shared state. It
does not replace Jellyfin/Navidrome and is never required for their playback,
local use or directly reachable LAN control. Retain local ownership and define
state authority/conflict behavior before syncing; server loss cannot stop local
playback. Routing must not silently grant the relay access to music credentials
or broader device permissions. Deployment/trust details remain open.

Possible browser modes are a companion-served frontend, a locally served remote
UI or a later hosted frontend connecting to authorized services. Browser remote
control and browser-local playback have different capabilities. Local file access,
LAN discovery, cross-origin/secure transport, codecs, background audio and offline
storage require real-browser evidence; WebAssembly does not bypass restrictions.
Future cloud accounts, uploads and hosted synchronization are optional exploration,
not dependencies or commitments to operate a hosted service.

## Verification

Follow [security/privacy](security-and-privacy.md) and the
[test plan](../../testing/test-plan.md): unauthorized commands, request
expiry/reuse, revoked devices, replay, reconnect, stale sessions, concurrent
controllers and private-data disclosure. Test failed vault reads and writes.
