//! `tod-cli` for agents and terminals inside a dev container.
//!
//! The real `tod-cli` is built for this machine and reads the data root on
//! it, neither of which a container can do. So the container gets a small
//! bash script named `tod-cli` ([`SHIM_SCRIPT`]) that sends its arguments,
//! its `TOD_*` environment, and its stdin over TCP to this relay; the relay
//! runs the real `tod-cli` here and sends back its exit code, stdout, and
//! stderr. Every write therefore takes the same path as an agent on this
//! machine: `tod-cli` → the mutation socket → the app's writer.
//!
//! The relay listens on loopback only; Docker Desktop forwards
//! `host.docker.internal` to it. Each request must carry the relay's token,
//! which only processes tod starts are given. The data root is the app's
//! own whatever the request says (an agent in a Linux shell may pass a
//! Windows path with its backslashes eaten).
//!
//! Wire format, request: `tod-cli-relay 1\n`, `<token>\n`, `<n>\n` then `n`
//! NUL-terminated `KEY=VALUE` entries, `<n>\n` then `n` NUL-terminated
//! arguments, `<len>\n` then `len` bytes of stdin. Reply: `<code> <stdout
//! len> <stderr len>\n`, then stdout, then stderr. [`encode_request`],
//! [`decode_request`], [`encode_reply`], and [`decode_reply`] are that
//! format; the orchestrator's `POST /cli` uses it too.
//!
//! An autonomous node's sandbox runs [`HTTP_SHIM_SCRIPT`] instead: the same
//! request body `curl`ed to the orchestrator through the sandbox's proxy
//! (which adds the Blaxel token), with the user and node in `X-Tod-User` /
//! `X-Tod-Node`. Design: `doc/cloud-sandboxes/autonomous-nodes.md`.

use anyhow::{Context, Result, bail};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Where the shim is written in the container.
pub const SHIM_DIR: &str = "/tmp/tod-cli-relay";
pub const PORT_ENV: &str = "TOD_CLI_RELAY_PORT";
pub const TOKEN_ENV: &str = "TOD_CLI_RELAY_TOKEN";
/// Where the shim finds the relay (`host.docker.internal` when unset).
pub const HOST_ENV: &str = "TOD_CLI_RELAY_HOST";

/// [`SHIM_SCRIPT`] after its header: also the body of [`HTTP_SHIM_SCRIPT`]'s
/// `relay_to_tod`, which sends `pr` and `secrets` the same way when tod
/// started the agent with a tunnel to this machine.
macro_rules! relay_to_tod_body {
    () => {
        r#"host="${TOD_CLI_RELAY_HOST:-host.docker.internal}"
port="${TOD_CLI_RELAY_PORT:-}"
token="${TOD_CLI_RELAY_TOKEN:-}"
if [ -z "$port" ] || [ -z "$token" ]; then
  echo "tod-cli: this shell was not started by tod (TOD_CLI_RELAY_PORT is not set)" >&2
  exit 70
fi
tmp="$(mktemp -d)" || exit 70
trap 'rm -rf "$tmp"' EXIT
if ! { exec 3<>"/dev/tcp/$host/$port"; } 2>"$tmp/connect-error"; then
  if LC_ALL=C grep -Eq 'Operation not permitted|Permission denied' "$tmp/connect-error"; then
    echo 'tod-cli: the shell denied the TOD relay socket. Request approval to retry this exact tod-cli command by itself.' >&2
  else
    echo "tod-cli: cannot reach tod at $host:$port; is the app still running?" >&2
  fi
  cat "$tmp/connect-error" >&2
  exit 70
fi
# A far end that closes at once (a sandbox's tunnel with nobody on this
# machine's side) must reach the error below, not kill this with SIGPIPE.
trap '' PIPE
: > "$tmp/in"
# stdin goes along only to a command that reads it (a `-` value, or
# `questions add`, or `batch run`): an agent's stdin may be a pipe that never
# closes. `batch run --file PATH` names a file in THIS environment, which the
# machine running tod cannot read: it is sent as the script on stdin instead.
reads_stdin=; questions=; add=; batch=; run=; file=; take_file=; bargs=()
for arg in "$@"; do
  if [ -n "$take_file" ]; then file="$arg"; take_file=; continue; fi
  case "$arg" in
    -) reads_stdin=1 ;;
    questions) questions=1 ;;
    add) add=1 ;;
    batch) batch=1 ;;
    run) [ -n "$batch" ] && run=1 ;;
    --file) if [ -n "$run" ]; then take_file=1; continue; fi ;;
    --file=*) if [ -n "$run" ]; then file="${arg#--file=}"; continue; fi ;;
  esac
  bargs+=("$arg")
done
if [ -n "$questions" ] && [ -n "$add" ]; then reads_stdin=1; fi
if [ -n "$batch" ] && [ -n "$run" ]; then
  if [ -n "$file" ]; then
    if ! cat -- "$file" > "$tmp/in"; then
      echo "tod-cli: batch run: cannot read the script file $file" >&2
      exit 70
    fi
  else
    reads_stdin=1
  fi
  set -- "${bargs[@]}"
fi
if [ -n "$reads_stdin" ]; then cat > "$tmp/in"; fi
# `secrets run` starts its command in this container, here and with this PATH.
export TOD_SHIM_CWD="$PWD" TOD_SHIM_PATH="$PATH"
names=()
for name in $(compgen -e); do
  case "$name" in
    TOD_CLI_RELAY_*) ;;
    TOD_*) names+=("$name") ;;
  esac
done
{
  printf 'tod-cli-relay 1\n%s\n%d\n' "$token" "${#names[@]}"
  for name in "${names[@]}"; do printf '%s=%s\0' "$name" "${!name}"; done
  printf '%d\n' "$#"
  for arg in "$@"; do printf '%s\0' "$arg"; done
  printf '%d\n' "$(wc -c < "$tmp/in")"
  cat "$tmp/in"
} >&3 2>/dev/null
if ! read -r code out_len _ <&3; then
  echo "tod-cli: no reply from tod at $host:$port: the connection back to the machine running tod is closed (in a cloud sandbox it is open only while tod runs a turn or a terminal there)" >&2
  exit 70
fi
cat <&3 > "$tmp/out"
head -c "$out_len" "$tmp/out"
tail -c +"$((out_len + 1))" "$tmp/out" >&2
exit "$code"
"#
    };
}

/// The `tod-cli` a dev container runs.
pub const SHIM_SCRIPT: &str = concat!(
    "#!/usr/bin/env bash\n",
    "# tod-cli, relayed: runs the real tod-cli on the machine running tod, which\n",
    "# holds the data. Written into this container by tod; edits are overwritten.\n",
    relay_to_tod_body!()
);

