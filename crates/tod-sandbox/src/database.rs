//! Databases a sandbox may log in to through this machine
//! (`doc/cloud-sandboxes/database-access.md`).
//!
//! A database is declared once, on this machine (`[[database]]` in
//! `sandboxes.toml`): where it is, who to log in as, and which AWS profile
//! signs the login token. A sandbox never holds that profile. It asks for a
//! login (`tod-cli db run`); this machine mints a short-lived RDS IAM token
//! and carries the connection to the database, which is where the database's
//! IP allowlist and VPN let it in.

use crate::config::Forward;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// The loopback port in the sandbox a database is reached on, unless set.
/// Not 5432: a sandbox may run a Postgres of its own there.
pub const DEFAULT_SANDBOX_PORT: u16 = 15432;

/// One `[[database]]` entry of `sandboxes.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Database {
    /// What the agent asks for (`tod-cli db run prod -- psql`).
    pub name: String,
    /// The database server's own name, the one its TLS certificate is for,
    /// and the one the token is signed for (for RDS, the instance endpoint,
    /// not a CNAME to it). Connections from the sandbox use this name too,
    /// mapped to the loopback address there.
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// The database user the IAM token logs in as.
    pub user: String,
    /// The database to connect to.
    pub dbname: String,
    /// The AWS region of the RDS instance, which signs the token.
    pub region: String,
    /// The AWS CLI profile (`aws sso login --profile …`) that signs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The loopback port in the sandbox. See [`DEFAULT_SANDBOX_PORT`].
    #[serde(default = "default_sandbox_port")]
    pub sandbox_port: u16,
}

fn default_port() -> u16 {
    5432
}

fn default_sandbox_port() -> u16 {
    DEFAULT_SANDBOX_PORT
}

impl Database {
    /// Refuses a declaration that could not work, or that would put something
    /// odd on a command line or in a sandbox's `/etc/hosts`.
    pub fn validate(&self) -> Result<()> {
        let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        ensure!(word(&self.name), "database name {:?}: letters, digits, '-', '_' and '.' only", self.name);
        ensure!(word(&self.host), "database {}: host {:?} is not a plain host name", self.name, self.host);
        ensure!(word(&self.region), "database {}: region {:?}", self.name, self.region);
        ensure!(!self.user.is_empty() && !self.user.contains(char::is_whitespace), "database {}: user {:?}", self.name, self.user);
        ensure!(!self.dbname.is_empty(), "database {}: dbname is empty", self.name);
        ensure!(self.sandbox_port >= 1024, "database {}: sandbox_port {} is below 1024", self.name, self.sandbox_port);
        Ok(())
    }

    /// The port forward that carries the sandbox's connections here.
    pub fn forward(&self) -> Forward {
        Forward { port: self.sandbox_port, target: format!("{}:{}", self.host, self.port) }
    }

    /// Where the RDS certificate authority bundle for [`Self::region`] is.
    pub fn ca_url(&self) -> String {
        let region = &self.region;
        if region.starts_with("us-gov-") {
            format!("https://truststore.pki.us-gov-west-1.rds.amazonaws.com/{region}/{region}-bundle.pem")
        } else {
            format!("https://truststore.pki.rds.amazonaws.com/{region}/{region}-bundle.pem")
        }
    }

    /// A login token for the database: 15 minutes, signed here with the
    /// AWS profile. Signing contacts nothing, but fails when the profile's
    /// session has expired, and says to sign in again.
    pub fn mint_token(&self) -> Result<String> {
        let aws = aws_bin()?;
        let mut command = Command::new(&aws);
        command.args(["rds", "generate-db-auth-token", "--hostname", &self.host, "--port"]);
        command.arg(self.port.to_string());
        command.args(["--username", &self.user, "--region", &self.region]);
        if let Some(profile) = &self.profile {
            command.args(["--profile", profile]);
        }
        let out = command
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("run {}", aws.display()))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let login = match &self.profile {
                Some(p) => format!(" (try `aws sso login --profile {p}`)"),
                None => String::new(),
            };
            bail!("could not sign a login for database {}{login}: {why}", self.name);
        }
        let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
        ensure!(!token.is_empty(), "the AWS CLI printed no token for database {}", self.name);
        Ok(token)
    }

    /// Whether this declaration works from this machine: the AWS profile can
    /// sign a login now, and the database answers a Postgres handshake from
    /// here (a TCP connect alone proves nothing: a VPN or allowlist policy can
    /// accept the connection and reset it at the first Postgres packet). It
    /// logs in to nothing and sends no token. Says what it found.
    pub fn check(&self) -> Result<String> {
        use std::net::ToSocketAddrs;
        self.validate()?;
        self.mint_token()?;
        let target = format!("{}:{}", self.host, self.port);
        let addr = target
            .to_socket_addrs()
            .with_context(|| format!("look up {target}"))?
            .next()
            .with_context(|| format!("{target} has no address"))?;
        let tls = postgres_handshake(addr, &target)?;
        Ok(format!(
            "ok: {} can sign a login as {}, and {target} answered a Postgres handshake from this machine ({tls})",
            self.profile.as_deref().map_or("the default AWS profile".to_string(), |p| format!("profile {p}")),
            self.user
        ))
    }

    /// The reply a sandbox gets to a login request.
    pub fn login(&self) -> Result<Login> {
        Ok(Login {
            name: self.name.clone(),
            host: self.host.clone(),
            port: self.sandbox_port,
            user: self.user.clone(),
            dbname: self.dbname.clone(),
            ca_url: self.ca_url(),
            token: self.mint_token()?,
        })
    }
}

