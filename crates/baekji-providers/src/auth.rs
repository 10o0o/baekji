use anyhow::{Context, Result, bail};
use baekji_protocol::OAuthConfig;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

const JWT_CLAIM_PATH: &str = "https://api.openai.com/auth";
const OPENAI_SCOPE: &str = "openid profile email offline_access";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthCredentials {
    pub access: String,
    pub refresh: String,
    pub expires_ms: u64,
    pub account_id: String,
}

impl OAuthCredentials {
    pub fn is_expired(&self, skew_ms: u64) -> bool {
        now_ms().saturating_add(skew_ms) >= self.expires_ms
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredAuthFile {
    #[serde(default)]
    pub openai_codex: Option<OAuthCredentials>,
    #[serde(default)]
    pub api_keys: BTreeMap<String, String>,
}

/// Manages secret-only credentials outside the Git repository (`~/.config/baekji/auth.json`, mode 0600).
/// Never touches third-party credential files (`~/.pi/`, `~/.codex/`, `~/.claude/`).
#[derive(Debug, Clone)]
pub struct AuthStore {
    path: PathBuf,
    dotenv: BTreeMap<String, String>,
}

impl AuthStore {
    pub fn default_path() -> PathBuf {
        for var in ["BAEKJI_AUTH_PATH", "AGENT_HARNESS_AUTH_PATH"] {
            if let Ok(custom) = std::env::var(var) {
                let trimmed = custom.trim();
                if !trimmed.is_empty() {
                    return PathBuf::from(trimmed);
                }
            }
        }
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("baekji").join("auth.json")
    }

    fn legacy_default_path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("agent-harness").join("auth.json")
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            dotenv: BTreeMap::new(),
        }
    }

    /// Loads key=value pairs from the nearest `.env` file (cwd or up to 3 parent dirs)
    /// into process-private memory only. Never mutates global env or leaks keys to child bash.
    pub fn with_dotenv_search(mut self, start_dir: &Path) -> Self {
        for dir in start_dir.ancestors().take(4) {
            let candidate = dir.join(".env");
            if candidate.is_file() {
                if let Ok(raw) = fs::read_to_string(&candidate) {
                    self.dotenv = parse_dotenv_contents(&raw);
                }
                break;
            }
        }
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<StoredAuthFile> {
        let read_path = if self.path.exists() {
            self.path.clone()
        } else if self.path == Self::default_path() {
            let legacy = Self::legacy_default_path();
            if legacy.exists() {
                legacy
            } else {
                return Ok(StoredAuthFile::default());
            }
        } else {
            return Ok(StoredAuthFile::default());
        };
        let raw = fs::read_to_string(&read_path)
            .with_context(|| format!("failed to read auth store {}", read_path.display()))?;
        let parsed: StoredAuthFile = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in auth store {}", read_path.display()))?;
        Ok(parsed)
    }

    pub fn save(&self, data: &StoredAuthFile) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let body = serde_json::to_string_pretty(data)?;
        fs::write(&tmp, format!("{body}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn resolve_api_key(&self, provider: &str, env_vars: &[&str]) -> Option<String> {
        if let Some(v) = resolve_api_key_from_env(env_vars) {
            return Some(v);
        }
        for name in env_vars {
            if let Some(val) = self.dotenv.get(*name) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        let stored = self.load().ok()?;
        stored
            .api_keys
            .get(provider)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn set_api_key(&self, provider: &str, key: &str) -> Result<()> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            bail!("API key cannot be empty");
        }
        let mut stored = self.load().unwrap_or_default();
        stored
            .api_keys
            .insert(provider.to_string(), trimmed.to_string());
        self.save(&stored)
    }

    pub fn remove_provider(&self, provider: &str) -> Result<bool> {
        let mut stored = self.load().unwrap_or_default();
        let removed = if provider == "openai-codex" {
            stored.openai_codex.take().is_some()
        } else {
            stored.api_keys.remove(provider).is_some()
        };
        if removed {
            self.save(&stored)?;
        }
        Ok(removed)
    }

    pub fn is_connected(&self, provider: &str) -> bool {
        match provider {
            "openai-codex" => self.load().ok().and_then(|s| s.openai_codex).is_some(),
            "openai" => self
                .resolve_api_key("openai", &["OPENAI_API_KEY"])
                .is_some(),
            "opencode-go" => self
                .resolve_api_key("opencode-go", &["OPENCODE_API_KEY"])
                .is_some(),
            "vercel" | "vercel-ai-gateway" => self
                .resolve_api_key("vercel", &["AI_GATEWAY_API_KEY"])
                .is_some(),
            "openrouter" => self
                .resolve_api_key("openrouter", &["OPENROUTER_API_KEY"])
                .is_some(),
            "anthropic" => self
                .resolve_api_key("anthropic", &["ANTHROPIC_API_KEY"])
                .is_some(),
            "local" => true,
            _ => false,
        }
    }
}

fn parse_dotenv_contents(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let without_export = trimmed.strip_prefix("export ").unwrap_or(trimmed).trim();
        let Some((k, v)) = without_export.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        }
        if !val.is_empty() {
            map.insert(key.to_string(), val.to_string());
        }
    }
    map
}

