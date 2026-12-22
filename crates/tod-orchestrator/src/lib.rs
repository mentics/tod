//! The orchestrator: one server for the whole team, holding a copy of each
//! user's tod database and serving `tod-cli` to the agent sandboxes.
//! Design: `doc/cloud-sandboxes/autonomous-nodes.md`; running it:
//! `doc/cloud-sandboxes/orchestrator.md`.
//!
//! Routes (every one but `/health` names a user, by `X-Tod-User` or in the
//! path; both, when given, must agree):
//! - `GET /health` (the contract, and `disk`: free space and the last write that failed for lack of it)
//! - `POST /cli` — a `tod-cli` command (see [`cli`]).
//! - `POST /users/<u>/seed` — a snapshot of the user's database.
//! - `POST /users/<u>/changes` — the app's changes.
//! - `GET /users/<u>/changes?after=<n>` — the changes after number `n`.
//!   Clients name themselves with `X-Tod-Client` (`app-<id>`,
//!   `supervisor-<node>`): what one sends reaches every other client's pulls
//!   and never comes back to it (see [`sync_backend`]).
//! - `GET /users/<u>/notify` — the ntfy server and topics the app subscribes
//!   to (see [`notify`]).
//! - `GET /users/<u>/snapshot` — the whole database, for a supervisor's copy.
//! - `GET /users/<u>/nodes/<n>/transcripts` — the node's mirrored agent
//!   transcripts; `GET`/`POST .../transcripts/<name>` reads or appends one
//!   (see [`transcripts`]).
//! - `POST /users/<u>/nodes/<n>/flags` — the watchdog flags a node (see [`flags`]).
//! - `POST /users/<u>/nodes/<n>/problems`, `POST /users/<u>/problems/pull` —
//!   failures of the cloud's executables on their way to the app's log panel
//!   (see [`problems`]).
//! - `POST /users/<u>/broker/request`, `GET .../broker/next`,
//!   `POST .../broker/reply/<id>` — a sandbox asking the user's own machine
//!   for something only it can do (see [`broker`]).
//! - `POST /webhooks/github`, `POST /webhooks/linear` — no user: signed, and
//!   routed to nodes by branch or open waits (see [`webhooks`]).

pub mod answers;
pub mod broker;
pub mod cli;
pub mod disk;
pub mod flags;
pub mod github_gate;
pub mod http;
pub mod impact_handler;
pub mod notify;
pub mod problems;
pub mod sync_backend;
pub mod transcripts;
pub mod users;
pub mod wait_changes;
pub mod wake_rebuild;
pub mod wakes;
pub mod webhooks;

use anyhow::{Context, Result};
use http::{Request, Response};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use users::Users;

pub const USER_HEADER: &str = tod_store::fleet::cli_relay::USER_HEADER;

/// The sync client a request is from (`X-Tod-Client`, else `?client=`).
fn client(request: &Request) -> Option<&str> {
    request
        .header(tod_store::sync::CLIENT_HEADER)
        .or_else(|| request.query_param("client"))
        .filter(|c| !c.is_empty())
}
/// The node whose slice a `snapshot` or `changes` request asks for
/// (`?slice=1` with `X-Tod-Node`), or `None` for the whole database.
fn slice_node(request: &Request) -> Result<Option<uuid::Uuid>, Response> {
    if request.query_param("slice") != Some("1") {
        return Ok(None);
    }
    let node = request
        .header(tod_store::fleet::cli_relay::NODE_HEADER)
        .ok_or_else(|| Response::text(400, "?slice=1 needs the node (X-Tod-Node)"))?;
    uuid::Uuid::parse_str(node)
        .map(Some)
        .map_err(|_| Response::text(400, format!("X-Tod-Node: not a node id: {node}")))
}

/// The node a supervisor's changes are confined to: a `supervisor-` client
/// that names its node (`X-Tod-Node`, as every supervisor does).
fn supervisor_node(request: &Request) -> Result<Option<uuid::Uuid>, Response> {
    let is_supervisor = client(request).is_some_and(|c| c.starts_with("supervisor-"));
    match request.header(tod_store::fleet::cli_relay::NODE_HEADER) {
        Some(node) if is_supervisor => uuid::Uuid::parse_str(node)
            .map(Some)
            .map_err(|_| Response::text(400, format!("X-Tod-Node: not a node id: {node}"))),
        _ => Ok(None),
    }
}