/// What `tod-cli db run` needs to connect: the name and loopback port to
/// connect to, who and where, the CA bundle to verify the server with, and
/// the token to log in with. Sent from this machine to the sandbox; the
/// token is good for 15 minutes and for this one user on this one database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    pub name: String,
    /// The server's real name, which the sandbox maps to loopback.
    pub host: String,
    /// The loopback port in the sandbox.
    pub port: u16,
    pub user: String,
    pub dbname: String,
    pub ca_url: String,
    pub token: String,
}

impl Login {
    /// Refuses a reply that would put something odd in `/etc/hosts`, an
    /// environment variable or a download: it comes over the network.
    pub fn validate(&self) -> Result<()> {
        let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        ensure!(word(&self.name) && word(&self.host), "the login reply names an odd database or host");
        ensure!(self.port >= 1024, "the login reply's port {} is below 1024", self.port);
        ensure!(
            self.ca_url.starts_with("https://truststore.pki.") && self.ca_url.ends_with("-bundle.pem") && !self.ca_url.contains(char::is_whitespace),
            "the login reply's CA bundle URL {:?} is not an RDS trust store",
            self.ca_url
        );
        ensure!(!self.token.is_empty() && !self.token.contains(['\n', '\0']), "the login reply holds no usable token");
        Ok(())
    }
}

/// Connects to a Postgres server and sends its SSLRequest, then reads the
/// one-byte answer (`S`: TLS offered, `N`: not offered; both are a live
/// Postgres). Names `target` and the stage when the connection fails, is
/// closed or reset, or is answered by something that is not Postgres.
pub fn postgres_handshake(addr: std::net::SocketAddr, target: &str) -> Result<String> {
    use std::io::{Read, Write};
    let timeout = std::time::Duration::from_secs(8);
    let mut stream = std::net::TcpStream::connect_timeout(&addr, timeout).with_context(|| {
        format!("connect to {target} ({addr}) from this machine: is the VPN up, and is this machine allowlisted?")
    })?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    // Length 8, then the SSL request code 80877103.
    let request = [0u8, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];
    stream.write_all(&request).with_context(|| {
        format!("{target} ({addr}) accepted the TCP connection but closed it when sent the Postgres SSLRequest: a network policy (VPN, allowlist) is likely refusing this machine")
    })?;
    let mut reply = [0u8; 1];
    match stream.read(&mut reply) {
        Ok(0) => bail!(
            "{target} ({addr}) accepted the TCP connection but closed it at the first Postgres packet (the SSLRequest) without answering: the server or a network policy (VPN, allowlist) is refusing this machine"
        ),
        Ok(_) => match reply[0] {
            b'S' => Ok("TLS offered".to_string()),
            b'N' => Ok("TLS not offered".to_string()),
            // A server too old to know SSLRequest answers with an
            // ErrorResponse: it is Postgres, and reachable from here.
            b'E' => {
                let mut rest = [0u8; 512];
                let n = stream.read(&mut rest).unwrap_or(0);
                Ok(format!("the server answered with an error: {}", error_response_message(&rest[..n])))
            }
            other => bail!("{target} ({addr}) answered the Postgres SSLRequest with {other:#04x}, which is not a Postgres reply: is this the right host and port?"),
        },
        Err(err) if matches!(err.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => bail!(
            "{target} ({addr}) accepted the TCP connection but did not answer the Postgres SSLRequest within {}s",
            timeout.as_secs()
        ),
        Err(err) => bail!(
            "{target} ({addr}) accepted the TCP connection but it was reset at the first Postgres packet (the SSLRequest): {err}; a network policy (VPN, allowlist) is likely refusing this machine"
        ),
    }
}

/// The `M` (message) field of the ErrorResponse body that follows its `E` byte
/// (a 4-byte length, then `code\0value\0` fields), or what could be read of it.
fn error_response_message(body: &[u8]) -> String {
    let fields = body.get(4..).unwrap_or(&[]);
    fields
        .split(|b| *b == 0)
        .find_map(|f| f.strip_prefix(b"M").map(|m| String::from_utf8_lossy(m).trim().to_string()))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "(no message)".to_string())
}