pub fn resolve_api_key_from_env(env_vars: &[&str]) -> Option<String> {
    for name in env_vars {
        if let Ok(val) = std::env::var(name) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiLoginMethod {
    BrowserPkce,
    DeviceCode,
}

#[derive(Debug, Clone)]
pub struct OpenAiPkceClient {
    http: reqwest::Client,
    cfg: OAuthConfig,
    store: AuthStore,
}

impl OpenAiPkceClient {
    pub fn new(cfg: OAuthConfig, store: AuthStore) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("reqwest client");
        Self { http, cfg, store }
    }

    pub fn redirect_uri(&self) -> String {
        format!(
            "http://localhost:{}/auth/callback",
            self.cfg.openai_callback_port
        )
    }

    /// Generates PKCE verifier/challenge and official OpenAI authorization URL.
    pub fn build_authorize_url(&self) -> (String, String, String) {
        let mut verifier_bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut verifier_bytes);
        let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);

        let digest = Sha256::digest(verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(digest);

        let mut state_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut state_bytes);
        let state = hex_encode(&state_bytes);

        let mut url = Url::parse(&format!(
            "{}/oauth/authorize",
            self.cfg.openai_auth_base_url.trim_end_matches('/')
        ))
        .expect("valid auth_base_url");
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.cfg.openai_client_id)
            .append_pair("redirect_uri", &self.redirect_uri())
            .append_pair("scope", OPENAI_SCOPE)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("id_token_add_organizations", "true")
            .append_pair("codex_cli_simplified_flow", "true")
            .append_pair("originator", "baekji");
        (verifier, state, url.to_string())
    }

    /// Interactive browser PKCE flow using local callback server on `127.0.0.1:1455`.
    pub async fn login_browser(&self) -> Result<OAuthCredentials> {
        let (verifier, expected_state, auth_url) = self.build_authorize_url();
        let bind_addr = format!(
            "{}:{}",
            self.cfg.openai_callback_host, self.cfg.openai_callback_port
        );
        let listener = TcpListener::bind(&bind_addr)
            .await
            .with_context(|| format!("failed to bind OAuth callback server at {bind_addr}"))?;

        eprintln!("\nOpenAI PKCE 로그인 URL을 브라우저에서 열어 인증하세요:\n{auth_url}\n");
        let _ = open_browser_best_effort(&auth_url);

        let (mut stream, _) = tokio::time::timeout(Duration::from_secs(300), listener.accept())
            .await
            .context("OAuth callback timed out after 5 minutes")??;

        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).await?;
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let req_line = req_str.lines().next().unwrap_or("");
        let path_part = req_line.split_whitespace().nth(1).unwrap_or("/");
        let full = Url::parse(&format!("http://localhost{path_part}"))?;

        let mut code = None;
        let mut state = None;
        for (k, v) in full.query_pairs() {
            if k == "code" {
                code = Some(v.into_owned());
            } else if k == "state" {
                state = Some(v.into_owned());
            }
        }

        let html = "<html><body><h2>Baekji OAuth login complete.</h2><p>You may close this tab.</p></body></html>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = stream.write_all(resp.as_bytes()).await;

        if state.as_deref() != Some(expected_state.as_str()) {
            bail!("OAuth state mismatch; aborting login");
        }
        let code = code.context("missing authorization code in callback")?;
        let creds = self
            .exchange_code(&code, &verifier, &self.redirect_uri())
            .await?;
        self.persist_openai_creds(&creds)?;
        Ok(creds)
    }

    /// Headless Device Code flow (`https://auth.openai.com/codex/device`).
    pub async fn login_device_code(&self) -> Result<OAuthCredentials> {
        let base = self.cfg.openai_auth_base_url.trim_end_matches('/');
        let start_url = format!("{base}/api/accounts/deviceauth/usercode");
        let resp = self
            .http
            .post(&start_url)
            .json(&serde_json::json!({ "client_id": self.cfg.openai_client_id }))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            bail!("device code request failed ({status}): {text}");
        }
        let start_json: serde_json::Value = resp.json().await?;
        let device_auth_id = start_json["device_auth_id"]
            .as_str()
            .context("missing device_auth_id")?
            .to_string();
        let user_code = start_json["user_code"]
            .as_str()
            .context("missing user_code")?
            .to_string();
        let interval = start_json["interval"]
            .as_u64()
            .or_else(|| start_json["interval"].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(5)
            .max(1);

        eprintln!(
            "\nOpenAI Device Code 로그인:\n  URL : {base}/codex/device\n  CODE: {user_code}\n"
        );

        let poll_url = format!("{base}/api/accounts/deviceauth/token");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15 * 60);
        let mut sleep_sec = interval;
        loop {
            if tokio::time::Instant::now() >= deadline {
                bail!("device code login expired");
            }
            tokio::time::sleep(Duration::from_secs(sleep_sec)).await;
            let poll = self
                .http
                .post(&poll_url)
                .json(&serde_json::json!({
                    "device_auth_id": device_auth_id,
                    "user_code": user_code,
                }))
                .send()
                .await?;
            if poll.status().is_success() {
                let body: serde_json::Value = poll.json().await?;
                let code = body["authorization_code"]
                    .as_str()
                    .context("missing authorization_code")?;
                let verifier = body["code_verifier"]
                    .as_str()
                    .context("missing code_verifier")?;
                let redirect = format!("{base}/deviceauth/callback");
                let creds = self.exchange_code(code, verifier, &redirect).await?;
                self.persist_openai_creds(&creds)?;
                return Ok(creds);
            }
            let status = poll.status().as_u16();
            if status == 403 || status == 404 {
                continue;
            }
            let body = poll.text().await.unwrap_or_default();
            if body.contains("deviceauth_authorization_pending") {
                continue;
            }
            if body.contains("slow_down") {
                sleep_sec = (sleep_sec + 2).min(15);
                continue;
            }
            bail!("device auth polling failed ({status}): {body}");
        }
    }

    /// Loads active OpenAI OAuth credentials from our own `auth.json` and auto-refreshes if expiring.
    pub async fn get_valid_credentials(&self) -> Result<OAuthCredentials> {
        let mut file = self.store.load()?;
        let creds = file.openai_codex.clone().context(
            "OpenAI OAuth credentials not found. Run `baekji login openai` in a terminal to sign in.",
        )?;
        if !creds.is_expired(60_000) {
            return Ok(creds);
        }
        let refreshed = self.refresh_token(&creds.refresh).await?;
        file.openai_codex = Some(refreshed.clone());
        self.store.save(&file)?;
        Ok(refreshed)
    }

    async fn exchange_code(
        &self,
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<OAuthCredentials> {
        let token_url = format!(
            "{}/oauth/token",
            self.cfg.openai_auth_base_url.trim_end_matches('/')
        );
        let resp = self
            .http
            .post(&token_url)
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", self.cfg.openai_client_id.as_str()),
                ("code", code),
                ("code_verifier", verifier),
                ("redirect_uri", redirect_uri),
            ])
            .send()
            .await?;
        parse_token_response(resp).await
    }

    pub async fn refresh_token(&self, refresh_token: &str) -> Result<OAuthCredentials> {
        let token_url = format!(
            "{}/oauth/token",
            self.cfg.openai_auth_base_url.trim_end_matches('/')
        );
        let resp = self
            .http
            .post(&token_url)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
                ("client_id", self.cfg.openai_client_id.as_str()),
            ])
            .send()
            .await?;
        parse_token_response(resp).await
    }

    fn persist_openai_creds(&self, creds: &OAuthCredentials) -> Result<()> {
        let mut file = self.store.load().unwrap_or_default();
        file.openai_codex = Some(creds.clone());
        self.store.save(&file)
    }
}

