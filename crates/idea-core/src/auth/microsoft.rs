//! Microsoft → Xbox Live → Minecraft authentication (replaces MSAL + `@xmcl/user`).

use super::secret::{read_protected, write_protected};
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;

pub const CLIENT_ID: &str = "f930789e-31a6-4b74-9ef3-cb3939f7f0dd";
pub const AUTHORITY: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0";
pub const REDIRECT_URI: &str = "http://localhost:25555/auth";
pub const PORT: u16 = 25555;
pub const SCOPES: &str = "XboxLive.signin offline_access";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MinecraftAccount {
    pub id: String,
    pub username: String,
    pub minecraft_access_token: String,
    pub expires_in: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub xbox_xuid: String,
    #[serde(default)]
    pub xbox_uhs: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microsoft_home_account_id: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
}

/// Microsoft session handling with refresh tokens stored via DPAPI.
pub struct MicrosoftAuth {
    token_file: PathBuf,
    lock: Mutex<()>,
}

fn random_urlsafe(bytes: usize) -> String {
    let data: Vec<u8> = (0..bytes).map(|_| rand::random::<u8>()).collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

pub struct LoginRequest {
    pub url: String,
    verifier: String,
    state: String,
}

impl MicrosoftAuth {
    pub fn new(token_file: PathBuf) -> Self {
        Self { token_file, lock: Mutex::new(()) }
    }

    pub fn login_request(&self) -> LoginRequest {
        let verifier = random_urlsafe(48);
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let state = random_urlsafe(16);
        let url = url::Url::parse_with_params(
            &format!("{AUTHORITY}/authorize"),
            &[
                ("client_id", CLIENT_ID),
                ("response_type", "code"),
                ("redirect_uri", REDIRECT_URI),
                ("response_mode", "query"),
                ("scope", SCOPES),
                ("prompt", "select_account"),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("state", &state),
            ],
        )
        .expect("valid authorize url")
        .to_string();
        LoginRequest { url, verifier, state }
    }

    /// Full interactive login: opens the browser, waits for the redirect on
    /// localhost:25555 and exchanges the code.
    pub async fn login(&self, open: &(dyn Fn(&str) -> Result<()> + Send + Sync)) -> Result<MinecraftAccount> {
        let request = self.login_request();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", PORT))
            .await
            .with_context(|| format!("無法啟動登入回呼伺服器（連接埠 {PORT} 可能被占用）"))?;
        log::info!("OAuth server running on {PORT}");
        open(&request.url)?;
        let code = tokio::time::timeout(Duration::from_secs(300), wait_for_code(&listener, &request.state))
            .await
            .map_err(|_| anyhow!("登入逾時，請重試"))??;
        drop(listener);
        let _guard = self.lock.lock().await;
        let token = self
            .token_request(&[
                ("client_id", CLIENT_ID),
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", REDIRECT_URI),
                ("scope", SCOPES),
                ("code_verifier", &request.verifier),
            ])
            .await?;
        let home = uuid::Uuid::new_v4().to_string();
        let account = to_minecraft(&token.access_token, Some(home.clone())).await?;
        if let Some(refresh) = token.refresh_token {
            self.store_refresh(&home, Some(&refresh)).await?;
        }
        Ok(account)
    }

    pub async fn refresh(&self, account: &MinecraftAccount) -> Result<MinecraftAccount> {
        let _guard = self.lock.lock().await;
        let home = account
            .microsoft_home_account_id
            .clone()
            .ok_or_else(|| anyhow!("此帳號需重新登入一次，才能啟用自動更新授權"))?;
        let tokens = self.read_tokens().await?;
        let refresh = tokens.get(&home).ok_or_else(|| anyhow!("Microsoft 授權快取已失效，請重新登入"))?;
        let token = self
            .token_request(&[
                ("client_id", CLIENT_ID),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("scope", SCOPES),
            ])
            .await?;
        if let Some(new_refresh) = &token.refresh_token {
            self.store_refresh(&home, Some(new_refresh)).await?;
        }
        let renewed = to_minecraft(&token.access_token, Some(home)).await?;
        if renewed.id != account.id {
            bail!("Renewed Minecraft account does not match the selected account");
        }
        Ok(MinecraftAccount { avatar: account.avatar.clone(), ..renewed })
    }

    pub async fn forget(&self, home: &str) -> Result<()> {
        let _guard = self.lock.lock().await;
        self.store_refresh(home, None).await
    }

    async fn token_request(&self, form: &[(&str, &str)]) -> Result<TokenResponse> {
        let response = crate::http::client()
            .post(format!("{AUTHORITY}/token"))
            .form(form)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("無法連線至 Microsoft")?;
        if !response.status().is_success() {
            let body: Value = response.json().await.unwrap_or(Value::Null);
            let description = body.get("error_description").and_then(Value::as_str).unwrap_or("未知錯誤");
            bail!("Microsoft 授權失敗：{}", description.lines().next().unwrap_or(description));
        }
        Ok(response.json().await?)
    }

    async fn read_tokens(&self) -> Result<HashMap<String, String>> {
        match read_protected(&self.token_file).await? {
            Some(data) => Ok(serde_json::from_slice(&data).unwrap_or_default()),
            None => Ok(HashMap::new()),
        }
    }

    async fn store_refresh(&self, home: &str, refresh: Option<&str>) -> Result<()> {
        let mut tokens = self.read_tokens().await.unwrap_or_default();
        match refresh {
            Some(token) => {
                tokens.insert(home.to_string(), token.to_string());
            }
            None => {
                tokens.remove(home);
            }
        }
        write_protected(&self.token_file, &serde_json::to_vec(&tokens)?).await
    }
}

const SUCCESS_PAGE: &str = "<html><body><h2>Minecraft login success. You can close this window.</h2></body></html>";

async fn wait_for_code(listener: &tokio::net::TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut buffer = vec![0u8; 8192];
        let read = socket.read(&mut buffer).await.unwrap_or(0);
        let request = String::from_utf8_lossy(&buffer[..read]);
        let target = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
        let parsed = url::Url::parse(&format!("http://localhost{target}"))?;
        if parsed.path() != "/auth" {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            continue;
        }
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        let (status, body, result) = if params.get("state").map(String::as_str) != Some(state) {
            ("400 Bad Request", "<html><body><h2>Invalid login state.</h2></body></html>", Err(anyhow!("登入狀態驗證失敗")))
        } else if let Some(code) = params.get("code") {
            ("200 OK", SUCCESS_PAGE, Ok(code.clone()))
        } else {
            let error = params
                .get("error_description")
                .or_else(|| params.get("error"))
                .cloned()
                .unwrap_or_else(|| "No authorization code".into());
            ("400 Bad Request", "<html><body><h2>Login failed. You can close this window.</h2></body></html>", Err(anyhow!(error)))
        };
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
        return result;
    }
}