/// Not 8080: every Blaxel sandbox's own API listens there.
pub const DEFAULT_PORT: u16 = 8090;
pub const DEFAULT_BASE: &str = "/data";

pub struct Config {
    /// Users' data roots are `<base>/users/<user>/`.
    pub base: PathBuf,
    /// The real `tod-cli`.
    pub tod_cli: PathBuf,
    /// Arguments put before the command's own (tests use this).
    pub tod_cli_prefix: Vec<String>,
}

pub struct Server {
    config: Config,
    users: Arc<Users>,
    wakes: Arc<wakes::Wakes>,
    notifier: Arc<notify::Notifier>,
    webhook_secrets: webhooks::Secrets,
    broker: broker::Broker,
    feed_signal: sync_backend::FeedSignal,
}

impl Server {
    /// Loads the pending wakes from `<base>/wakes.json`; pokes go through
    /// [`wakes::RelayPoker`].
    pub fn new(config: Config) -> Result<Arc<Self>> {
        Self::with_poker(config, Box::new(wakes::RelayPoker::from_env()))
    }

    pub fn with_poker(config: Config, poker: Box<dyn wakes::Poker>) -> Result<Arc<Self>> {
        Self::with_sink(config, poker, notify::Notifier::sink_from_env())
    }

    /// [`Self::with_poker`], publishing change notices to `sink` (see [`notify`]).
    pub fn with_sink(config: Config, poker: Box<dyn wakes::Poker>, sink: Box<dyn notify::Sink>) -> Result<Arc<Self>> {
        let users = Arc::new(Users::new(config.base.clone()));
        let wakes = wakes::Wakes::load(&config.base, poker)?;
        wakes.set_lost_handler(impact_handler::lost_handler(users.clone()));
        wakes.set_gate(Box::new(github_gate::GithubGate::new(users.clone())));
        let notifier = notify::Notifier::start(Box::new(notify::StoreProbe(users.clone())), sink);
        let webhook_secrets = webhooks::Secrets::load(&config.base)?;
        wake_rebuild::rebuild_all(&users, &wakes);
        Ok(Arc::new(Self { config, users, wakes, notifier, webhook_secrets, broker: broker::Broker::default(), feed_signal: Default::default() }))
    }

    pub fn wakes(&self) -> &Arc<wakes::Wakes> {
        &self.wakes
    }

    pub fn users(&self) -> &Arc<users::Users> {
        &self.users
    }