/// The orchestrator's `/cli` URL, for [`HTTP_SHIM_SCRIPT`] (e.g.
/// `https://<orchestrator>.bl.run/port/8090/cli`).
pub const ORCHESTRATOR_CLI_URL_ENV: &str = "TOD_ORCHESTRATOR_CLI_URL";
/// The user whose database the orchestrator uses (`X-Tod-User`).
pub const USER_ENV: &str = "TOD_USER";
/// What `secrets run` says in a cloud sandbox, where it cannot run.
pub const SANDBOX_SECRETS_RUN_REFUSAL: &str = "tod-cli: `secrets run` is not used in a cloud sandbox. A credential with hosts is applied automatically by the sandbox's proxy to requests to those hosts: call the API directly (curl, your client library) with no key, and never add the credential's value yourself. If a credential you need is missing, ask the user for it with `tod-cli environment request`.\n";

/// The node the sandbox works on (`X-Tod-Node`).
pub const NODE_ENV: &str = "TOD_NODE";
pub const USER_HEADER: &str = "X-Tod-User";
pub const NODE_HEADER: &str = "X-Tod-Node";

/// Where [`HTTP_SHIM_SCRIPT`] finds the real `tod-cli` in a node's sandbox
/// (`tod_sandbox::node::LOCAL_CLI_PATH`); overridden by `TOD_LOCAL_CLI`.
pub const LOCAL_CLI_DEFAULT: &str = tod_sandbox::node::LOCAL_CLI_PATH;
/// The supervisor's copy of the database in a node's sandbox is
/// `<this>/<node>` (`tod-supervisor`'s default `--state-dir`); overridden
/// by `TOD_LOCAL_DATA_ROOT`.
pub const SUPERVISOR_STATE_ROOT: &str = tod_sandbox::node::SUPERVISOR_STATE_ROOT;
/// The nouns [`HTTP_SHIM_SCRIPT`] runs in the sandbox, not on the
/// orchestrator.
pub const LOCAL_NOUNS: &[&str] = &["pr", "secrets", "db", "access"];

/// The `tod-cli` an autonomous node's sandbox runs: [`SHIM_SCRIPT`]'s request
/// body (with an empty token) sent with `curl` to the orchestrator, retried
/// with backoff on connection errors and 5xx/407/429 answers (the proxy
/// answers 407 for a moment after the sandbox is created).
///
/// Except [`LOCAL_NOUNS`]: GitHub is reached through the sandbox's proxy,
/// which injects the user's token (the orchestrator has none), and `secrets
/// run` must start its command where the agent is. Those run the real
/// `tod-cli` installed beside the shim ([`LOCAL_CLI_DEFAULT`]) against the
/// supervisor's copy of the database (under [`SUPERVISOR_STATE_ROOT`]),
/// whatever `--data-root` says; the supervisor pushes what they write to
/// the orchestrator after each step, as it does its own writes. An agent tod
/// started from the user's machine instead sends `pr` and `secrets` through
/// its tunnel there (`TOD_CLI_RELAY_*`, as [`SHIM_SCRIPT`] does): no
/// supervisor runs for it, so there is no copy. `db` and `access` read no database, so
/// it runs with no data root and needs no copy.
pub const HTTP_SHIM_SCRIPT: &str = concat!(
    r#"#!/usr/bin/env bash
# tod-cli, relayed over HTTP to the tod orchestrator, which runs the real
# tod-cli against this user's database. Written by tod; edits are overwritten.
relay_to_tod() {
"#,
    relay_to_tod_body!(),
    r#"}
url="${TOD_ORCHESTRATOR_CLI_URL:-}"
user="${TOD_USER:-}"
node="${TOD_NODE:-}"
if [ -z "$url" ] || [ -z "$user" ] || [ -z "$node" ]; then
  echo "tod-cli: TOD_ORCHESTRATOR_CLI_URL, TOD_USER, and TOD_NODE must be set" >&2
  exit 70
fi
# `pr` and `secrets` run here instead: GitHub is reached through this
# sandbox's proxy, which adds the user's token (the orchestrator has none),
# and `secrets run` starts its command here. They run the real tod-cli
# against the supervisor's copy of the database, which sends what they
# write on to the orchestrator.
local_cli="${TOD_LOCAL_CLI:-/opt/tod/tod-cli-local}"
local_root="${TOD_LOCAL_DATA_ROOT:-/var/lib/tod-supervisor/$node}"
noun=; skip=
for arg in "$@"; do
  if [ -n "$skip" ]; then skip=; continue; fi
  case "$arg" in
    --data-root) skip=1 ;;
    --data-root=*|--json) ;;
    *) noun="$arg"; break ;;
  esac
done
case "$noun" in
  db|access)
    # db and access read no database (the user's machine answers it through the
    # orchestrator's broker), so it needs no copy: a node an interactive
    # conversation drives has no supervisor and so none.
    if [ ! -x "$local_cli" ]; then
      echo "tod-cli: $noun runs in this sandbox, but $local_cli is not installed (run the node in the cloud again)" >&2
      exit 70
    fi
    args=(); skip=; rest=
    for arg in "$@"; do
      if [ -n "$rest" ]; then args+=("$arg"); continue; fi
      if [ -n "$skip" ]; then skip=; continue; fi
      case "$arg" in
        --) rest=1; args+=("$arg") ;;
        --data-root) skip=1 ;;
        --data-root=*) ;;
        *) args+=("$arg") ;;
      esac
    done
    exec "$local_cli" "${args[@]}"
    ;;
  pr|secrets)
    # An agent tod started from the user's machine (a conversation, a
    # terminal) has a tunnel back to it, where tod runs the real tod-cli with
    # the user's data and GitHub token; no supervisor runs there, so there is
    # no copy. The supervisor's own agents have no tunnel.
    if [ -n "${TOD_CLI_RELAY_PORT:-}" ] && [ -n "${TOD_CLI_RELAY_TOKEN:-}" ]; then
      relay_to_tod "$@"
    fi
    if [ ! -x "$local_cli" ]; then
      echo "tod-cli: $noun runs in this sandbox, but $local_cli is not installed (run the node in the cloud again)" >&2
      exit 70
    fi
    if [ ! -f "$local_root/tod.db" ]; then
      echo "tod-cli: $noun uses the node's copy of the database ($local_root), which the supervisor has not made yet" >&2
      exit 70
    fi
    args=(); skip=; rest=
    for arg in "$@"; do
      if [ -n "$rest" ]; then args+=("$arg"); continue; fi
      if [ -n "$skip" ]; then skip=; continue; fi
      case "$arg" in
        --) rest=1; args+=("$arg") ;;
        --data-root) skip=1 ;;
        --data-root=*) ;;
        *) args+=("$arg") ;;
      esac
    done
    exec "$local_cli" --data-root "$local_root" "${args[@]}"
    ;;
