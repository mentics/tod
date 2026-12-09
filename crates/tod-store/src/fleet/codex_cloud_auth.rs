//! Copy the current ChatGPT access credential to an owned Blaxel node.
//! The host retains the refresh token. Golden setup has no credential path.

use super::sandbox::{SandboxExec, Sandboxes};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Mutex;

const MANAGED: &str = ".tod-cloud-auth.json";
static LOCK: Mutex<()> = Mutex::new(());

pub fn enabled(root: &Path) -> bool {
    Sandboxes::load(root).is_ok_and(|sandboxes| sandboxes.config.codex_cached_sign_in)
}

pub fn set_enabled(root: &Path, enabled: bool) -> Result<()> {
    let mut sandboxes = Sandboxes::load(root)?;
    if enabled {
        local_cache()?;
    }
    sandboxes.config.codex_cached_sign_in = enabled;
    sandboxes.save()?;
    sandboxes.credentials().touch_changed()?;
    Ok(())
}

fn local_cache() -> Result<Vec<u8>> {
    let home =
        tod_agent::codex_rollout::home().context("could not find this machine's Codex home")?;
    let bytes = std::fs::read(home.join("auth.json"))
        .context("Sign in to Codex with ChatGPT on this computer to populate its auth.json file")?;
    access_only(&bytes, chrono::Utc::now().timestamp())
}

fn access_only(bytes: &[u8], now: i64) -> Result<Vec<u8>> {
    // Avoid parse errors that could quote the contents of the credential file.
    let cache: Value = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("The Codex auth cache is invalid JSON"))?;
    let tokens = &cache["tokens"];
    ensure!(
        cache["auth_mode"] == "chatgpt" || (cache["auth_mode"].is_null() && tokens.is_object()),
        "The Codex auth cache must contain a ChatGPT sign-in"
    );
    let token = |key: &str| tokens[key].as_str().filter(|value| !value.is_empty());
    let access =
        token("access_token").context("The Codex auth cache has no ChatGPT access token")?;
    let claims = access
        .split('.')
        .nth(1)
        .and_then(|part| URL_SAFE_NO_PAD.decode(part).ok())
        .and_then(|body| serde_json::from_slice::<Value>(&body).ok())
        .context("The cached Codex access token has no readable expiration")?;
    ensure!(
        claims["exp"].as_i64().is_some_and(|exp| exp > now + 60),
        "The cached Codex sign-in is expiring. Use Codex on this computer to refresh it, then retry."
    );
    Ok(serde_json::to_vec(&json!({
        "auth_mode": "chatgpt",
        "last_refresh": cache["last_refresh"],
        "tokens": {
            "access_token": access,
            "id_token": token("id_token").context("The Codex auth cache has no ChatGPT ID token")?,
            "account_id": tokens["account_id"],
            "refresh_token": "",
        }
    }))?)
}

