# Blaxel pitfalls

What we learned the hard way running tod on Blaxel sandboxes (Sept to Nov 2026).
Only behavior that still holds is listed here. Things Blaxel fixed and bugs that
turned out to be tod's own are left out. The one exception is
[Fixed by Blaxel](#fixed-by-blaxel), kept so nobody works around a bug that is gone.

Each item reads **fact** → *what to do about it*. Numbers are measured, mostly in
`us-pdx-1` or `us-was-1` with 2 to 8 GB sandboxes.

**Jump to:**
[Top 12](#top-12) ·
[Open Blaxel bugs](#open-blaxel-bugs) ·
[Standby and wake](#standby-and-wake) ·
[Errors and not-ready](#errors-and-not-ready) ·
[Create, fork, delete](#create-fork-delete) ·
[The PUT trap](#the-put-trap-updating-a-sandbox) ·
[Egress proxy](#egress-proxy-and-secrets) ·
[Process API](#process-api) ·
[Filesystem API](#filesystem-api) ·
[Disk, memory, images](#disk-memory-images) ·
[Ports and edge](#ports-edge-previews) ·
[Labels, names, env](#labels-names-env) ·
[Schedules](#schedules) ·
[Jobs](#jobs) ·
[Volumes](#volumes) ·
[Agent Drive](#agent-drive) ·
[Auth and `bl`](#auth-and-the-bl-cli) ·
[Billing](#billing) ·
[Unsettled](#unsettled-conflicting-evidence) ·
[Not Blaxel](#looks-like-blaxel-but-isnt) ·
[Fixed by Blaxel](#fixed-by-blaxel)

---

## Top 12

The ones that cost us the most time.

1. **`PUT /sandboxes/<name>` replaces the whole spec.** Blaxel's own docs example (only `spec.network`) clears the image and the sandbox ends `FAILED`. → *GET the record, change it, PUT all of it back.*
2. **`GET` never returns proxy secret values.** A read-modify-write (to set labels, say) sends back blank secrets, and every proxied call gets 401. → *Resend every secret with any PUT.*
3. **Blaxel's fixes don't reach existing sandboxes.** A platform patch applies only to sandboxes and forks made after it; older ones, and every fork of them, keep the old behavior. → *After a Blaxel fix, rebuild goldens (and their forks) before testing it.*
4. **A not-ready sandbox answers 404**, the same status as "no such sandbox". Only the body tells them apart. → *Never read a 404 as "gone" without checking the body.*
5. **Any open connection keeps a sandbox awake, and you pay for it.** An idle WebSocket counts. → *Close idle sockets. tod parks them after 3 to 10 s.*
6. **Create and fork are not idempotent.** A POST that failed can still produce the sandbox, minutes later. → *Look again before retrying. Never blindly retry a fork.*
7. **The proxy can only be set at creation, and a proxy with zero rules is dropped.** → *Create every sandbox with a proxy and at least one placeholder rule.*
8. **The proxy is a TLS man-in-the-middle.** apt, pip, Java and git-gnutls ignore `SSL_CERT_FILE`. → *Install the CA system-wide on every sandbox and every fork.*
9. **A fork copies its source's labels, memory, ports and env.** A fork of a golden claims to be a golden. → *Relabel right after forking.*
10. **Labels can be set but never removed.** → *Set unwanted labels to `false`; readers check the value.*
11. **Env values are masked (`****`) in GET and list**, and env cannot be added to an existing sandbox. → *Put identity in labels, not env.*
12. **The root disk is RAM**, with no swap. A full disk is memory pressure, and both kill processes. → *Watch free space; share caches.*

---

## Open Blaxel bugs

Still present as of 2026-12-04.

- **Unrendered proxy template in a fork.** A fork's `HTTPS_PROXY` can be the literal `{{file(...)}}` template (seen after relabelling or new proxy rules, as late as 2026-11-21).
  - git: "Unsupported proxy syntax". curl and npm reject it. Node 22 dies with `ERR_PROXY_INVALID_CONFIG` before running anything.
  - → *Override `HTTP(S)_PROXY=http://localhost:49152` explicitly in the fork's env.*
- **A fork reads `DEPLOYED` with a URL about 1 s after the POST**, long before it exists. A PUT then lands on a sandbox still being made.
  - → *Wait on a real readiness probe, not on status.*
- **`FORK_FAILED`.** A fork can answer `502 ... context deadline exceeded (FORK_FAILED)`, especially while its source is being replaced. Nothing is made, and a later try works.
  - → *Retry with long waits (tod: 20 s, 60 s, 120 s), after confirming the target is absent.*
- **The listing can omit sandboxes that exist**, during Blaxel 502 trouble. One daemon start lost 17 at once.
  - → *Confirm every "missing" sandbox with a GET by name.*
- **Images built from another registry can vanish.** The baked `sandbox/tod-lv-base:latest` disappeared once (`IMAGE_NOT_FOUND`). → *Be ready to re-bake (about 46 s).*

---

## Standby and wake

**What sleeps it**
- Standby starts about **13.5 s** after the last connection through Blaxel's proxy closes (the console says about 14 s). Measured by the control plane: 15 to 40 s.
- Only connections through Blaxel's proxy count as activity. CPU does not: a busy loop is frozen too.
- **Any open connection** keeps it awake, idle or not (tested 90 s; Blaxel's docs say up to 15 min).
- A process started through the process API **without** `keepAlive` does not hold it.
- In-process timers stop during standby. → *Use Blaxel schedules for timed wakes.*
- The sandbox clock can be seconds off (3.9 s ahead in one test). → *Don't time things with it.*

**What keeps it awake**
- A process started with `keepAlive: true` through the local process API (`127.0.0.1:8080`, no auth from inside) holds it until its `timeout`. tod's relay holds this way with `exec sleep`.
- **Undocumented:** `BLAXEL_SCALE_FILE=/uk/libukp/scale_to_zero_disable` is a counter. Writing `+`, `-` or `=N` changes it, and while it is above 0 the sandbox never sleeps. Nothing resets it, so a crashed owner holds the sandbox forever. → *Don't use it.*

**What wakes it**
- **Control-plane calls never wake** (`api.blaxel.ai`: get, list, schedules, billing, Drive S3). → *Poll status freely.*
- **Any request to the sandbox URL wakes it** (process API, filesystem, `/port/<n>`). Processes and files resume intact.
- A wake adds **150 to 450 ms**, flat for sleeps up to 60 min. Process-API echo: 217 to 282 ms cold, 70 to 175 ms warm. Most of it is the edge, not the resume.
- After resume every TCP connection is dead. → *Reconnect after a wake.*
- `ps` START times after a resume can look like a restart. They aren't.

**Status vs. state**
- `status` is the deployment's. A sleeping sandbox is still `DEPLOYED` with a URL. → *Read `state` (`RUNNING` / `STANDBY`); it can be missing.*
- `state` lags: it read `STANDBY` about 3 min after a schedule woke the sandbox. → *Trust a health probe for liveness.*
- Statuses seen: `DEPLOYED`, `DEPLOYING`, `FAILED`, `TERMINATED`, `DELETING`, `DELETED`, `EXPIRED`, `EXPIRING`.

---

## Errors and not-ready

- **Not-ready 404.** After a wake, create, redeploy, or the start of a delete, the platform holds the request about 30 s, then answers:
  ```json
  {"error":{"code":"WORKLOAD_UNAVAILABLE","origin":"platform","retryable":true,
   "safe_to_retry_request":true,"dispatch_state":"not_dispatched",
   "action":"Retry with exponential backoff: 500ms -> 30s, giving up after ~60s"}}
  ```
  - Same status as a real "not found" and as the process API's "process not found".
  - Usually clears in about 30 s. Seen: 90 s blocking a pause; minutes on the first fork of a new golden; more than 25 min on one stuck fork (only a delete cleared it).
  - Other wording for the same thing: "workload is not ready", "not ready yet", "Resource '<name>' is currently not available" (under various statuses, right after a proxy update).
  - → *Classify by body text. Treat it as "unknown", never "gone". tod waits up to 2 min.*
- **502 / 503 / 504 while waking**: "could not proxy the request to the workload". It can recur briefly even after one request got through. A resume can take over 6 s.
  - → *Retry idempotent requests. Replay a POST only if `dispatch_state` is `not_dispatched`.*
- **Error body** carries `status`, `message`, `code`, `retryable`. A 403's `message` has a stack trace after the first line. → *Show only the first line.*
- **Blaxel's own backoff advice:** 500 ms → 30 s, give up after about 60 s, no fast or concurrent retries.
- **Permanent:** 401, 403, other 4xx. **Transient:** 429, 502, 503, 504, not-ready 404, timeouts.
- A restartOnFailure process can be restarted by the platform before your own start arrives: 400 "process with name '...' already exists and is running".

---

## Create, fork, delete

**Create**
- POSTs are **not idempotent**. Blaxel can finish making the sandbox after the call failed. → *Re-check (tod: 3 looks, 3 s apart) before calling it absent.*
- The proxy returns **407** for about the first second after creation. → *Retry.*
- A fork or a new sandbox starts **no processes** of yours. → *Start daemons after provisioning.*

**Fork**
- Fork is a **per-workspace feature**. Without it: "fork feature is not enabled for this workspace" or 403 "Sandbox snapshot/fork feature is not enabled". Create still works with the same key.
- API: `POST /sandboxes/<src>/fork {targetType:"sandbox", targetName, envs}`. 409 = target exists. CLI: `bl fork sbx/A sbx/B`.
- Works while the source is in standby.
- **Copies** files, installed tools, labels, ports, memory and env.
  - `envs` at fork time can override or add, never remove.
  - **Memory cannot be changed**: a fork of an 8 GB golden is 8 GB.
  - **Agent Drive mounts are not kept.** → *Mount again on every fork.*
- A fork does not depend on its source afterward; the source can be deleted.
- A fork usually deploys in 1 to 2 s, but may not show in GET for a while. → *Poll fast at first (tod: 250 ms for 20 s, then 2 s).*

**Delete**
- Deleting a sleeping sandbox wakes it first, which **can take minutes**. It answers "not ready" meanwhile. → *Allow long timeouts (tod: 15 min).*
- A deleted sandbox lingers as `TERMINATED` or `DELETING` and **keeps its name taken** (and its volume attached) for a while. → *Wait until it is really gone before reusing the name.*

**Expiry**
- New sandboxes report `expiresIn` of **7 days** (tier-dependent).
- An expired sandbox can stay `status=DEPLOYED` for about an hour while `state` says `EXPIRED` / `EXPIRING` and it answers `WORKLOAD_UNAVAILABLE`. → *Check `state` too; decide reuse by a health probe.*
- An `EXPIRING` sandbox keeps running until its TTL ends.

---

## The PUT trap (updating a sandbox)

- `PUT /v0/sandboxes/<name>` **replaces the whole spec**.
  - Blaxel's docs example (`metadata.name` + `spec.network` only) left the sandbox `FAILED`: image cleared, memory reset to 1024, ports dropped.
  - The SDK merges for you; raw HTTP and `bl apply` do not.
  - → *Always GET, edit, PUT everything back.*
- `GET` masks env as `****` and **never returns proxy secret values**.
  - PUTting `****` env back keeps the real values (good).
  - PUTting the proxy back without secrets **blanks them** (bad).
  - → *Any PUT, including a label change, must carry the full proxy with every secret.*
- With a full spec, a proxy PUT on a long-running sandbox: 200 in 0.23 s, new secret live within 1 s, no redeploy, files and processes kept.
- A network update on a fork costs about 2 s of redeploy. Files survive on sandboxes made after 2026-11-11 (see [Fixed by Blaxel](#fixed-by-blaxel)).
- Replacing proxy secrets is all-or-nothing. → *Never drop a secret you don't hold a value for.*

---

## Egress proxy and secrets

**Setup**
- The network proxy (`spec.network.proxy`) is a **public preview**.
- **Only at creation.** It cannot be added later or fully disabled. Rules and secrets can be replaced.
- **A proxy with zero rules is dropped**, and then the sandbox can never have one. → *Always include a placeholder rule.*
- Shape: `{enabled:true, routing:[{destinations:[host], headers:{H:"... {{SECRET:name}}"}, secrets:{name:value}}]}`.
- Secret names: letters, digits, `_` only.

**What a sandbox sees**
- `HTTP_PROXY` / `HTTPS_PROXY=http://localhost:49152`.
- `SSL_CERT_FILE=/etc/ssl/certs/sandbox-ca-bundle.crt`, plus `CURL_CA_BUNDLE`, `REQUESTS_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`. The CA itself is `/etc/ssl/certs/proxy/proxy-ca.pem`.
- Secrets appear in no env var and no file.
- Only HTTPS goes out. **No SSH egress.** → *Rewrite git SSH remotes to HTTPS.*
- Blaxel images ship an **empty `/etc/hosts`**, so musl can't resolve `localhost`. → *Add loopback entries, or use `127.0.0.1:49152`.*

**TLS interception**
- The proxy terminates TLS with its own CA.
- **Ignore `SSL_CERT_FILE`:** apt (gnutls), pip / requests (certifi), Java, git built with gnutls. Rust's bundled webpki roots fail with `UnknownIssuer`.
- A fork's proxy update **replaces the CA files**.
- → *Install the CA into the system store on every install and every fork ([assets/sandbox/trust-proxy-ca.sh](../../assets/sandbox/trust-proxy-ca.sh)); use the host CA store in Rust clients.*
- git needs `http.sslCAInfo=$SSL_CERT_FILE` if not using the system store.
- **Node's `fetch` ignores the proxy** unless `NODE_USE_ENV_PROXY=1`, so nothing gets injected.

**Rule matching**
- Matches on **destination host only**: no paths. URL userinfo, case and port are ignored. `host.` with a trailing dot is a different host.
- Several rules on one host merge their headers; a later rule overrides the same header.
- The proxy **overwrites** an existing header of the same name (a placeholder token is replaced). Tools like `gh` and Claude Code work with a placeholder token.
- `{{SECRET:name}}` in a **client-sent** header is substituted for any secret of a rule on that host. → *Pick between secrets for one host this way, since paths can't.*
- A host that echoes headers (httpbin) hands the secret back. → *Exact hosts only, never `*`.*
- A Blaxel API key injected through the proxy works for schedules but `/v0/profile` answers 401.

---

## Process API

- Listens on **port 8080** in every sandbox. → *Never use 8080 for your own server.*
- Unauthenticated from inside (`127.0.0.1:8080`); needs the Bearer token from outside.
- Runs commands via `sh -c` with **`HOME=/blaxel`**, and on some images cwd `/blaxel`. → *Set `HOME` yourself.*
- Reaps only its own children; **PID 1 never reaps orphans**, so killed processes pile up as zombies. → *`exec` your command; make a long-lived process a subreaper.*
- Shapes:
  - `POST /process {command, waitForCompletion, timeout}` → `exitCode`, `logs`, `status`.
  - Background: `timeout: 0`, `restartOnFailure`, `maxRestarts`, per-process `env`, optional `keepAlive`.
  - `GET /process/<name>` (404 if unknown), `DELETE /process/<name>/kill`, `GET /process/<name>/logs`.
- The process table is in memory and **does not survive a VM restart**. → *Re-register after a redeploy.*
- Logs on disk: `/var/log/sandbox-api/<name>-<id>.stderr.log`.
- `pkill -f` inside `sh -c` kills that `sh` too. → *Kill by PID.*

---

## Filesystem API

- `/filesystem/<path>` resolves against the **process working directory** (e.g. `/blaxel`), not `/`. → *Use `/filesystem%2F<absolute path>`.*
- **5 MB max per upload call.** → *Upload in 4 MB parts, join, then `mv` into place.*
- Uploads are bandwidth-bound at about **3.5 MB/s**, and per-file requests are slow. → *gzip and tar.*
- A download without `Accept: application/octet-stream` returns the file's **metadata as JSON**. A directory always returns a JSON listing. The body can be cut short. → *Send the header; check `Content-Length`.*
- A full disk answers 422 "no space left on device".

---

## Disk, memory, images

**Disk and memory**
- The **root filesystem, `/tmp` included, is in RAM**, with no swap. Disk used is memory used.
- Free-plan cap: 2 cores / 4 GB, about 3 GB disk.
- Memory: any size in MB; CPU follows at **1 core per 2 GB**.
- Seen killed by OOM: Terraform (about 750 MB of providers per `init`), basedpyright at 2.5 to 3.2 GB, tsc at 3.3 GB, in an 8 GB fork.
- → *Share caches (`TF_PLUGIN_CACHE_DIR`), check free space before work, size for dev servers + type checkers.*

**Images**
- Only `blaxel/*` and workspace-built `sandbox/*` images run as they are.
- Any other image must be wrapped: copy `/sandbox-api` from `ghcr.io/blaxel-ai/sandbox:latest` and make it the `ENTRYPOINT`, then `bl push` (about 15 s). Blaxel's "metamorph" import alone runs the image's CMD and sandbox-api never starts.
- Time to ready: `blaxel/base-image` 7.5 s; a baked image about 10 s; installing agents at boot about 70 s. → *Bake.*
- `blaxel/base-image` is Alpine / busybox with **no `curl`**.
- Sandboxes are **x86-64 Linux**. An arm64 binary uploads fine and fails silently. → *Build `linux/amd64`; check the ELF machine.*

---

## Ports, edge, previews

- **Only ports declared at creation** are reachable, at `https://<sandbox-url>/port/<n>/`. Any other port: 502.
- Port names: **15 characters max**.
- The port proxy needs `Authorization: Bearer <token>` on **every** request, `/health` included; otherwise 401. Sandbox-to-sandbox calls need it too.
- Whether the proxy strips the `/port/<n>` prefix is not reliable. → *Route by path segment.*
- **Public preview**: `POST /sandboxes/<n>/previews {metadata:{name}, spec:{port, public:true}}` (409 if it exists). The only way in with no token. Good for webhooks.
- `*.bl.run` sits behind **CloudFront**:
  - No WebSocket over HTTP/2 (so none over HTTP/3), no TLS 0-RTT.
  - Idle connections closed at about **30 s**.
  - The WebSocket upgrade costs about 260 ms edge-to-origin. Region distance dominates latency.
  - A pre-opened TLS connection to the edge neither wakes nor holds the sandbox. → *Keep spares (under 30 s) to shave the handshake.*
  - Throughput through the port proxy: about 42 MB/s.
- The gateway closes idle requests somewhere above 55 s. → *Cap long-polls at 55 s.*
- **Egress IP is shared** with other Blaxel tenants, so per-IP rate limits (ntfy.sh 429s) hit you regardless of your own rate.

---

## Labels, names, env

- **Labels:** set-only, never removed. Values lowercase alphanumerics and dashes, **max 63 chars, no `/`**. Copied into forks.
- **Names:** lowercase letters, digits, dashes, **max 128 chars**, no leading `-`. The name is part of the hostname. → *tod caps at 48.*
- **Env:** values masked as `****` in GET and in listings. Cannot be added to an existing sandbox (only at create or fork). → *Put anything you need to read back in labels.*
- `createdAt` has more than 6 fractional-second digits; Python's `fromisoformat` rejects it. → *Truncate.*
- `spec.network` and `spec.runtime.envs` in a raw listing can hold credentials. → *Redact before logging.*

---

## Schedules

- Per-workspace feature (403 until enabled).
- `POST /v0/sandboxes/<sb>/schedules` with `{type: at|cron|sleep, value, input:{command, name, env, workingDir, keepAlive, timeout}}`. `GET` lists, `DELETE /schedules/<id>` removes, `GET /schedule-executions` lists runs.
- **Blaxel picks the id** (`schedule-0`, `schedule-1`, ...), ignores yours, and **reuses** ids. → *Find schedules by `input.name`.*
- A `sleep` schedule reads back as `at`. Max 100 per sandbox. A one-shot `at` deletes itself after firing.
- Fires **10 to 50 s late** (42 s measured), never early. One in the past fires within a minute.
- Wakes a sleeping sandbox. A sandbox can schedule itself through the proxy.
- `keepAlive` holds only while the command runs, up to `timeout`. The timeout kills the shell but **not a detached child** (`setsid` / `nohup` survive).

---

## Jobs

- A job runtime has no command; the image's entrypoint runs once per task. `bl push` with `type = "job"` files it as `job/<name>`.
- **Unknown fields are silently dropped** (`command`, a `secrets` list, `maxConcurrentTasks`).
- Memory floor 1024 MB.
- A secret is an env entry with `secret: true`; every stored env value reads `****`.
- Trigger: `{"type":"cron","configuration":{"schedule": ..., "tasks":[{}]}}`. Run now: `POST /v0/jobs/<n>/executions {"tasks":[{}]}`.
- The trigger JSON shows `enabled: false`, yet it fires.
- Cron fired about 8 s late; runs took 1.5 to 3 s.
- `PUT` makes a new revision. Delete-then-recreate can race the name's release.
- Logs: `bl logs job`.

---

## Volumes

- Per-workspace feature.
- Size in MB; can grow, **never shrink**. Region must match the sandbox's.
- Attached to **one sandbox at a time**, and only **at creation**. Freed "shortly after" its sandbox is deleted, so an immediate re-create gets 409 "in use". → *Retry for a couple of minutes.*
- Mounted via virtiofs; **hides** whatever the image had at the mount point.
- Survives delete and redeploy.
- **SQLite WAL fails on it** (`disk I/O error` creating `-shm`). → *Keep databases on local disk.*

---

## Agent Drive

- Private preview, **`us-was-1` only**, 403 until enabled for the workspace.
- Mount survives standby. Mounting a missing folder creates it; mounting twice is fine.
- POSIX mount supports appends; the **S3 endpoint has no append**.
- S3: Bearer JWT from `access-token` (**30 min**), no SigV4, supports `Range`. Reads do not wake the sandbox.
- **Drive permission rules are not enforced for S3.**

---

## Auth and the `bl` CLI

- Every call: `Authorization: Bearer <token>` + `X-Blaxel-Workspace`.
- `bl login` tokens are short-lived JWTs (stale after about an hour idle). `bl token` costs about 0.25 s per call. → *Cache until shortly before `exp`; use API keys for anything long-lived.*
- Service-account API keys are long-lived but have **full workspace permissions**, no scoping. → *Keep them where agents can't read them.*
- `bl push` opens an interactive "Deploy this image" picker after a successful push. → *Pass `--yes`.*
- `bl` prints new-version warnings on stderr. → *`--skip-version-warning`.*
- `bl -d <Windows path>` doesn't find `blaxel.toml`. → *Run `bl` with the project as cwd.*
- `bl get sandbox X -o json` may return a list or an object.
- After `bl apply` of a network change, status can read `DEPLOYED` before the redeploy even starts. → *Sleep, then wait.*
- Default region `us-was-1`.
- Fork, schedules, volumes and Agent Drive are each **enabled per workspace**. A dev workspace may lack any of them.

---

## Billing

- About **$0.041 per GB-hour** while awake. Standby is billed for storage only (near zero).
- A wake plus about 15 s awake costs about $0.0007 at 4 GB. **Waking is cheap; staying awake is not.**
- Billing API is **account-scoped** (`GET /accounts/{id}/metrics`, `summary.totalCost`, month-to-date only). Per-workspace filtering needs account admin.
- Metering is hourly and lags a few minutes. → *Use the live `state` for "is it billing now"; sample totals and diff them yourself.*
- The console does not show billing state per sandbox.

---

## Unsettled (conflicting evidence)

Don't rely on either answer.

- **Does a fork keep its source's proxy rules?** Measured yes (2026-09-27); measured no, "network comes back empty" (2026-11-03); observed yes again after Blaxel's 2026-11-11 patch. → *Always set a fork's proxy explicitly.*
- **Proxy rules reaching a fresh fork late.** Before the patch, a proxy PUT right after a fork took tens of seconds to minutes to apply (git: "could not read Username"). It may have been the same redeploy the patch fixed; not re-measured since. → *Probe with `git ls-remote` through the proxy before use.*
- **Are `TERMINATED` sandboxes in the listing?** Code assumes both. → *GET by name to be sure.*
- **The orchestrator's container came back from its base image** once (2026-11-03 10:43 UTC), `/data` and `/opt` gone, cause unknown. → *Keep state on a volume; self-heal on start.*

---

## Looks like Blaxel, but isn't

- **The idle prune.** Sandboxes asleep longer than 1 h are deleted by Cofactr's own "Blaxel Prune" GitHub workflow (every 30 min), not by Blaxel. `keep-when-idle=true` is that workflow's convention: goldens and the orchestrator carry it, **node sandboxes never do**.
- **`HOME=/blaxel`, Node's proxy opt-in, `pkill -f`**: Blaxel sets the first; the others are tool behavior that only shows up because of Blaxel's proxy and process API.

---

## Fixed by Blaxel

Don't work around these on sandboxes made after the fix.

- **Network update wiped files** (fixed 2026-11-11). Updating the network (proxy) of a fork of an updated fork rebooted it from its image and lost every file written since. Label updates and `fork_with_envs` on a golden set it off too. We reported it with [scripts/repro-blaxel-network-update-wipe.sh](../../scripts/repro-blaxel-network-update-wipe.sh). Blaxel shipped a patch, and the repro and a rebuilt golden then kept every file. Sandboxes made before the patch still have the bug.
- **A sandbox held by `keepAlive` listed as `STANDBY`** (2026-09-28). By 2026-10-28 it listed as `RUNNING`.

---

## Sources

Measurements and history behind each item:
[blaxel-remote.md](blaxel-remote.md),
[autonomous-nodes.md](autonomous-nodes.md),
[orchestrator.md](orchestrator.md),
[setup.md](setup.md),
[audit-2026-11/audit-provisioning.md](audit-2026-11/audit-provisioning.md),
[../live-verification.md](../live-verification.md),
[../runner-menu/design.md](../runner-menu/design.md),
[../history/improvement-log.md](../history/improvement-log.md),
and the comments in `crates/tod-sandbox/src/blaxel.rs`, `node.rs`, `golden.rs`, `provision.rs`.