async fn parse_token_response(resp: reqwest::Response) -> Result<OAuthCredentials> {
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("OpenAI token endpoint failed ({status}): {body}");
    }
    let json: serde_json::Value = resp.json().await?;
    let access = json["access_token"]
        .as_str()
        .context("missing access_token")?
        .to_string();
    let refresh = json["refresh_token"]
        .as_str()
        .context("missing refresh_token")?
        .to_string();
    let expires_in = json["expires_in"].as_u64().context("missing expires_in")?;
    let account_id = extract_chatgpt_account_id(&access)?;
    Ok(OAuthCredentials {
        access,
        refresh,
        expires_ms: now_ms().saturating_add(expires_in * 1000),
        account_id,
    })
}

pub fn extract_chatgpt_account_id(jwt: &str) -> Result<String> {
    let mut parts = jwt.split('.');
    let _header = parts.next().context("malformed JWT")?;
    let payload_b64 = parts.next().context("malformed JWT payload")?;
    let decoded = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(payload_b64))
        .context("failed to base64-decode JWT payload")?;
    let val: serde_json::Value = serde_json::from_slice(&decoded)?;
    let id = val
        .get(JWT_CLAIM_PATH)
        .and_then(|v| v.get("chatgpt_account_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .context("missing chatgpt_account_id claim in OpenAI OAuth JWT")?;
    Ok(id.to_string())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn open_browser_best_effort(url: &str) -> Result<()> {
    #[cfg(target_os = "linux")]
    let cmd = "xdg-open";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(target_os = "windows")]
    let cmd = "cmd";
    let mut c = std::process::Command::new(cmd);
    #[cfg(target_os = "windows")]
    c.args(["/C", "start", url]);
    #[cfg(not(target_os = "windows"))]
    c.arg(url);
    let _ = c
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_account_id_from_jwt_payload() {
        let payload = serde_json::json!({
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct_test_12345"
            }
        });
        let b64 = URL_SAFE_NO_PAD.encode(payload.to_string().as_bytes());
        let fake_jwt = format!("eyJhbGciOiJub25lIn0.{b64}.sig");
        assert_eq!(
            extract_chatgpt_account_id(&fake_jwt).unwrap(),
            "acct_test_12345"
        );
    }

    #[test]
    fn saves_auth_store_with_0600_permissions() {
        let tmp = tempfile::tempdir().unwrap();
        let store = AuthStore::new(tmp.path().join("auth.json"));
        let mut data = StoredAuthFile::default();
        data.api_keys
            .insert("opencode-go".into(), "test-placeholder".into());
        store.save(&data).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(
            loaded.api_keys.get("opencode-go").unwrap(),
            "test-placeholder"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn resolves_api_key_from_local_dotenv_without_mutating_process_env() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(
            tmp.path().join(".env"),
            "# comment\nexport AH_TEST_GO_KEY=\"demo-go-token\"\nAH_TEST_VERCEL_KEY='demo-vercel'\n",
        )
        .unwrap();
        let store = AuthStore::new(tmp.path().join("auth.json")).with_dotenv_search(tmp.path());
        assert_eq!(
            store
                .resolve_api_key("opencode-go", &["AH_TEST_GO_KEY"])
                .as_deref(),
            Some("demo-go-token")
        );
        assert_eq!(
            store
                .resolve_api_key("vercel", &["AH_TEST_VERCEL_KEY"])
                .as_deref(),
            Some("demo-vercel")
        );
        assert!(std::env::var("AH_TEST_GO_KEY").is_err());
    }
}