    /// Starts the wake timer, then accepts connections until the listener
    /// fails; one thread each.
    pub fn serve(self: &Arc<Self>, listener: TcpListener) -> Result<()> {
        let port = listener.local_addr().context("the listener's port")?.port();
        self.wakes.spawn_timer(Box::new(wakes::SleepingAwake::from_env(&self.config.base, port)))?;
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(s) => s,
                Err(err) => {
                    eprintln!("tod-orchestrator: accept: {err}");
                    continue;
                }
            };
            let server = self.clone();
            std::thread::Builder::new()
                .name("tod-orchestrator-conn".into())
                .spawn(move || server.connection(stream))
                .context("spawn a connection thread")?;
        }
        Ok(())
    }

    fn connection(&self, stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let response = match http::read_request(&stream) {
            Ok(request) => self.handle(&request),
            Err(err) => Response::text(400, format!("{err:#}")),
        };
        if let Err(err) = http::write_response(&stream, &response) {
            eprintln!("tod-orchestrator: reply: {err:#}");
        }
    }

    /// [`Self::route`], then a change notice for the user after any POST that succeeded
    /// (the notifier skips it when nothing was committed).
    pub fn handle(&self, request: &Request) -> Response {
        let response = self.route(request);
        // This server's own failure goes where the app will find it.
        if response.status >= 500 {
            let user = request.path.trim_matches('/').strip_prefix("users/").and_then(|r| r.split('/').next());
            if let Some(root) = user.or_else(|| request.header(USER_HEADER)).and_then(|u| self.users.root_of(u).ok()) {
                problems::report_own(
                    &root,
                    &format!("{} {} failed: {}", request.method, request.path, String::from_utf8_lossy(&response.body).trim()),
                );
                if let Some(u) = user.or_else(|| request.header(USER_HEADER)) {
                    self.notifier.poke(u);
                }
            }
        }
        if request.method == "POST" && response.status == 200 {
            // Wakes the feed long-polls (`GET changes?wait=`).
            self.feed_signal.bump();
            let path_user = request.path.trim_matches('/').strip_prefix("users/").and_then(|r| r.split('/').next());
            if let Some(user) = path_user.or_else(|| request.header(USER_HEADER)) {
                self.notifier.poke(user);
            }
        }
        response
    }

    /// The machine (`X-Tod-Client`) the node named by the request's `X-Tod-Node`
    /// is recorded as belonging to (`cloud_nodes.owner_client`), `None` when
    /// the node is not a recorded cloud node or an older client recorded it
    /// without an owner: those keep the broker's old behaviour.
    fn recorded_owner(&self, user: &str, request: &Request) -> Result<Option<String>> {
        let Some(node) = request
            .header(tod_store::fleet::cli_relay::NODE_HEADER)
            .and_then(|n| uuid::Uuid::parse_str(n).ok())
        else {
            return Ok(None);
        };
        let data = self.users.get(user)?;
        let row = data.store.read(|conn| tod_store::cloud_nodes::get(conn, node))?;
        Ok(row.and_then(|r| r.ownership.owner_client).filter(|o| !o.is_empty()))
    }

    /// This orchestrator's version contract (`GET /health`).
    pub fn contract(&self) -> tod_store::sync::contract::Contract {
        tod_store::sync::contract::Contract::current(&tod_core::build_info::get().cli_stamp)
    }

    /// `POST /tick`: the orchestrator's own wake schedule firing
    /// ([`wakes::SelfWake`]). It carries a secret the schedule was made with.
    fn tick(&self, request: &Request) -> Response {
        if request.method != "POST" {
            return Response::text(405, "POST /tick");
        }
        let token = match wakes::tick_token(&self.config.base) {
            Ok(t) => t,
            Err(err) => return Response::text(500, format!("{err:#}")),
        };
        if !wakes::tick_allowed(&token, request.header(wakes::TICK_HEADER)) {
            return Response::text(401, "a tick needs the orchestrator's tick secret");
        }
        self.wakes.tick();
        Response::text(200, "ok")
    }

    fn route(&self, request: &Request) -> Response {
        if request.path.trim_matches('/') == "tick" {
            return self.tick(request);
        }
        if request.path.trim_matches('/') != "health"
            && let Err(why) = tod_store::sync::contract::check_client(
                &self.contract(),
                request.header(tod_store::sync::contract::WIRE_HEADER),
                request.header(tod_store::sync::contract::SCHEMA_HEADER),
            )
        {
            return Response::text(426, why);
        }
        let segments: Vec<&str> = request.path.trim_matches('/').split('/').collect();
        let method = request.method.as_str();
        match segments.as_slice() {
            ["health"] => {
                // The contract, plus the disk: a full one is otherwise
                // only on stderr (see `disk`).
                let mut body = serde_json::to_value(self.contract()).unwrap_or_default();
                body["disk"] = disk::status(&self.config.base.join("users"));
                let mut response = Response::text(200, body.to_string());
                response.content_type = "application/json";
                response
            }
            ["webhooks", source] => {
                let (response, touched) =
                    webhooks::handle(&self.users, &self.wakes, &self.webhook_secrets, source, request);
                for user in touched {
                    self.notifier.poke(&user);
                }
                response
            }
            ["cli"] => {
                if method != "POST" {
                    return Response::text(405, "POST /cli");
                }
                let user = match self.user(request, None) {
                    Ok(u) => u,
                    Err(r) => return r,
                };
                self.cli(&user, &request.body)
            }
            ["github-secrets"] if method == "GET" || method == "PUT" => self.github_secrets(request),
            ["wakes", rest @ ..] if rest.len() <= 1 => {
                let user = match self.user(request, None) {
                    Ok(u) => u,
                    Err(r) => return r,
                };
                self.wakes.handle(request, &user, rest.first().copied())
            }
            ["users", user, rest @ ..] => {
                let user = match self.user(request, Some(user)) {
                    Ok(u) => u,
                    Err(r) => return r,
                };
                match (method, rest) {
                    ("POST", ["seed"]) => {
                        let response = sync_backend::seed(
                            &self.users,
                            &user,
                            &request.body,
                            client(request).unwrap_or("unknown"),
                            request.header(sync_backend::TAKE_OVER_HEADER) == Some("yes"),
                        );
                        if response.status == 200 {
                            wake_rebuild::rebuild_user(&self.users, &user, &self.wakes, "after a seed");
                        }
                        response
                    }
                    ("POST", ["changes"]) => match self.users.get(&user) {
                        Ok(data) if !sync_backend::is_seeded(&data.root) => Response::text(409, sync_backend::NOT_SEEDED),
                        Ok(data) => match supervisor_node(request) {
                            Ok(confined_to) => sync_backend::apply_changes(
                                &data,
                                &request.body,
                                client(request).unwrap_or("unknown"),
                                Some((&user, &self.wakes)),
                                confined_to,
                            ),
                            Err(r) => r,
                        },
                        Err(err) => Response::text(500, format!("{err:#}")),
                    },
                    ("GET", ["changes"]) => {
                        let after = match request.query_param("after").unwrap_or("0").parse::<i64>() {
                            Ok(n) => n,
                            Err(_) => return Response::text(400, "after must be a number"),
                        };
                        match self.users.get(&user) {
                            Ok(data) if !sync_backend::is_seeded(&data.root) => Response::text(409, sync_backend::NOT_SEEDED),
                            Ok(data) => match slice_node(request) {
                                Ok(slice) => {
                                    let degraded = || self.notifier.degraded_for().map(|d| d.as_secs().max(1));
                                    match request.query_param("wait").map(str::parse::<u64>) {
                                        None => sync_backend::export_changes(&data, after, client(request), slice, degraded()),
                                        Some(Ok(secs)) => sync_backend::export_changes_waiting(
                                            &data,
                                            &self.feed_signal,
                                            Duration::from_secs(secs),
                                            after,
                                            client(request),
                                            slice,
                                            degraded,
                                        ),
                                        Some(Err(_)) => Response::text(400, "wait must be a number of seconds"),
                                    }
                                }
                                Err(r) => r,
                            },
                            Err(err) => Response::text(500, format!("{err:#}")),
                        }
                    }
                    ("POST", ["broker", "request"]) => match self.recorded_owner(&user, request) {
                        Ok(owner) => self.broker.request_owned(&user, request, owner.as_deref()),
                        Err(err) => Response::text(500, format!("{err:#}")),
                    },
                    ("GET", ["broker", "next"]) => self.broker.next(&user, request),
                    ("POST", ["broker", "reply", id]) => self.broker.reply(&user, id, request),
                    ("GET", ["notify"]) => self.notify_topics(&user),
                    ("GET" | "PUT", ["github-routes"]) => self.github_routes(&user, request),
                    ("GET", ["snapshot"]) => match self.users.get(&user) {
                        Ok(data) => match slice_node(request) {
                            Ok(slice) => sync_backend::snapshot(&data, slice),
                            Err(r) => r,
                        },
                        Err(err) => Response::text(500, format!("{err:#}")),
                    },
                    ("POST", ["nodes", node, "flags"]) => match self.users.get(&user) {
                        Ok(data) => flags::handle(
                            &self.config.tod_cli,
                            &self.config.tod_cli_prefix,
                            &data.root,
                            node,
                            &request.body,
                        ),
                        Err(err) => Response::text(500, format!("{err:#}")),
                    },
                    ("POST", ["nodes", node, "problems"]) => match self.users.root_of(&user) {
                        Ok(root) => match users::validate(node) {
                            Ok(()) => problems::push(&root, node, &request.body),
                            Err(err) => Response::text(400, format!("node: {err:#}")),
                        },
                        Err(err) => Response::text(400, format!("{err:#}")),
                    },
                    ("POST", ["problems", "pull"]) => match self.users.root_of(&user) {
                        Ok(root) => problems::pull(&root, &request.body),
                        Err(err) => Response::text(400, format!("{err:#}")),
                    },
                    (_, ["nodes", node, "transcripts", rest @ ..]) => match self.users.root_of(&user) {
                        Ok(root) => transcripts::handle(&root, node, method, rest, request),
                        Err(err) => Response::text(400, format!("{err:#}")),
                    },
                    (_, ["seed" | "changes" | "snapshot"]) => Response::text(405, "method not allowed"),
                    _ => Response::text(404, "not found"),
                }
            }
            _ => Response::text(404, "not found"),
        }
    }

    /// The request's user: the path's, else the header's; both must agree.
    fn user(&self, request: &Request, in_path: Option<&str>) -> std::result::Result<String, Response> {
        let header = request.header(USER_HEADER);
        let user = match (in_path, header) {
            (Some(p), Some(h)) if p != h => {
                return Err(Response::text(400, format!("{USER_HEADER} {h:?} does not match the path's user {p:?}")));
            }
            (Some(p), _) => p,
            (None, Some(h)) => h,
            (None, None) => return Err(Response::text(400, format!("missing {USER_HEADER}"))),
        };
        users::validate(user).map_err(|e| Response::text(400, format!("{e:#}")))?;
        Ok(user.to_string())
    }

    /// `GET`/`PUT /github-secrets`: the names (never values) of the GitHub
    /// secrets the orchestrator's proxy holds, as the last apply recorded them
    /// (`<base>/github-secrets.json`, `{"names": [...]}`). The proxy's secrets
    /// are replaced as a whole and shared by every user, so an app asks which
    /// names are held before it replaces them.
    fn github_secrets(&self, request: &Request) -> Response {
        let path = self.config.base.join("github-secrets.json");
        if request.method == "GET" {
            return match std::fs::read(&path) {
                Ok(bytes) => Response { status: 200, content_type: "application/json", body: bytes },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Response::text(404, "no apply has recorded the proxy's secrets")
                }
                Err(err) => Response::text(500, format!("read {}: {err}", path.display())),
            };
        }
        #[derive(serde::Deserialize)]
        struct Names {
            names: Vec<String>,
        }
        let names: Names = match serde_json::from_slice(&request.body) {
            Ok(n) => n,
            Err(err) => return Response::text(400, format!("bad secret names: {err}")),
        };
        if let Some(bad) = names.names.iter().find(|n| n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            return Response::text(400, format!("bad secret name {bad:?}: letters, digits and _"));
        }
        let tmp = path.with_extension("json.tmp");
        let body = serde_json::json!({ "names": names.names });
        match std::fs::write(&tmp, body.to_string()).and_then(|()| std::fs::rename(&tmp, &path)) {
            Ok(()) => Response::text(200, "ok"),
            Err(err) => Response::text(500, format!("write {}: {err}", path.display())),
        }
    }

    /// `GET`/`PUT /users/<u>/github-routes`: which of the orchestrator's
    /// GitHub tokens reads which repository (`tod_store::github_routes`).
    /// It names proxy secrets and holds no token.
    fn github_routes(&self, user: &str, request: &Request) -> Response {
        use tod_store::github_routes::GithubRoutes;
        let root = match self.users.root_of(user) {
            Ok(r) => r,
            Err(err) => return Response::text(400, format!("{err:#}")),
        };
        if request.method == "GET" {
            return match GithubRoutes::load(&root) {
                Ok(routes) => Response {
                    status: 200,
                    content_type: "application/json",
                    body: serde_json::to_vec(&routes).unwrap_or_default(),
                },
                Err(err) => Response::text(500, format!("{err:#}")),
            };
        }
        let routes: GithubRoutes = match serde_json::from_slice(&request.body) {
            Ok(r) => r,
            Err(err) => return Response::text(400, format!("bad routes: {err}")),
        };
        for route in &routes.routes {
            let secret_ok = !route.secret.is_empty() && route.secret.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if route.pattern.trim().is_empty() || !secret_ok {
                return Response::text(400, format!("bad route {:?}: a pattern, and a secret of letters, digits and _", route.pattern));
            }
        }
        match routes.save(&root) {
            Ok(()) => Response::text(200, "ok"),
            Err(err) => Response::text(500, format!("{err:#}")),
        }
    }

    /// `GET /users/<u>/notify`: the ntfy server and the user's topics.
    fn notify_topics(&self, user: &str) -> Response {
        let Some(server) = notify::server_from_env() else {
            return Response::text(404, "notifications are off on this orchestrator");
        };
        let topic = match self.users.root_of(user).and_then(|root| notify::topic(&root)) {
            Ok(t) => t,
            Err(err) => return Response::text(500, format!("{err:#}")),
        };
        let topics = notify::Topics { server, alerts_topic: notify::alerts_topic(&topic), topic };
        Response {
            status: 200,
            content_type: "application/json",
            body: serde_json::to_vec(&topics).unwrap_or_default(),
        }
    }

    fn cli(&self, user: &str, body: &[u8]) -> Response {
        let request = match cli::parse(body) {
            Ok(r) => r,
            Err(err) => return Response::text(400, format!("{err:#}")),
        };
        let data = match self.users.get(user) {
            Ok(d) => d,
            Err(err) => return Response::text(500, format!("{err:#}")),
        };
        Response::bytes(cli::run(&self.config.tod_cli, &self.config.tod_cli_prefix, &data.root, request))
    }
}