esac
tmp="$(mktemp -d)" || exit 70
trap 'rm -rf "$tmp"' EXIT
: > "$tmp/in"
reads_stdin=; questions=; add=; batch=; run=; file=; take_file=; bargs=()
for arg in "$@"; do
  if [ -n "$take_file" ]; then file="$arg"; take_file=; continue; fi
  case "$arg" in
    -) reads_stdin=1 ;;
    questions) questions=1 ;;
    add) add=1 ;;
    batch) batch=1 ;;
    run) [ -n "$batch" ] && run=1 ;;
    --file) if [ -n "$run" ]; then take_file=1; continue; fi ;;
    --file=*) if [ -n "$run" ]; then file="${arg#--file=}"; continue; fi ;;
  esac
  bargs+=("$arg")
done
if [ -n "$questions" ] && [ -n "$add" ]; then reads_stdin=1; fi
if [ -n "$batch" ] && [ -n "$run" ]; then
  if [ -n "$file" ]; then
    if ! cat -- "$file" > "$tmp/in"; then
      echo "tod-cli: batch run: cannot read the script file $file" >&2
      exit 70
    fi
  else
    reads_stdin=1
  fi
  set -- "${bargs[@]}"
fi
if [ -n "$reads_stdin" ]; then cat > "$tmp/in"; fi
names=()
for name in $(compgen -e); do
  case "$name" in
    TOD_CLI_RELAY_*|TOD_ORCHESTRATOR_*) ;;
    TOD_*) names+=("$name") ;;
  esac
done
{
  printf 'tod-cli-relay 1\n\n%d\n' "${#names[@]}"
  for name in "${names[@]}"; do printf '%s=%s\0' "$name" "${!name}"; done
  printf '%d\n' "$#"
  for arg in "$@"; do printf '%s\0' "$arg"; done
  printf '%d\n' "$(wc -c < "$tmp/in")"
  cat "$tmp/in"
} > "$tmp/req"
status=000
delay=1
for attempt in 1 2 3 4 5 6; do
  status="$(curl -sS -o "$tmp/reply" -w '%{http_code}' --max-time 300 \
    -X POST -H 'Content-Type: application/octet-stream' \
    -H "X-Tod-User: $user" -H "X-Tod-Node: $node" \
    --data-binary @"$tmp/req" "$url" 2>"$tmp/curl-err")" || status=000
  case "$status" in
    000|407|429|5??) [ "$attempt" -lt 6 ] && sleep "$delay"; delay=$((delay * 2)) ;;
    *) break ;;
  esac
done
if [ "$status" != 200 ]; then
  echo "tod-cli: the orchestrator did not answer (HTTP $status): $(cat "$tmp/curl-err" 2>/dev/null; head -c 400 "$tmp/reply" 2>/dev/null)" >&2
  exit 70
fi
if ! read -r code out_len _ < "$tmp/reply"; then
  echo "tod-cli: empty reply from the orchestrator" >&2
  exit 70
fi
header_len=$(head -n 1 "$tmp/reply" | wc -c)
tail -c +"$((header_len + 1))" "$tmp/reply" > "$tmp/body"
head -c "$out_len" "$tmp/body"
tail -c +"$((out_len + 1))" "$tmp/body" >&2
exit "$code"
"#
);

const MAX_ITEMS: usize = 4096;
const MAX_STDIN: usize = 16 * 1024 * 1024;

/// A running relay: what a container process needs to reach it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayEndpoint {
    pub port: u16,
    pub token: String,
}

impl RelayEndpoint {
    /// The environment a container process reaches the relay with.
    pub fn env(&self) -> Vec<(String, String)> {
        vec![
            (PORT_ENV.to_string(), self.port.to_string()),
            (TOKEN_ENV.to_string(), self.token.clone()),
        ]
    }
}

static PINNED_CLI: OnceLock<PathBuf> = OnceLock::new();

/// Makes [`tod_cli_path`] answer `cli` for the rest of this process. The
/// daemon pins its own copy of the `tod-cli` of its build at start
/// (`tod_agentd::pinned_cli`), and the app pins that same copy
/// (`tod_agentd_client::client::pin_daemons_cli`): a rebuild replaces the installed one while the
/// daemon still runs, and the store refuses a `tod-cli` of another build.
pub fn pin_tod_cli(cli: PathBuf) {
    let _ = PINNED_CLI.set(cli);
}

/// The `tod-cli` this process's agents run: the pinned one ([`pin_tod_cli`]),
/// else the one installed next to this executable.
pub fn tod_cli_path() -> PathBuf {
    if let Some(cli) = PINNED_CLI.get() {
        return cli.clone();
    }
    installed_tod_cli()
}

/// The `tod-cli` installed next to this executable, which a rebuild replaces.
pub fn installed_tod_cli() -> PathBuf {
    let name = if cfg!(windows) { "tod-cli.exe" } else { "tod-cli" };
    crate::install::program_dir()
        .map(|dir| dir.join(name))
        .unwrap_or_else(|| PathBuf::from(name))
}

static RELAY: OnceLock<Mutex<Option<RelayEndpoint>>> = OnceLock::new();

/// The process's relay, started on first use for `data_root` (one app, one
/// data root).
pub fn ensure_started(data_root: &Path) -> Result<RelayEndpoint> {
    let slot = RELAY.get_or_init(|| Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(endpoint) = guard.as_ref() {
        return Ok(endpoint.clone());
    }
    let endpoint = start_with(data_root.to_path_buf(), tod_cli_path)?;
    *guard = Some(endpoint.clone());
    Ok(endpoint)
}

/// Start a relay running `cli` against `data_root`. Lives for the process.
pub fn start(data_root: PathBuf, cli: PathBuf) -> Result<RelayEndpoint> {
    start_with(data_root, move || cli.clone())
}

/// [`start`], asking for the `tod-cli` at each call: the app may pin its one
/// after the relay started.
fn start_with(data_root: PathBuf, cli: impl Fn() -> PathBuf + Send + 'static) -> Result<RelayEndpoint> {
    let listener = TcpListener::bind("127.0.0.1:0").context("bind the tod-cli relay")?;
    let port = listener.local_addr()?.port();
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let endpoint = RelayEndpoint {
        port,
        token: token.clone(),
    };
    std::thread::Builder::new()
        .name("tod-cli-relay".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let (data_root, cli, token) = (data_root.clone(), cli(), token.clone());
                let _ = std::thread::Builder::new()
                    .name("tod-cli-relay-client".into())
                    .spawn(move || {
                        if let Err(err) = serve(stream, &data_root, &cli, &token) {
                            tracing::warn!("tod-cli relay: {err:#}");
                        }
                    });
            }
        })
        .context("spawn the tod-cli relay")?;
    tracing::info!(port, "tod-cli relay listening for dev containers");
    Ok(endpoint)
}