async fn post_json(url: &str, body: Value) -> Result<reqwest::Response> {
    Ok(crate::http::client()
        .post(url)
        .header("Accept", "application/json")
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await?)
}

fn xsts_error(body: &Value) -> String {
    match body.get("XErr").and_then(Value::as_u64) {
        Some(2148916233) => "此 Microsoft 帳號沒有 Xbox 帳戶，請先至 Xbox 官網建立".into(),
        Some(2148916235) => "Xbox Live 在您所在的地區無法使用".into(),
        Some(2148916236 | 2148916237) => "此帳號需要在 Xbox 網站完成成人驗證".into(),
        Some(2148916238) => "未成年帳號需由家長加入 Microsoft 家庭群組後才能登入".into(),
        _ => "Xbox Live 授權失敗".into(),
    }
}

async fn xsts(user_token: &str, relying_party: &str) -> Result<Value> {
    let response = post_json(
        "https://xsts.auth.xboxlive.com/xsts/authorize",
        json!({
            "Properties": {"SandboxId": "RETAIL", "UserTokens": [user_token]},
            "RelyingParty": relying_party,
            "TokenType": "JWT"
        }),
    )
    .await?;
    let status = response.status();
    let body: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!(xsts_error(&body));
    }
    Ok(body)
}

/// Exchanges a Microsoft access token for a Minecraft session and profile.
pub async fn to_minecraft(ms_access_token: &str, home: Option<String>) -> Result<MinecraftAccount> {
    let user = post_json(
        "https://user.auth.xboxlive.com/user/authenticate",
        json!({
            "Properties": {"AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": format!("d={ms_access_token}")},
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }),
    )
    .await?;
    if !user.status().is_success() {
        bail!("Xbox Live 驗證失敗（HTTP {}）", user.status().as_u16());
    }
    let user: Value = user.json().await?;
    let user_token = user.get("Token").and_then(Value::as_str).ok_or_else(|| anyhow!("Xbox Live 回應缺少 Token"))?;

    let mc_xsts = xsts(user_token, "rp://api.minecraftservices.com/").await?;
    let xsts_token = mc_xsts.get("Token").and_then(Value::as_str).ok_or_else(|| anyhow!("XSTS 回應缺少 Token"))?;
    let uhs = mc_xsts
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("XSTS 回應缺少 uhs"))?
        .to_string();
    // The Xbox relying party exposes the XUID; best effort.
    let xuid = match xsts(user_token, "http://xboxlive.com").await {
        Ok(body) => body.pointer("/DisplayClaims/xui/0/xid").and_then(Value::as_str).map(String::from),
        Err(_) => None,
    };

    let login = post_json(
        "https://api.minecraftservices.com/authentication/login_with_xbox",
        json!({"identityToken": format!("XBL3.0 x={uhs};{xsts_token}")}),
    )
    .await?;
    if !login.status().is_success() {
        bail!("Minecraft 登入失敗（HTTP {}）", login.status().as_u16());
    }
    let login: Value = login.json().await?;
    let access_token = login
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Minecraft 回應缺少 access_token"))?
        .to_string();
    let expires_in = login.get("expires_in").and_then(Value::as_i64).unwrap_or(86400);

    let profile = crate::http::client()
        .get("https://api.minecraftservices.com/minecraft/profile")
        .bearer_auth(&access_token)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    if profile.status().as_u16() == 404 {
        bail!("此帳號尚未擁有 Minecraft: Java Edition");
    }
    if !profile.status().is_success() {
        bail!("Unable to get Minecraft profile");
    }
    let profile: Value = profile.json().await?;
    let id = profile.get("id").and_then(Value::as_str).ok_or_else(|| anyhow!("Minecraft profile 缺少 id"))?.to_string();
    let username = profile.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
    Ok(MinecraftAccount {
        xbox_xuid: xuid.unwrap_or_else(|| id.clone()),
        id,
        username,
        minecraft_access_token: access_token,
        expires_in,
        expires_at: Some(crate::util::now_ms() + expires_in * 1000),
        xbox_uhs: uhs,
        avatar: None,
        microsoft_home_account_id: home,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_pkce_login_url() {
        let auth = MicrosoftAuth::new(std::env::temp_dir().join("x"));
        let request = auth.login_request();
        let url = url::Url::parse(&request.url).unwrap();
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], CLIENT_ID);
        assert_eq!(params["redirect_uri"], REDIRECT_URI);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["state"], request.state);
        assert!(request.verifier.len() >= 43);
    }

    #[tokio::test]
    async fn callback_server_extracts_code() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = tokio::spawn(async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(b"GET /favicon.ico HTTP/1.1\r\n\r\n").await.unwrap();
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(b"GET /auth?code=abc&state=xyz HTTP/1.1\r\n\r\n").await.unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        });
        let code = wait_for_code(&listener, "xyz").await.unwrap();
        assert_eq!(code, "abc");
        assert!(client.await.unwrap().contains("200 OK"));
    }
}
