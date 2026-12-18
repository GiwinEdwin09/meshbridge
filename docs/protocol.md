# meshbridge protocol (v1.0)

The dev app talks to the generator app over **one WebSocket** (commands and live events) and
**plain HTTP** (file transfer, pairing, health). All types are defined once in
[`crates/protocol`](../crates/protocol/src); the TypeScript types in
`packages/shared/src/generated/` are generated from them, and a test fails if a message type below
is missing from this document.

Conventions:

- JSON, UTF-8. Timestamps are UTC unix **milliseconds**; sizes are bytes.
- Optional fields are always present and `null` when empty.
- Job and upload ids are UUIDs without dashes.
- Default port **47800**, listening on all interfaces (IPv4 and IPv6). Any reachable address works,
  including Tailscale addresses. There is no NAT traversal; use Tailscale away from home.

## Versioning

`protocol_version` is `"MAJOR.MINOR"` (currently `1.0`). Peers with different **major** versions
refuse to talk: the generator answers `hello` with `error { code: "protocol_mismatch" }` and
closes, and `POST /pair` answers 400 with the same code. Both UIs show the message. Minor versions
only add optional things and are tolerated.

## Pairing and auth

1. The generator app shows a 6-digit **pairing code** (single use, valid 10 minutes, regenerate
   any time).
2. The dev app calls `POST /pair` with the code. The generator returns a long-lived random **token**.
3. The dev app stores the token in the OS keychain. The generator stores only its SHA-256 hash.
4. Every HTTP request carries `Authorization: Bearer <token>`; the WebSocket carries the token in
   `hello`. Revoking tokens in the generator's settings disconnects every client.

Only `GET /health` and `POST /pair` are unauthenticated. Five wrong pairing codes in a row lock
pairing for 60 seconds (`rate_limited`).

## HTTP endpoints

| Method | Path                          | Auth   | Purpose                                    |
|--------|-------------------------------|--------|--------------------------------------------|
| GET    | `/health`                     | none   | Liveness, identity, protocol version       |
| POST   | `/pair`                       | none   | Exchange a pairing code for a token        |
| GET    | `/ws`                         | hello  | WebSocket upgrade                          |
| HEAD   | `/uploads/{upload_id}`        | bearer | Bytes received so far (`Upload-Offset`)    |
| PUT    | `/uploads/{upload_id}`        | bearer | Upload or resume an input file             |
| GET    | `/jobs/{job_id}/files/{name}` | bearer | Download an output file (`Range` supported)|

Error responses have the body `ApiError { code, message }` with a fitting HTTP status.

### `GET /health`

`HealthResponse { ok, name, generator_id, version, protocol_version }`.

### `POST /pair`

Body `PairRequest { code, client_id, client_name, protocol_version }`.
Success: `PairResponse { token, generator_id, generator_name }`.
Errors: 401 `unauthorized` (wrong or expired code), 429 `rate_limited`, 400 `protocol_mismatch`.

### Uploads: `HEAD` / `PUT /uploads/{upload_id}`

The client picks the `upload_id` (a UUID) and streams the raw file bytes as the request body.

Headers on `PUT`:

- `Upload-Length`: total file size.
- `Upload-Offset`: where this body starts (0 for a fresh upload).
- `X-Meshbridge-Sha256`: lower-case hex SHA-256 of the **whole** file.
- `X-Meshbridge-Filename`: original file name, percent-encoded UTF-8.

The generator appends the body to a partial file. When the partial file reaches `Upload-Length`,
it checks the SHA-256: on a match the upload is complete (`UploadStatus { complete: true }`); on a
mismatch the partial file is deleted and the response is 400 `bad_request`. If the connection
drops, `HEAD /uploads/{id}` returns the stored size in `Upload-Offset` and the client resumes with
a `PUT` starting there. `HEAD` also returns `Upload-Complete: true|false` and, once complete,
`X-Meshbridge-Sha256`, so a client that already sent the whole file (for example before a
reconnect) can skip the upload. A `PUT` whose `Upload-Offset` doesn't match the stored size gets
409 with the stored size in `Upload-Offset`. Max upload size is 512 MiB. `submit_job` copies the
uploads it uses into the job's folder; uploads themselves are deleted after 24 hours.

### Downloads: `GET /jobs/{job_id}/files/{name}`

Serves a finished output file. Supports `Range: bytes=N-` so interrupted downloads resume. The
client verifies the SHA-256 from `job_output` and discards the file on a mismatch. File names in
URLs are percent-encoded.

## WebSocket

Connect to `ws://<host>:<port>/ws`. Text frames, one JSON message per frame.

Every **client** message is a `ClientMessage`: the client's `client_id` merged with one command:

```json
{ "client_id": "5b0e…", "type": "cancel_job", "job_id": "9f2c…" }
```

The first message must be `hello`, within 10 seconds, or the generator closes the connection.
After a valid `hello` the generator sends `welcome` with the full queue and adapter list. After any
reconnect the client simply starts over with `hello` and replaces its state with `welcome`'s:
the generator is the source of truth.

Reconnect: the dev app retries with exponential backoff (1 s doubling to 30 s, with jitter).

### Client → generator

### `hello`

`{ protocol_version, app_version, token, client_name }`. Opens the session. Wrong token →
`error { code: "unauthorized" }` and close. Major version mismatch → `error { code:
"protocol_mismatch" }` and close. Otherwise → `welcome`.

### `submit_job`

`{ request_id, job: JobRequest }`. `JobRequest { label, inputs, stages }`:

- `inputs`: `JobInput { kind, name, upload_id, text }`. Files must be fully uploaded first.
  Text inputs set `text` instead of `upload_id`.