/// One `tod-cli` invocation as carried by the relay's wire format (see the
/// module docs). The orchestrator's `POST /cli` takes the same body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelayRequest {
    /// `TOD_*` variables only (never `TOD_CLI_RELAY_*`) after decoding.
    pub env: Vec<(String, String)>,
    pub args: Vec<String>,
    pub stdin: Vec<u8>,
}

/// What `tod-cli` did: the reply half of the wire format.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RelayReply {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Encodes a request the way the shims send it. `token` is the relay's
/// token; the HTTP shim sends an empty one (the orchestrator is reached only
/// through the workspace's proxy, and names user and node in headers).
pub fn encode_request(token: &str, request: &RelayRequest) -> Vec<u8> {
    let mut out = format!("tod-cli-relay 1\n{token}\n{}\n", request.env.len()).into_bytes();
    for (key, value) in &request.env {
        out.extend_from_slice(format!("{key}={value}").as_bytes());
        out.push(0);
    }
    out.extend_from_slice(format!("{}\n", request.args.len()).as_bytes());
    for arg in &request.args {
        out.extend_from_slice(arg.as_bytes());
        out.push(0);
    }
    out.extend_from_slice(format!("{}\n", request.stdin.len()).as_bytes());
    out.extend_from_slice(&request.stdin);
    out
}

/// Decodes a request. With `expected_token`, a request carrying any other
/// token is refused (compared in constant time); `None` skips the check (the
/// orchestrator, which has no token). Non-`TOD_*` and `TOD_CLI_RELAY_*`
/// variables are dropped.
pub fn decode_request(reader: &mut impl BufRead, expected_token: Option<&str>) -> Result<RelayRequest> {
    decode_request_with(reader, |given| match expected_token {
        Some(token) => constant_time_eq(given.as_bytes(), token.as_bytes()),
        None => true,
    })
}

/// [`decode_request`] with the token judged by `accept`.
fn decode_request_with(reader: &mut impl BufRead, accept: impl FnOnce(&str) -> bool) -> Result<RelayRequest> {
    if read_line(reader)? != "tod-cli-relay 1" {
        bail!("not a tod-cli relay request");
    }
    let given = read_line(reader)?;
    if !accept(&given) {
        bail!("tod-cli relay request with a wrong token");
    }
    let mut env = Vec::new();
    for entry in read_items(reader)? {
        let Some((key, value)) = entry.split_once('=') else {
            continue;
        };
        // Only tod's own variables, and never the relay's.
        if key.starts_with("TOD_") && !key.starts_with("TOD_CLI_RELAY_") {
            env.push((key.to_string(), value.to_string()));
        }
    }
    let args = read_items(reader)?;
    let len: usize = read_line(reader)?.trim().parse().context("stdin length")?;
    if len > MAX_STDIN {
        bail!("tod-cli relay stdin too large ({len} bytes)");
    }
    let mut stdin = vec![0; len];
    reader.read_exact(&mut stdin)?;
    Ok(RelayRequest { env, args, stdin })
}

/// Encodes a reply: `<code> <stdout len> <stderr len>\n`, stdout, stderr.
pub fn encode_reply(reply: &RelayReply) -> Vec<u8> {
    let mut out = format!("{} {} {}\n", reply.code, reply.stdout.len(), reply.stderr.len()).into_bytes();
    out.extend_from_slice(&reply.stdout);
    out.extend_from_slice(&reply.stderr);
    out
}

/// Decodes a reply written by [`encode_reply`].
pub fn decode_reply(bytes: &[u8]) -> Result<RelayReply> {
    let newline = bytes.iter().position(|&b| b == b'\n').context("tod-cli reply has no header")?;
    let header = std::str::from_utf8(&bytes[..newline]).context("tod-cli reply header")?;
    let mut parts = header.split_whitespace();
    let mut next = |what: &str| -> Result<&str> { parts.next().with_context(|| format!("tod-cli reply: no {what}")) };
    let code: i32 = next("exit code")?.parse().context("tod-cli reply exit code")?;
    let out_len: usize = next("stdout length")?.parse().context("tod-cli reply stdout length")?;
    let err_len: usize = next("stderr length")?.parse().context("tod-cli reply stderr length")?;
    let body = &bytes[newline + 1..];
    if body.len() != out_len + err_len {
        bail!("tod-cli reply body is {} bytes, header says {}", body.len(), out_len + err_len);
    }
    Ok(RelayReply { code, stdout: body[..out_len].to_vec(), stderr: body[out_len..].to_vec() })
}

/// Whether the relay hands `key`, from an agent's environment, to the real
/// `tod-cli` it runs here. Not where a command runs (the relay's own), and
/// not [`crate::github::GITHUB_AUTH_ENV`]: it says a sandbox's proxy adds the
/// GitHub token, which is no proxy of this machine's, so `tod-cli` here would
/// send GitHub no credentials at all instead of using the token tod holds.
fn keep_for_host_cli(key: &str) -> bool {
    !key.starts_with("TOD_SECRETS_EXEC_") && key != crate::github::GITHUB_AUTH_ENV
}

fn serve(stream: TcpStream, data_root: &Path, cli: &Path, token: &str) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut target: Option<String> = None;
    let request = decode_request_with(&mut reader, |given| {
        if constant_time_eq(given.as_bytes(), token.as_bytes()) {
            return true;
        }
        match container_for_token(given) {
            Some(container) => {
                target = Some(container);
                true
            }
            None => false,
        }
    })?;
    let mut request = request;
    let mut env_for_cli = std::mem::take(&mut request.env);
    let lookup = |key: &str| env_for_cli.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let (shim_cwd, shim_path) = (lookup(SHIM_CWD_ENV), lookup(SHIM_PATH_ENV));
    // The agent never picks where a command runs: these come from the relay.
    env_for_cli.retain(|(key, _)| keep_for_host_cli(key));
    if is_secrets_run(&request.args) {
        match &target {
            Some(container) => {
                env_for_cli.push((EXEC_CONTAINER_ENV.to_string(), container.clone()));
                env_for_cli.push((EXEC_CWD_ENV.to_string(), shim_cwd.unwrap_or_else(|| "/".into())));
                if let Some(path) = shim_path {
                    env_for_cli.push((EXEC_PATH_ENV.to_string(), path));
                }
            }
            None => {
                // A sandbox's tunnel shares the app's token and names no
                // container: running the command here would be on the host.
                let stderr = SANDBOX_SECRETS_RUN_REFUSAL.as_bytes();
                let mut stream = stream;
                stream.write_all(format!("70 0 {}\n", stderr.len()).as_bytes())?;
                stream.write_all(stderr)?;
                stream.flush()?;
                return Ok(());
            }
        }
    }
    let mut command = Command::new(cli);
    command
        .args(with_data_root(request.args, data_root))
        .envs(env_for_cli)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let (code, stdout, stderr) = match command.spawn() {
        Ok(mut child) => {
            let mut stdin = child.stdin.take().context("tod-cli stdin")?;
            let input = request.stdin;
            let writer = std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
            let out = child.wait_with_output()?;
            let _ = writer.join();
            (out.status.code().unwrap_or(1), out.stdout, out.stderr)
        }
        Err(err) => (
            70,
            Vec::new(),
            format!("tod-cli: cannot run {} on the host: {err}\n", cli.display()).into_bytes(),
        ),
    };
    let mut stream = stream;
    stream.write_all(format!("{code} {} {}\n", stdout.len(), stderr.len()).as_bytes())?;
    stream.write_all(&stdout)?;
    stream.write_all(&stderr)?;
    stream.flush()?;
    Ok(())
}