/// Called only after node creation or before launching Codex on an existing
/// node. Verify the cloud identity before reading or uploading any secret.
pub fn sync(root: &Path, node: &str, sandbox: &str) -> Result<()> {
    let sandboxes = Sandboxes::load(root)?;
    if !sandboxes.config.codex_cached_sign_in {
        return Ok(());
    }
    let _held = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let bx = sandboxes.blaxel()?;
    let info = bx
        .get_waiting_not_ready(sandbox, tod_sandbox::blaxel::NOT_READY_WAIT)?
        .context("The Codex node sandbox is missing")?;
    ensure!(
        info.label("tod-kind") == Some("node") && info.label("tod-node") == Some(node),
        "Cached Codex sign-in can only be copied to the VM owned by this node"
    );
    let url = info
        .url
        .as_deref()
        .context("The Codex node sandbox has no URL")?;
    let record = bx
        .get_json(sandbox)?
        .context("The Codex node sandbox is missing")?;
    let routes = record["spec"]["network"]["proxy"]["routing"].as_array();
    ensure!(
        !routes.into_iter().flatten().any(|route| {
            route["destinations"]
                .as_array()
                .is_some_and(|hosts| hosts.iter().any(|host| host == "chatgpt.com"))
                && route["headers"].as_object().is_some_and(|headers| {
                    headers
                        .keys()
                        .any(|key| key.eq_ignore_ascii_case("Authorization"))
                })
        }),
        "The node's proxy still supplies an Authorization header for chatgpt.com. Update its cloud credentials before copying this sign-in."
    );
    let bytes = local_cache()?;
    let remote = SandboxExec::new(sandbox);
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let staging = shell(
        &remote,
        r#"
set -eu
umask 077
home="${CODEX_HOME:-$HOME/.codex}"
case "$home" in /*) ;; *) exit 1 ;; esac
mkdir -p "$home"
auth="$home/auth.json"
owned=$(readlink "$auth" || :)
if [ "$owned" != "$1" ] && { [ -e "$auth" ] || [ -L "$auth" ]; }; then
    printf '%s' manual
    exit 0
fi
if [ "$owned" = "$1" ] && [ -f "$home/$1" ]; then
    hash=$(sha256sum "$home/$1")
    if [ "${hash%% *}" = "$2" ]; then exit 0; fi
fi
mktemp "$home/.tod-cloud-auth.XXXXXXXX"
"#,
        &[MANAGED, &digest],
    )?;
    if staging.is_empty() {
        return Ok(());
    }
    if staging == "manual" {
        bail!(
            "The node already has its own Codex sign-in. Clear that sign-in in the VM before using this computer's cached sign-in."
        );
    }
    ensure!(
        staging.starts_with('/') && !staging.contains(['\n', '\r']),
        "The VM returned an invalid Codex credential path"
    );
    let result = bx
        .upload(url, &staging, &bytes, "0600")
        .map_err(|_| {
            anyhow::anyhow!(
                "Could not upload the cached Codex credential over the Blaxel filesystem API"
            )
        })
        .and_then(|()| {
            shell(
                &remote,
                r#"
set -eu
home=${1%/*}
auth="$home/auth.json"
if [ "$(readlink "$auth" || :)" != "$2" ]; then
    ln -s "$2" "$auth"
fi
chmod 600 "$1"
mv -f "$1" "$home/$2"
"#,
                &[&staging, MANAGED],
            )
        });
    if result.is_err() {
        let _ = shell(&remote, r#"rm -f "$1""#, &[&staging]);
    }
    result.map(|_| ())
}

pub fn clear(root: &Path, node: &str, sandbox: &str) -> Result<()> {
    let _held = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let bx = Sandboxes::load(root)?.blaxel()?;
    let Some(info) = bx.get_waiting_not_ready(sandbox, tod_sandbox::blaxel::NOT_READY_WAIT)? else {
        return Ok(());
    };
    if info.label("tod-kind") != Some("node") || info.label("tod-node") != Some(node) {
        return Ok(());
    }
    shell(
        &SandboxExec::new(sandbox),
        r#"
set -eu
home="${CODEX_HOME:-$HOME/.codex}"
if [ "$(readlink "$home/auth.json" || :)" = "$1" ]; then
    rm -f "$home/auth.json"
fi
rm -f "$home/$1"
"#,
        &[MANAGED],
    )?;
    Ok(())
}

fn shell(remote: &SandboxExec, script: &str, args: &[&str]) -> Result<String> {
    let mut all = vec!["-c", script, "sh"];
    all.extend_from_slice(args);
    let output = remote.output_within(std::time::Duration::from_secs(30), "/", "sh", &all)?;
    ensure!(
        output.status.success(),
        "Could not prepare the managed Codex sign-in in {}",
        remote.name
    );
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_sign_in_contains_no_api_key_or_refresh_token() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"exp":200}"#);
        let cache = json!({"auth_mode":"chatgpt","OPENAI_API_KEY":"never-api","last_refresh":"2026-12-09T00:00:00Z",
            "tokens":{"access_token":format!("header.{payload}.sig"),"id_token":"id","account_id":"ac","refresh_token":"never-refresh"}});
        let input = serde_json::to_vec(&cache).unwrap();
        let bytes = access_only(&input, 100).unwrap();
        let output: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            output["tokens"]["access_token"],
            cache["tokens"]["access_token"]
        );
        assert_eq!(output["tokens"]["refresh_token"], "");
        assert!(output.get("OPENAI_API_KEY").is_none());
        assert!(access_only(&input, 150).is_err());
        assert!(access_only(br#"{"auth_mode":"apikey"}"#, 100).is_err());
    }
}