/// The AWS CLI: on `PATH`, else where Homebrew and the installer put it (an
/// app started from the Dock has a short `PATH`).
fn aws_bin() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(if cfg!(windows) { "aws.exe" } else { "aws" });
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    for fixed in ["/opt/homebrew/bin/aws", "/usr/local/bin/aws", "/usr/bin/aws"] {
        let p = PathBuf::from(fixed);
        if p.is_file() {
            return Ok(p);
        }
    }
    bail!("the AWS CLI (`aws`) is not installed on this machine, and database logins are signed with it")
}

#[cfg(test)]
mod tests {

    use super::postgres_handshake;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn a_server_that_closes_at_the_first_packet_is_reported_with_its_host_and_port() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8];
            let _ = s.read(&mut buf);
        });
        let target = format!("db.example:{}", addr.port());
        let err = postgres_handshake(addr, &target).unwrap_err().to_string();
        t.join().unwrap();
        assert!(err.contains(&target) && err.contains("closed it at the first Postgres packet"), "{err}");
        assert!(!err.contains("accepts connections"), "{err}");
    }

    #[test]
    fn a_postgres_that_answers_the_ssl_request_passes_and_something_else_is_named() {
        for (reply, ok) in [(b'S', true), (b'N', true), (b'H', false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let t = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                let mut buf = [0u8; 8];
                s.read_exact(&mut buf).unwrap();
                assert_eq!(buf, [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]);
                s.write_all(&[reply]).unwrap();
            });
            let result = postgres_handshake(addr, "db:5432");
            t.join().unwrap();
            assert_eq!(result.is_ok(), ok, "{result:?}");
        }
    }
    #[test]
    fn an_old_server_that_answers_with_an_error_response_is_postgres_and_its_error_is_reported() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 8];
            s.read_exact(&mut buf).unwrap();
            let mut body = Vec::new();
            body.extend_from_slice(b"SFATAL\0Munsupported frontend protocol\0\0");
            let mut reply = vec![b'E'];
            reply.extend_from_slice(&((body.len() as u32 + 4).to_be_bytes()));
            reply.extend_from_slice(&body);
            s.write_all(&reply).unwrap();
        });
        let said = postgres_handshake(addr, "db:5432").unwrap();
        t.join().unwrap();
        assert!(said.contains("answered with an error") && said.contains("unsupported frontend protocol"), "{said}");
    }

    use super::*;

    fn db() -> Database {
        Database {
            name: "prod".into(),
            host: "x.cv9iw2uvo9td.us-gov-east-1.rds.amazonaws.com".into(),
            port: 5432,
            user: "joel@cofactr.com".into(),
            dbname: "monolith".into(),
            region: "us-gov-east-1".into(),
            profile: Some("p".into()),
            sandbox_port: DEFAULT_SANDBOX_PORT,
        }
    }

    #[test]
    fn a_database_is_forwarded_and_validated() {
        let d = db();
        d.validate().unwrap();
        assert_eq!(d.forward(), Forward { port: 15432, target: "x.cv9iw2uvo9td.us-gov-east-1.rds.amazonaws.com:5432".into() });
        assert!(d.ca_url().starts_with("https://truststore.pki.us-gov-west-1.rds.amazonaws.com/us-gov-east-1/"));
        let commercial = Database { region: "us-east-1".into(), ..db() };
        assert_eq!(commercial.ca_url(), "https://truststore.pki.rds.amazonaws.com/us-east-1/us-east-1-bundle.pem");
        for bad in [
            Database { name: "a b".into(), ..db() },
            Database { host: "h\n127.0.0.1 evil".into(), ..db() },
            Database { host: "a b".into(), ..db() },
            Database { sandbox_port: 80, ..db() },
            Database { dbname: String::new(), ..db() },
        ] {
            assert!(bad.validate().is_err(), "{bad:?}");
        }
    }
}