/// Whether `args` (as the shim got them) are `secrets run`.
fn is_secrets_run(args: &[String]) -> bool {
    let mut words = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-root" => {
                iter.next();
            }
            "--json" => {}
            a if a.starts_with("--data-root=") => {}
            _ => words.push(arg.as_str()),
        }
        if words.len() == 2 {
            break;
        }
    }
    words == ["secrets", "run"]
}

/// The shim's working directory and `PATH`, which `secrets run` uses to
/// start its command the way the agent was started.
pub const SHIM_CWD_ENV: &str = "TOD_SHIM_CWD";
pub const SHIM_PATH_ENV: &str = "TOD_SHIM_PATH";
/// Set by the relay (never by a request) on the host `tod-cli` running
/// `secrets run` for a container: run the command in this container.
pub const EXEC_CONTAINER_ENV: &str = "TOD_SECRETS_EXEC_CONTAINER";
pub const EXEC_CWD_ENV: &str = "TOD_SECRETS_EXEC_CWD";
pub const EXEC_PATH_ENV: &str = "TOD_SECRETS_EXEC_PATH";

type Targets = std::collections::HashMap<String, String>;

fn targets() -> &'static Mutex<Targets> {
    static TARGETS: OnceLock<Mutex<Targets>> = OnceLock::new();
    TARGETS.get_or_init(Default::default)
}

fn container_for_token(token: &str) -> Option<String> {
    let map = targets().lock().unwrap_or_else(|e| e.into_inner());
    // Constant time over every registered token.
    let mut found = None;
    for (known, container) in map.iter() {
        if constant_time_eq(known.as_bytes(), token.as_bytes()) {
            found = Some(container.clone());
        }
    }
    found
}

/// A relay endpoint for processes in `container`: the app's relay, with a
/// token of its own that says which container it serves, so `secrets run`
/// can start its command there (and nowhere else).
pub fn endpoint_for_container(data_root: &Path, container: &str) -> Result<RelayEndpoint> {
    let shared = ensure_started(data_root)?;
    let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    targets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(token.clone(), container.to_string());
    Ok(RelayEndpoint { port: shared.port, token })
}

/// `docker exec` arguments (after `exec`) for `secrets run` in a container:
/// values are passed by name (`-e VAR`) and must be set on the `docker`
/// process, so they never appear on a command line. `path` is not secret.
pub fn secrets_exec_args(
    container_id: &str,
    user: Option<&str>,
    cwd: &str,
    path: Option<&str>,
    vars: &[String],
    command: &[String],
) -> Vec<String> {
    let mut args = vec!["exec".to_string(), "-i".to_string()];
    if let Some(user) = user {
        args.extend(["-u".to_string(), user.to_string()]);
    }
    args.extend(["-w".to_string(), cwd.to_string()]);
    if let Some(path) = path {
        args.extend(["-e".to_string(), format!("PATH={path}")]);
    }
    for var in vars {
        args.extend(["-e".to_string(), var.clone()]);
    }
    args.push(container_id.to_string());
    args.extend(command.iter().cloned());
    args
}

/// The `docker exec` that runs `command` in the container the relay named
/// (see [`EXEC_CONTAINER_ENV`]) as the user and in the directory the agent
/// has, or `None` when this `tod-cli` was not started for a container. The
/// caller sets the secret values as this command's environment.
pub fn secrets_exec_command(vars: &[String], command: &[String]) -> Option<Result<Command>> {
    let container = std::env::var(EXEC_CONTAINER_ENV).ok().filter(|c| !c.is_empty())?;
    Some((|| {
        let exec = tod_agent::devcontainer::ContainerExec::connect(&container)?;
        let cwd = std::env::var(EXEC_CWD_ENV).unwrap_or_else(|_| "/".into());
        let path = std::env::var(EXEC_PATH_ENV).ok();
        let mut docker = Command::new(tod_agent::devcontainer::docker_bin());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            docker.creation_flags(0x0800_0000);
        }
        docker.args(secrets_exec_args(&exec.id, exec.user.as_deref(), &cwd, path.as_deref(), vars, command));
        Ok(docker)
    })())
}

#[cfg(test)]
fn read_request(reader: &mut impl BufRead, token: &str) -> Result<RelayRequest> {
    decode_request(reader, Some(token))
}

