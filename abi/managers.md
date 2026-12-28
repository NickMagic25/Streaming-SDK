# Plugin management through the C ABI

Open domain `managers` with the `managers` Cargo feature. Applications needing only one side can enable `host-managers` or `viewer-managers` individually. These are administrative handles for trusted application code. The caller supplies trusted storage paths and controls repository approval, module installation and operation registration. Never hand these endpoints to untrusted plugins or forward unreviewed requests to them.

All inputs and outputs are JSON except operation data, which uses raw bytes. Methods with no arguments accept an empty span. A malformed request returns INVALID, an unavailable method returns UNSUPPORTED, and an SDK failure returns FAILED with a diagnostic. Host settings and client command failures preserve the SDK problem code as a prefix, e.g. `conflict:`. Reread stale revisions and review changes before retrying.

## Host

Open with `{"kind":"host","database":"/private/app/plugins.db"}`. The containing directory must exist. Add optional `inventory` with the host configuration path to enable the signed update queue. Re-register trusted built-ins on each startup.

| Method | Input | Result |
| --- | --- | --- |
| register_builtin | Object with id, schema and optional peer_edits in host settings format | null |
| register_verified | Object with id, operator pinned_key path, executable path, signature path, schema and optional peer_edits | Verified plugin settings snapshot |
| database.driver_dependencies | none | Recorded driver claims for the active database |
| catalog | none | Settings entries |
| entry, snapshot | JSON plugin ID string | Catalog entry or resolved settings |
| save | Object with id, numeric revision and values | Updated catalog entry |
| set_enabled | Object with id, numeric revision and boolean enabled | Updated catalog entry |
| updates.status, updates.tick | none | Current queue status, after advancing work for tick |
| updates.tick_at | Unix time in seconds | Queue status after scheduler tick |
| updates.notices | none | Available count, failure and restart flags |
| updates.request | Object with action (check, download or install) and optional id | SDK request result |
| updates.set_mode | Object with revision and mode (off, check, download or install) | Saved policy |
| installed_bundle | Object with id and trusted config path | Verified installed bundle path or null |

The inventory may instead be an object. Its optional fields are `distribution` (version and optional config path), `bundles` (map of IDs to bundle configs), `sessions` (Linux and Windows), `encoders` and `observers` (Linux). The last three are arrays of configuration paths. An empty object starts an empty inventory. The SDK binds queue permissions to this host database.

Set `https` to true in the host configuration to supply an application HTTPS fetcher for operator-configured sources. A queue worker calls the peer's `updates.https` with origin, path and byte limit. Use the application HTTPS policy, enforce the requested limit and return the raw response. For package downloads the synchronous service `progress` accepts [received,total] bytes. Release verification and permission checks remain in the SDK. A background job may retain the peer beyond the endpoint lifetime.

### Linked operations

Supply a peer and call `operation.register` with a definition such as

```json
{"id":"capture","title":"Capture","plugins":[
  {"id":"color","title":"Color","before":true,"after":true},
  {"id":"alternate","title":"Alternate","replace":true}
]}
```

Plugins can include a `fields` array of SDK settings fields. Each plugin is either a replacement or a decorator. Use before and/or after for simple transforms, or around for explicit control of delivery. Enable decorators with `set_enabled`. Set the provider using `operation.select` with id, revision and provider. New selections and settings apply on next open.

Call `operation.open` with `{"id":"capture","session":null}` or any JSON session value. One operation can be active per endpoint. Each selected plugin receives `operation.<plugin-id>.open` with snapshot and session. Its response is ignored on success. Inspect `operation.status` for provider, revision, decorators, skipped IDs and closed state. The additional `skipped_details` list gives the ID, decision and violation for each skipped decorator. An optional `session_slot` in `operation.open` identifies a bound `operation.session` resource. Each open callback may borrow its `session` view for the duration of that callback only. Use an application-defined type with trusted, synchronized access.

Call `operation.call` with raw bytes. Each callback returns the transformed bytes. The manager orders `operation.<plugin-id>.before`, `operation.<operation-id>.owner` or `operation.<plugin-id>.replace`, then `operation.<plugin-id>.after`. A zero-length response is valid data. Fail the callback to abort that item. By default the byte interface treats all successful responses as delivered. Call `operation.close` before opening another operation. The SDK sends a best-effort `operation.<plugin-id>.close` notification with empty input when an initialized instance drops.

### Framed replies and opaque application items

Set `"framed":true` on any operation definition to enable explicit idle, delivery, and callback failure codes. This applies to before, owner, replacement, and after callbacks. Their inputs are unframed bytes. Open and close callbacks keep their existing contract.

| Callback reply | Meaning |
| --- | --- |
| One byte 0 | Idle. Before skips the entire inner operation. An idle terminal suppresses all after callbacks. An idle after withholds the delivered result and records a Degrade explanation. |
| Byte 1 followed by any payload | Proceed or deliver, including a zero-length item. |
| Byte 2 followed by a negative little-endian signed 32-bit integer | Fail the call. Read the original integer in `operation.last` as `cause_code`. Discard partial output. |