- `stages`: ordered `StageSpec { kind, adapter_id, params }`. The first must be `generate`;
  optional `refine`, `texture`, `postprocess` follow in that order, at most one of each. Each
  stage's output files become the next stage's `mesh` input. Missing params use the adapter's
  defaults; values are validated against the adapter's `[params]`.

Answered by `job_accepted` (same `request_id`) or `error` (same `request_id`).

### `cancel_job`

`{ job_id }`. Queued jobs become `cancelled` immediately. Running jobs: the worker gets a cancel
line on stdin and SIGTERM (Unix) / CTRL_BREAK (Windows); after a grace period (5 s) the whole
process tree is killed. Then `job_state` = `cancelled`.

### `reorder_queue`

`{ job_ids }`. New order for queued jobs: listed jobs first, in that order; unlisted queued jobs
keep their relative order after them. Answered (to everyone) by `queue_order`.

### `remove_job`

`{ job_id }`. Deletes a finished (`done`, `failed`, `cancelled`) job and its files on the
generator. Never touches the dev app's local copies. Answered (to everyone) by `job_removed`;
`error { code: "invalid_state" }` for queued or running jobs (cancel them first).

### `list_adapters`

`{}`. Answered by `adapters_changed`.

### `list_jobs`

`{}`. Answered by `queue_snapshot`.

### `subscribe_stats`

`{ enabled }`. Start or stop receiving `stats` (about once a second).

### `results_fetched`

`{ job_id }`. The client downloaded and verified the outputs. The generator deletes the job's
working files (inputs and intermediate stage folders). Output files are kept until the retention
period ends (default 24 h after the job finished), then `outputs_expired` becomes `true`.

### Generator → client

### `welcome`

`{ protocol_version, generator_version, generator_id, generator_name, jobs, adapters }`. Sent after
a valid `hello`. `jobs` is every job the generator knows (all clients), ordered queued-first by
position, then newest first.

### `job_accepted`

`{ request_id, job: JobInfo }`. Sent to the submitting client. Every other client sees the new job
through `job_state` = `queued`.

### `job_state`

`{ job_id, state, error, job: JobInfo }`, broadcast to every client whenever a job changes state:
`queued`, `running`, `postprocessing` (the current stage is a post-process stage), `done`,
`failed`, `cancelled`. A job that was running when the generator stopped is marked `failed` with
the error `"generator restarted"`.

### `job_progress`

`{ job_id, stage_index, stage_kind, adapter_id, stage, step, total, message }`, broadcast while a
job runs, throttled to about 2 per second per job. `stage` is the worker's own sub-stage name
(e.g. `shape`); `total` is 0 when unknown.

### `job_output`

`{ job_id, files: [OutputFile { name, size, sha256, url }] }`. The final files, sent just before
`job_state` = `done`. `url` is a path on the generator (see Downloads).

### `job_removed`

`{ job_id }`. The job is gone from the generator.

### `queue_order`

`{ job_ids }`. Queued jobs in run order after a reorder or cancel.

### `queue_snapshot`

`{ jobs }`. Reply to `list_jobs`; same shape and order as `welcome.jobs`.

### `stats`

`Stats { timestamp, gpu: [GpuStats], gpu_note, cpu: { usage_pct, cores }, ram: { used, total } }`,
about once a second, only to clients that sent `subscribe_stats { enabled: true }`.
`GpuStats { index, name, util_pct, vram_used, vram_total, temp_c, power_w }`. When NVML is missing
(macOS, AMD, no NVIDIA driver) `gpu` is empty and `gpu_note` says why.

### `adapters_changed`

`{ adapters: [AdapterInfo] }`. Sent when the adapter list changes (rescan) and in reply to
`list_adapters`. Adapters that can't run on the generator are included with `available: false`
and an `unavailable_reason`.

`AdapterInfo { id, name, version, kind, description, inputs, outputs, requirements, params,
available, unavailable_reason, source }`, `ParamSpec { key, label, type, default, min, max, step,
options, help }` with `type` one of `int`, `float`, `bool`, `enum`, `string`.

### `error`

`{ code, message, request_id, job_id }`. Codes: `protocol_mismatch`, `unauthorized`,
`bad_request`, `not_found`, `invalid_state`, `adapter_unavailable`, `rate_limited`, `internal`.

## Example session

```text
→ {"client_id":"c1","type":"hello","protocol_version":"1.0","app_version":"0.1.0","token":"…","client_name":"MacBook"}
← {"type":"welcome","protocol_version":"1.0","generator_version":"0.1.0","generator_id":"…","generator_name":"gpu-box","jobs":[],"adapters":[…]}
→ PUT /uploads/u1   (image bytes)
→ {"client_id":"c1","type":"submit_job","request_id":"r1","job":{"label":"chair.png","inputs":[{"kind":"image","name":"chair.png","upload_id":"u1","text":null}],"stages":[{"kind":"generate","adapter_id":"mock","params":{"steps":20}}]}}
← {"type":"job_accepted","request_id":"r1","job":{…"state":"queued"…}}
← {"type":"job_state","job_id":"j1","state":"running",…}
← {"type":"job_progress","job_id":"j1","stage_index":0,"stage_kind":"generate","adapter_id":"mock","stage":"shape","step":7,"total":20,"message":null}
← {"type":"job_output","job_id":"j1","files":[{"name":"model.glb","size":1234,"sha256":"…","url":"/jobs/j1/files/model.glb"}]}
← {"type":"job_state","job_id":"j1","state":"done",…}
→ GET /jobs/j1/files/model.glb
→ {"client_id":"c1","type":"results_fetched","job_id":"j1"}
```