fn read_line(reader: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// A count line, then that many NUL-terminated items.
fn read_items(reader: &mut impl BufRead) -> Result<Vec<String>> {
    let count: usize = read_line(reader)?.trim().parse().context("item count")?;
    if count > MAX_ITEMS {
        bail!("tod-cli relay request with {count} items");
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        let mut item = Vec::new();
        reader.read_until(0, &mut item)?;
        if item.pop() != Some(0) {
            bail!("truncated tod-cli relay request");
        }
        items.push(String::from_utf8(item).context("tod-cli relay item is not UTF-8")?);
    }
    Ok(items)
}

/// `args` with this app's data root, replacing any the caller gave.
fn with_data_root(args: Vec<String>, data_root: &Path) -> Vec<String> {
    let root = data_root.to_string_lossy().into_owned();
    let mut out = vec!["--data-root".to_string(), root];
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            out.push(arg);
            out.extend(args.by_ref());
            break;
        }
        if arg == "--data-root" {
            args.next();
            continue;
        }
        out.push(arg);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn request(token: &str, env: &[&str], args: &[&str], stdin: &str) -> Vec<u8> {
        let mut out = format!("tod-cli-relay 1\n{token}\n{}\n", env.len()).into_bytes();
        for entry in env {
            out.extend_from_slice(entry.as_bytes());
            out.push(0);
        }
        out.extend_from_slice(format!("{}\n", args.len()).as_bytes());
        for arg in args {
            out.extend_from_slice(arg.as_bytes());
            out.push(0);
        }
        out.extend_from_slice(format!("{}\n", stdin.len()).as_bytes());
        out.extend_from_slice(stdin.as_bytes());
        out
    }

    #[test]
    fn requests_carry_tod_variables_arguments_and_stdin() {
        let raw = request(
            "t0k",
            &[
                "TOD_INTERVIEW_ACTOR=conversation:1",
                "TOD_CLI_RELAY_TOKEN=t0k",
                "HOME=/root",
                "TOD_NOTE=a=b\nc",
            ],
            &["node", "", "multi\nline", "-"],
            "body\n",
        );
        let parsed = read_request(&mut Cursor::new(raw), "t0k").unwrap();
        assert_eq!(
            parsed.env,
            [
                ("TOD_INTERVIEW_ACTOR".to_string(), "conversation:1".to_string()),
                ("TOD_NOTE".to_string(), "a=b\nc".to_string()),
            ]
        );
        assert_eq!(parsed.args, ["node", "", "multi\nline", "-"]);
        assert_eq!(parsed.stdin, b"body\n");
    }

    #[test]
    fn frames_round_trip() {
        let request = RelayRequest {
            env: vec![("TOD_NODE".into(), "n1".into()), ("TOD_X".into(), "a=b\nc".into())],
            args: vec!["plan".into(), "".into(), "multi\nline".into()],
            stdin: b"body\0bytes".to_vec(),
        };
        let raw = encode_request("", &request);
        assert_eq!(decode_request(&mut Cursor::new(&raw), None).unwrap(), request);
        assert_eq!(decode_request(&mut Cursor::new(&raw), Some("")).unwrap(), request);
        assert!(decode_request(&mut Cursor::new(&raw), Some("t")).is_err());

        let reply = RelayReply { code: 3, stdout: b"out\n2".to_vec(), stderr: b"err".to_vec() };
        assert_eq!(decode_reply(&encode_reply(&reply)).unwrap(), reply);
        assert!(decode_reply(b"0 5 0\nabc").is_err());
        assert!(decode_reply(b"").is_err());
    }

    #[test]
    fn the_http_shim_posts_the_same_body_with_user_and_node() {
        let s = HTTP_SHIM_SCRIPT;
        assert!(s.contains(r"printf 'tod-cli-relay 1\n\n%d\n'"));
        assert!(s.contains(&format!("{USER_HEADER}: $user")));
        assert!(s.contains(&format!("{NODE_HEADER}: $node")));
        for var in [ORCHESTRATOR_CLI_URL_ENV, USER_ENV, NODE_ENV] {
            assert!(s.contains(&format!("${{{var}:-}}")), "{var}");
        }
        assert!(s.contains("--data-binary"));
        assert!(s.contains("delay=$((delay * 2))"));
    }

    #[test]
    fn the_http_shim_names_the_local_cli_and_copy() {
        let s = HTTP_SHIM_SCRIPT;
        assert!(s.contains(&format!("${{TOD_LOCAL_CLI:-{LOCAL_CLI_DEFAULT}}}")));
        assert!(s.contains(&format!("${{TOD_LOCAL_DATA_ROOT:-{SUPERVISOR_STATE_ROOT}/$node}}")));
        assert!(s.contains("  db|access)\n"));
        let copied: Vec<_> = LOCAL_NOUNS.iter().filter(|n| !matches!(**n, "db" | "access")).copied().collect();
        assert!(s.contains(&format!("  {})", copied.join("|"))));
    }

    /// Runs the HTTP shim with bash: `pr` and `secrets` go to the local
    /// `tod-cli` with the local copy as their data root, everything else to
    /// `curl` (a fake one on `PATH`). Unix only: on Windows `bash` may be WSL's.
    #[cfg(unix)]
    #[test]
    fn the_http_shim_runs_pr_and_secrets_here() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-http-shim-{}", uuid::Uuid::new_v4()));
        let bin = dir.join("bin");
        let root = dir.join("copy");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("tod.db"), b"").unwrap();
        let write_exe = |path: &Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let shim = dir.join("tod-cli");
        write_exe(&shim, HTTP_SHIM_SCRIPT);
        let local = dir.join("tod-cli-local");
        write_exe(&local, "#!/usr/bin/env bash\nprintf 'local:%s\\n' \"$@\"\n");
        let marker = dir.join("curl-called");
        write_exe(
            &bin.join("curl"),
            &format!("#!/usr/bin/env bash\ntouch '{}'\nprintf 404\n", marker.display()),
        );
        let run = |args: &[&str]| {
            let _ = std::fs::remove_file(&marker);
            let out = Command::new("bash")
                .arg(&shim)
                .args(args)
                .env("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()))
                .env(ORCHESTRATOR_CLI_URL_ENV, "http://127.0.0.1:9/cli")
                .env(USER_ENV, "u")
                .env(NODE_ENV, "n")
                .env("TOD_LOCAL_CLI", &local)
                .env("TOD_LOCAL_DATA_ROOT", &root)
                .output()
                .unwrap();
            (String::from_utf8_lossy(&out.stdout).to_string(), marker.exists())
        };
        let (out, remote) = run(&["--data-root", "/elsewhere", "pr", "status", "--node", "x"]);
        assert!(!remote);
        let root_s = root.display().to_string();
        let expected: Vec<String> = ["--data-root", root_s.as_str(), "pr", "status", "--node", "x"]
            .iter()
            .map(|a| format!("local:{a}"))
            .collect();
        assert_eq!(out.lines().collect::<Vec<_>>(), expected);

        // Everything after `--` is the command's own, `--data-root` included.
        let (out, _) = run(&["secrets", "run", "--env", "GH_TOKEN=github_token", "--", "x", "--data-root", "y"]);
        assert!(out.ends_with("local:--\nlocal:x\nlocal:--data-root\nlocal:y\n"), "{out}");

        // `db` reads no database: no data root, and no copy needed.
        std::fs::remove_file(root.join("tod.db")).unwrap();
        let (out, remote) = run(&["--data-root", "/elsewhere", "db", "psql", "prod", "--", "-c", "select 1"]);
        assert!(!remote);
        assert_eq!(out, "local:db\nlocal:psql\nlocal:prod\nlocal:--\nlocal:-c\nlocal:select 1\n");
        // `access` the same: the user's machine makes the call.
        let (out, remote) = run(&["--data-root", "/elsewhere", "access", "call", "redis-prod", "get", "key=claim:1"]);
        assert!(!remote);
        assert_eq!(out, "local:access\nlocal:call\nlocal:redis-prod\nlocal:get\nlocal:key=claim:1\n");
        let (out, _) = run(&["pr", "status"]);
        assert_eq!(out, "", "pr still needs the copy");

        let (out, remote) = run(&["--data-root", "/elsewhere", "node", "list"]);
        assert!(remote, "{out}");
        assert!(!out.contains("local:"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An agent tod started from the user's machine has a tunnel back to it
    /// (`TOD_CLI_RELAY_*`) and no supervisor's copy: the HTTP shim sends `pr`
    /// and `secrets` through the tunnel, as [`SHIM_SCRIPT`] would.
    #[cfg(unix)]
    #[test]
    fn the_http_shim_sends_pr_through_the_tunnel_when_tod_started_the_agent() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-http-shim-tunnel-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("tod-cli");
        std::fs::write(&shim, HTTP_SHIM_SCRIPT).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let request = decode_request_with(&mut reader, |t| t == "tok").unwrap();
            let reply = RelayReply { code: 0, stdout: b"from tod\n".to_vec(), stderr: Vec::new() };
            let mut stream = stream;
            stream.write_all(&encode_reply(&reply)).unwrap();
            request.args
        });
        let out = Command::new("bash")
            .arg(&shim)
            .args(["pr", "status", "--node", "x"])
            .env(ORCHESTRATOR_CLI_URL_ENV, "http://127.0.0.1:9/cli")
            .env(USER_ENV, "u")
            .env(NODE_ENV, "n")
            .env("TOD_LOCAL_CLI", dir.join("missing"))
            .env("TOD_LOCAL_DATA_ROOT", dir.join("no-copy"))
            .env(HOST_ENV, "127.0.0.1")
            .env(PORT_ENV, port.to_string())
            .env(TOKEN_ENV, "tok")
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), "from tod\n");
        assert_eq!(server.join().unwrap(), ["pr", "status", "--node", "x"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tunnel whose far end hangs up at once says so, instead of dying of
    /// SIGPIPE with no word.
    #[cfg(unix)]
    #[test]
    fn a_closed_tunnel_is_named_not_a_silent_sigpipe() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                drop(stream);
            }
        });
        let dir = tod_test_util::scratch_dir(format!("tod-shim-closed-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("tod-cli");
        std::fs::write(&shim, SHIM_SCRIPT).unwrap();
        let out = Command::new("bash")
            .arg(&shim)
            .args(["node", "show", "x"])
            .env(HOST_ENV, "127.0.0.1")
            .env(PORT_ENV, port.to_string())
            .env(TOKEN_ENV, "tok")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(70));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("connection back to the machine running tod is closed"), "{stderr}");
        assert!(!stderr.contains("write error"), "{stderr}");
        // A second connection lets the server thread finish.
        let _ = TcpStream::connect(("127.0.0.1", port));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn secrets_run_is_recognized_past_global_flags() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_secrets_run(&a(&["secrets", "run", "--env", "A=b", "--", "x"])));
        assert!(is_secrets_run(&a(&["--data-root", "C:x", "--json", "secrets", "run"])));
        assert!(!is_secrets_run(&a(&["secrets", "list"])));
        assert!(!is_secrets_run(&a(&["node", "run"])));
    }

    /// Gap 106: `batch run` reads its script from stdin, which the shim used
    /// to drop (it forwarded stdin only to a `-` value), so the script arrived
    /// empty. It also sends a `--file` the shim reads (the file is in this
    /// environment, not on the machine running tod) as the script.
    #[cfg(unix)]
    #[test]
    fn the_shim_sends_a_batch_script_from_stdin_or_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("fake-cli");
        std::fs::write(&cli, "#!/bin/sh\necho \"args:$*\"\ncat\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let shim = dir.path().join("tod-cli");
        std::fs::write(&shim, SHIM_SCRIPT).unwrap();
        let relay = start(dir.path().to_path_buf(), cli).unwrap();
        let script = dir.path().join("script.txt");
        std::fs::write(&script, "from the file\n").unwrap();
        let run = |args: &[&str], stdin: &str| {
            let mut child = Command::new("bash")
                .arg(&shim)
                .args(args)
                .envs(relay.env())
                .env(HOST_ENV, "127.0.0.1")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let out = run(&["batch", "run"], "from stdin\n");
        assert!(out.contains("from stdin"), "{out}");
        let out = run(&["batch", "run", "--file", script.to_str().unwrap()], "");
        assert!(out.contains("from the file"), "{out}");
        assert!(!out.contains("--file"), "the host cli must not see the path: {out}");
        let eq = format!("--file={}", script.display());
        let out = run(&["batch", "run", &eq], "");
        assert!(out.contains("from the file"), "{out}");
        assert!(!out.contains("--file"), "the host cli must not see the path: {out}");
    }

    /// The same for the HTTP shim (a node's sandbox): the request it posts
    /// carries the script from stdin or from `--file PATH` / `--file=PATH`,
    /// and never the path.
    #[cfg(unix)]
    #[test]
    fn the_http_shim_sends_a_batch_script_from_stdin_or_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-http-shim-batch-{}", uuid::Uuid::new_v4()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let write_exe = |path: &Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let shim = dir.join("tod-cli");
        write_exe(&shim, HTTP_SHIM_SCRIPT);
        let captured = dir.join("posted");
        // A fake curl: keeps the request body it was given and answers 200.
        write_exe(
            &bin.join("curl"),
            &format!(
                "#!/usr/bin/env bash\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) out=\"$2\"; shift;; --data-binary) cp \"${{2#@}}\" '{}'; shift;; esac; shift; done\nprintf '0 0 0\\n' > \"$out\"\nprintf 200\n",
                captured.display()
            ),
        );
        let script = dir.join("script.txt");
        std::fs::write(&script, "from the file\n").unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let run = |args: &[&str], stdin: &str| {
            let _ = std::fs::remove_file(&captured);
            let mut child = Command::new("bash")
                .arg(&shim)
                .args(args)
                .env("PATH", &path)
                .env(ORCHESTRATOR_CLI_URL_ENV, "http://127.0.0.1:9/cli")
                .env(USER_ENV, "u")
                .env(NODE_ENV, "n")
                .env("TOD_LOCAL_CLI", dir.join("missing"))
                .env_remove(PORT_ENV)
                .env_remove(TOKEN_ENV)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&std::fs::read(&captured).unwrap()).into_owned()
        };
        let posted = run(&["batch", "run"], "from stdin\n");
        assert!(posted.contains("from stdin"), "{posted}");
        let eq = format!("--file={}", script.display());
        for args in [
            vec!["batch".to_string(), "run".into(), "--file".into(), script.display().to_string()],
            vec!["batch".to_string(), "run".into(), eq],
        ] {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let posted = run(&args, "");
            assert!(posted.contains("from the file"), "{posted}");
            assert!(!posted.contains("--file"), "the path must not be posted: {posted}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_docker_exec_names_variables_but_never_carries_values() {
        let args = secrets_exec_args(
            "abc123",
            Some("vscode"),
            "/work/repo",
            Some("/tmp/tod-cli-relay:/usr/bin"),
            &["GH_TOKEN".to_string()],
            &["gh".to_string(), "pr".to_string(), "list".to_string()],
        );
        assert_eq!(
            args,
            [
                "exec", "-i", "-u", "vscode", "-w", "/work/repo", "-e", "PATH=/tmp/tod-cli-relay:/usr/bin", "-e",
                "GH_TOKEN", "abc123", "gh", "pr", "list"
            ]
        );
        assert!(args.iter().all(|a| !a.contains("GH_TOKEN=")));
    }

    #[test]
    fn a_container_token_names_its_container_and_others_are_refused() {
        let root = tod_test_util::scratch_dir(format!("tod-relay-tok-{}", uuid::Uuid::new_v4()));
        let endpoint = endpoint_for_container(&root, "dev-1").unwrap();
        assert_eq!(container_for_token(&endpoint.token).as_deref(), Some("dev-1"));
        assert_eq!(container_for_token("nope"), None);
        let other = endpoint_for_container(&root, "dev-2").unwrap();
        assert_ne!(endpoint.token, other.token);
        assert_eq!(container_for_token(&other.token).as_deref(), Some("dev-2"));
    }

    #[test]
    fn the_shim_sends_its_directory_and_path() {
        assert!(SHIM_SCRIPT.contains(r#"export TOD_SHIM_CWD="$PWD" TOD_SHIM_PATH="$PATH""#));
    }

    /// Serves one `secrets run` over the wire with a fake `tod-cli` that
    /// prints the placement it was given: a container token gets its
    /// container, a request's own `TOD_SECRETS_EXEC_*` is dropped, and the
    /// app's shared token (a sandbox tunnel) is refused, not run on the host.
    #[cfg(unix)]
    #[test]
    fn serve_places_secrets_run_in_the_tokens_container() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let dir = tod_test_util::scratch_dir(format!("tod-relay-serve-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = dir.join("fake-cli");
        std::fs::write(&cli, "#!/bin/sh\necho \"c=$TOD_SECRETS_EXEC_CONTAINER cwd=$TOD_SECRETS_EXEC_CWD\"\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let endpoint = endpoint_for_container(&dir, "dev-x").unwrap();
        let shared = ensure_started(&dir).unwrap();
        let call = |token: &str| {
            let request = RelayRequest {
                env: vec![
                    (SHIM_CWD_ENV.into(), "/work".into()),
                    (EXEC_CONTAINER_ENV.into(), "evil".into()),
                ],
                args: vec!["secrets".into(), "run".into(), "--env".into(), "A=b".into(), "--".into(), "x".into()],
                stdin: Vec::new(),
            };
            let (mut a, b) = {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
                (c, l.accept().unwrap().0)
            };
            a.write_all(&encode_request(token, &request)).unwrap();
            serve(b, &dir, &cli, &shared.token).unwrap();
            let mut out = Vec::new();
            a.read_to_end(&mut out).unwrap();
            decode_reply(&out).unwrap()
        };
        let reply = call(&endpoint.token);
        assert_eq!(String::from_utf8_lossy(&reply.stdout), "c=dev-x cwd=/work\n");
        let refused = call(&shared.token);
        assert_eq!(refused.code, 70);
        assert!(String::from_utf8_lossy(&refused.stderr).contains("proxy"));
        assert!(refused.stdout.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `secrets run` in a real container puts the value in the command's
    /// environment there (masked in the output). Needs `TOD_TEST_DEV_CONTAINER`.
    #[test]
    fn a_container_runs_secrets_commands_inside() {
        let Ok(container) = std::env::var("TOD_TEST_DEV_CONTAINER") else {
            return;
        };
        let exec = tod_agent::devcontainer::ContainerExec::connect(&container).unwrap();
        let args = secrets_exec_args(&exec.id, exec.user.as_deref(), "/", None, &["TOD_T".into()], &["sh".into(), "-c".into(), "echo $TOD_T; hostname".into()]);
        let out = Command::new(tod_agent::devcontainer::docker_bin())
            .args(args)
            .env("TOD_T", "s3cret")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.starts_with("s3cret\n"), "{text}");
        assert!(text.contains(&exec.id[..12]), "ran in the container: {text}");
    }

    #[test]
    fn a_wrong_token_is_refused() {
        let raw = request("nope", &[], &["node"], "");
        assert!(read_request(&mut Cursor::new(raw), "t0k").is_err());
    }

    /// Runs the shim in a real container against the real `tod-cli`. Set
    /// `TOD_TEST_DEV_CONTAINER` (a running container) and `TOD_TEST_TOD_CLI`
    /// (a built `tod-cli`); skipped otherwise.
    #[test]
    fn a_container_runs_tod_cli_through_the_relay() {
        let (Ok(container), Ok(cli)) = (
            std::env::var("TOD_TEST_DEV_CONTAINER"),
            std::env::var("TOD_TEST_TOD_CLI"),
        ) else {
            return;
        };
        let root = tod_test_util::scratch_dir(format!("tod-relay-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let relay = start(root.clone(), PathBuf::from(cli)).unwrap();
        let shim = format!("{SHIM_DIR}/tod-cli");
        tod_agent::devcontainer::write_file(
            &container,
            &tod_agent::devcontainer::ContainerFile {
                path: shim.clone(),
                contents: SHIM_SCRIPT.to_string(),
                executable: true,
            },
        )
        .unwrap();
        let run = |args: &[&str], stdin: &str| {
            let mut command = Command::new(tod_agent::devcontainer::docker_bin());
            command.args(["exec", "-i", "-e", PORT_ENV, "-e", TOKEN_ENV, &container, &shim]);
            command
                .args(args)
                .envs(relay.env())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(stdin.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        };

        // The caller's data root (a Windows path, mangled by a shell) is
        // replaced by the relay's.
        let (code, _, stderr) = run(&["--data-root", r"C:\nowhere", "node", "show", "foo"], "");
        assert_eq!(code, Some(1), "{stderr}");
        assert!(stderr.contains("node `foo` not found"), "{stderr}");

        let (code, stdout, stderr) = run(&["help", "node", "create"], "");
        assert_eq!(code, Some(0), "{stderr}");
        assert!(stdout.contains("tod-cli node create --title"), "{stdout}");

        // Without the relay's variables the shim says why.
        let out = Command::new(tod_agent::devcontainer::docker_bin())
            .args(["exec", &container, &shim, "node", "show", "foo"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(70));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_data_root_is_always_the_apps() {
        let root = Path::new("/data/root");
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            with_data_root(args(&["--data-root", r"C:datagitroot", "node", "list"]), root),
            args(&["--data-root", "/data/root", "node", "list"])
        );
        assert_eq!(
            with_data_root(args(&["secrets", "run", "--", "x", "--data-root", "y"]), root),
            args(&["--data-root", "/data/root", "secrets", "run", "--", "x", "--data-root", "y"])
        );
    }

    #[test]
    fn a_sandboxs_github_proxy_flag_does_not_reach_the_host_cli() {
        assert!(!keep_for_host_cli(crate::github::GITHUB_AUTH_ENV));
        assert!(!keep_for_host_cli("TOD_SECRETS_EXEC_CONTAINER"));
        assert!(keep_for_host_cli("TOD_NODE"));
    }
}