The marker bytes are a wire encoding. When adapting `StreamingHostCall`, map C status 0 to marker 1, C status 1 to marker 0 and negative codes to marker 2. On success `operation.call` uses the same idle and delivery encoding. A failed decorator retires, while an ordinary terminal error permits another call. No call is replayed.

For a framed generic operation the host can instead call `operation.call_item` with a JSON resource slot name. Bind an application-owned opaque object under kind `operation.item`. Before, terminal and after may borrow the same object via the `item` view of that kind on the calling thread. The first payload is empty. The host must provide the agreed object type and exclusive access during the call. Never retain the view or send it to a worker. A missing or mismatched slot fails before dispatch.

### Around decorators

On a framed byte, capture or video operation set `"around":true` instead of before, after or replace. The SDK calls `operation.<plugin-id>.around` with the raw request. The decorator may skip the inner operation or call `streaming_service_v1` with method `operation.next` once, synchronously, on the callback thread. Supply the raw request to pass inward, empty for capture. The same application item remains borrowed during forwarding. A second call fails without invoking another provider.

The service returns a single JSON header, line feed byte and optional raw output. The header result is `deliver`, `idle` or `fail`. Only delivery carries output. Failure carries `cause_code` instead of exposing provider diagnostics. The downstream SDK decision remains in the host. Return the same format, or return `{"result":"forward"}` and a line feed to forward the original result, including its cause and decision. The latter requires a previous call to next.

A synthesized result must include a checked SDK decision. For example, a decorator can skip next and return `{"result":"deliver","decision":{"disposition":"Fulfilled"}}` followed by a line feed and the replacement bytes. A change in disposition after next requires an explanation. A recovery can use the following single-line header followed by a line feed and backup bytes.

```json
{"result":"deliver","decision":{"disposition":{"Changed":"UseFallback"},"explanation":{"operation":"operation.call","action":"UseFallback","warning":"Used backup","reason":"Primary provider unavailable","outcome":"Sending backup"}}}
```

Omit decision when preserving the downstream disposition. A failed result may supply a negative cause_code. A new failure must include a FailOperation explanation. Headers are limited to 4096 bytes. Invalid replies fail the current item and retire the decorator.

### Application owner lifecycle

For framed generic operations, set `"owner_factory":true` in `operation.open` to use the application provider factory. The SDK calls `operation.<id>.open` only if it selects this owner. Its input carries the session and null snapshot. A session view is available here if requested. Successful initialization registers a single deferred `operation.<id>.close` callback. During any byte or typed media factory callback, including decorator and replacement opens, the peer can use the [worker services](state.md) on the calling thread. The SDK binds these services to that provider's context. The optional session view remains available during the same callback. Use `worker.reserve` to claim a resource and `worker.defer_cleanup` to register a label for `worker.cleanup` on retirement. Deferred callbacks also run on failed initialization. Release any remaining partial resources locally. The service scope ends when the factory returns.

The `operation.<id>.owner` callback receives raw input and replies with a JSON header, line feed and optional payload, using the same result and decision fields as around callbacks. This owner must provide a checked decision on every result, including idle. Forwarding is unavailable. The SDK preserves explanations, including fallback and failure audit IDs. The scoped service `operation.cancelled` accepts empty input during owner initialization, dispatch and cleanup and returns the SDK cancellation boolean. Retirement signals cancellation before cleanup.

### Capture and video

Use `operation.register_capture` or `operation.register_video` with the same definition to select the SDK typed capture or video adapter. A selected application owner receives `operation.<operation-id>.open` with null snapshot and the supplied session. The application or replacement receives an empty request for capture, or a video frame for encoding. The owner or replacement replies with one zero byte for idle, or a leading byte of value one followed by the delivered payload. The operation result uses that same framing. The before and after decorators see only payload bytes as input. They return raw bytes unless framed is true. A capture before callback observes an empty request. Its returned bytes are discarded. After runs only upon delivery. Owner cleanup receives `operation.<operation-id>.close`.

`operation.last` returns null initially and after a successful open until the first call. If the SDK rejects a byte, capture or video open, read `operation.last` immediately for the failing `id`, SDK `decision`, nullable `violation`, `delivered:false` and the original callback `cause_code` when available. Provider error messages remain private. Optional decorator startup failures appear in `operation.status.skipped_details` on the active stream. After a call, `operation.last` reports the decision and delivery flag. Failed byte, capture and video calls include the same failure details as failed opens. A successful retry clears those failure details. Discard partial output on failure. The SDK retires faulty decorators and determines when an operation must be reopened.

## Client

Open with `{"kind":"client","id":"org.example.viewer","version":"1.0.0"}`. Optional `builtins` entries contain id, name, contract, optional version and settings fields. The SDK owns these descriptor-only defaults. Register executable providers separately in the native domain. Optional absolute directories `private_data` and `bundled_plugins` override desktop defaults. Only use trusted application packages for the latter.

| Method | Input | Result |
| --- | --- | --- |
| identity | none | Application ID, version and resolved storage paths |
| run_command | Launcher argument array after the program name | Boolean handled flag, CLI replies on stdout |
| protocol.run | Management arguments as a string array | null, SDK progress and result on stdout |
| run_preflight | Trusted launcher argument array | Boolean handled flag after explicit approval |
| incident | Object with level (warn or error), operation, message, reason and outcome | null, escaped incident on stderr |
| state | none | Full manager state envelope |
| request | One to five strings in a JSON array, each at most 16 KiB | Original manager protocol envelope |
| module | [action, id] with null ID allowed for list | Signed distribution operation result |
| module_updater | [action, argument or null] | Core updater result |
| selected | Versioned contract string such as "video-filter/1" | Number selected without loading libraries |
| managed | Boolean allowing controller maps | Active signed revisions, filter and pad |

`request` forwards the [client manager](../plugins/README.md) command set including preview, trust, refresh, remove-repo, install, update, uninstall, enable, disable, save-settings and choose. For example, send `["state"]`. To review a release, send `["preview", source, channel]` with a GitHub repository URL and `stable` or `prerelease`, or an absolute file path and `zip`. After confirming the publisher fingerprint and selected plugin, send `["install-release", source, channel, preview.pin, pluginId]`. Obtain user approval of the publisher fingerprint before trust. Call blocking updates off the UI thread.

The launcher preflight route executes native package code. It requires a trusted application peer returning JSON true to `managers.authorize_preflight` after verifying the application identity, bundled_plugins directory and args. Only approve trusted packages implementing the SDK ABI. Never send credentials, raw protocol data or unverified causal claims in incidents.

Absent filter and pad are null. Signed filters carry the id and effective eight and ten bit lookup tables in `eight` and `ten`. Pad `destinations` maps each source face-button index to its destination. Pass the viewer grant to the [native endpoint](native.md) for rendering, pacing, device sessions and callback tables. The original [client manager ABI](../client/include/plugin_manager.h) remains available.

## Shared owners

For trusted applications, `streaming_share_v1` exports `manager` (live settings registry and database), `database` (database only) or `viewer` (client manager, identity, paths and callback registration pins). A source can close after export. Use `streaming_open_shared_v1` with exactly one matching capability and `{"kind":"host"}` or `{"kind":"client"}`. Do not supply a second identity or path. A database opens a separate settings registry. A manager shares its existing registrations. Neither grants local operator authority or transfers live operations, sessions or callbacks for the new endpoint. A shared viewer retains linked native code through its last owner and still requires explicit preflight approval.


An embedded Rust host can publish its existing registry with
`streaming_abi::export_host_manager(manager.clone())`. Adopt the single
owned C grant on the same linked runtime with
`unsafe { streaming_sdk::Shared::from_raw(grant.cast()) }`. Open a
`managers` endpoint with `{"kind":"host"}` and this grant on each calling
thread. Its built-ins include later registrations. For an authenticated
console, export `database` from that endpoint and open `packages` with
the database grant and `{}`. Keep both handles private to the host.

Host manager requests other than `operation.call` have a 1 MiB input limit.
Oversized edits return FAILED with the `limit_exceeded:` prefix before
the manager checks the revision or looks up the plugin ID.

To share a running update queue across threads, export `queue` from a host
opened with an inventory. Supply only that capability when opening a new
`managers` handle with `{"kind":"queue"}`. The recipient can use the six
`updates.*` methods, including policy changes, downloads and installs.
Only issue it to trusted administrators. It retains the same pending job,
progress, scheduler, permissions database and original HTTPS callback. It
cannot replace the callback, export further services or access other host
functions. A `manager` grant alone does not share the running queue.

An embedded Rust host that already owns a configured `PackageUpdates` can
publish it with `streaming_abi::export_update_queue`. The registration
preserves its existing policy namespace, live approval store and audited
transport. Pass the returned C grant to a consumer using the same linked
runtime. A Rust consumer can take ownership once with
`unsafe { streaming_sdk::Shared::from_raw(grant.cast()) }`. Every consumer
opens a normal queue handle and uses the same C operations above.

The source may close after export. Releasing the grant ends its use for
new opens. Existing recipients and running jobs retain their references.
The SDK still checks package permissions on install. Close all recipients
before final callback runtime retirement.

Share `operations` from the host to open multiple independent streams from one registration. Open each recipient with `{"kind":"operations"}` and a distinct application owner peer. Each receives a snapshot of registered definitions, with settings resolved at stream open. The original registration peer handles decorators and replacements, and must support concurrent use. The recipient peer handles the application owner. Registration code remains pinned after source close. Only operation.open, operation.call, operation.call_item, operation.last, operation.status and operation.close are available on the recipient. It cannot change the provider selection or export registry or database authority.
