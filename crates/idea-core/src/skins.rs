//! Skins and capes of the selected account, plus a local collection of looks
//! (a skin, its arm model and a cape) to switch between.
//!
//! Only [`SkinService::apply`] changes the account, and only what differs, so
//! that Mojang's rate limit is not used up. Requests are never repeated
//! automatically: many failed ones can get an account suspended for a while.
//! The access token goes into the request header and nowhere else.

use crate::auth::microsoft::MinecraftAccount;
use crate::auth::AccountManager;
use crate::logs::Logs;
use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const API: &str = "https://api.minecraftservices.com";
const TEXTURES: &str = "https://textures.minecraft.net";
const MAX_SKIN: usize = 1024 * 1024;
const MAX_LOOKS: usize = 500;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkinVariant {
    /// 4 pixel wide arms.
    #[default]
    Classic,
    /// 3 pixel wide arms.
    Slim,
}

impl SkinVariant {
    fn as_str(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Slim => "slim",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cape {
    pub id: String,
    pub name: String,
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkinProfile {
    pub account_id: String,
    pub username: String,
    pub variant: SkinVariant,
    /// Texture id of the skin in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub capes: Vec<Cape>,
}

/// What a look does with the cape.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", tag = "mode")]
pub enum CapeChoice {
    /// Leave the cape as it is.
    #[default]
    Keep,
    Hide,
    Show { id: String, name: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Look {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub variant: SkinVariant,
    #[serde(default)]
    pub cape: CapeChoice,
    /// Texture id Mojang gave this skin, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LookView {
    #[serde(flatten)]
    pub look: Look,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateLookPayload {
    pub id: String,
    pub name: String,
    pub variant: SkinVariant,
    pub cape: CapeChoice,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyLookPayload {
    pub id: String,
    /// Account the user was looking at.
    pub account_id: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub profile: SkinProfile,
    /// Name under which the replaced skin was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub saved_previous: Option<String>,
    /// The skin changed but the cape did not.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cape_error: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LooksFile {
    #[serde(default)]
    looks: Vec<Look>,
}

#[derive(Debug, Deserialize)]
struct RawTexture {
    id: String,
    state: String,
    url: String,
    #[serde(default)]
    variant: String,
    #[serde(default)]
    alias: String,
}

#[derive(Debug, Deserialize)]
struct RawProfile {
    id: String,
    name: String,
    #[serde(default)]
    skins: Vec<RawTexture>,
    #[serde(default)]
    capes: Vec<RawTexture>,
}

impl RawProfile {
    fn skin(&self) -> Option<&RawTexture> {
        self.skins.iter().find(|s| s.state == "ACTIVE")
    }
    fn variant(&self) -> SkinVariant {
        match self.skin() {
            Some(s) if s.variant.eq_ignore_ascii_case("slim") => SkinVariant::Slim,
            _ => SkinVariant::Classic,
        }
    }
    fn texture(&self) -> Option<String> {
        self.skin().and_then(|s| texture_id(&s.url))
    }
    fn cape(&self) -> Option<&str> {
        self.capes.iter().find(|c| c.state == "ACTIVE").map(|c| c.id.as_str())
    }
}

/// `http://textures.minecraft.net/texture/<hash>` → `<hash>`.
fn texture_id(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let id = url.path().strip_prefix("/texture/")?;
    (url.host_str() == Some("textures.minecraft.net")
        && (32..=80).contains(&id.len())
        && id.chars().all(|c| c.is_ascii_hexdigit()))
    .then(|| id.to_string())
}

fn data_url(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

/// Accepts what Minecraft accepts: a readable 64×64 or old 64×32 PNG.
pub fn validate_skin(data: &[u8]) -> Result<()> {
    if data.len() > MAX_SKIN {
        bail!("皮膚檔案太大");
    }
    let mut reader =
        png::Decoder::new(std::io::Cursor::new(data)).read_info().map_err(|_| anyhow!("皮膚必須是有效的 PNG 圖片"))?;
    let size = reader.info().size();
    if !matches!(size, (64, 64) | (64, 32)) {
        bail!("皮膚必須是 64×64 或 64×32 像素，這張圖片是 {}×{}", size.0, size.1);
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(|| anyhow!("皮膚必須是有效的 PNG 圖片"))?];
    reader.next_frame(&mut pixels).map_err(|_| anyhow!("皮膚必須是有效的 PNG 圖片"))?;
    Ok(())
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 || name.chars().any(char::is_control) {
        bail!("請輸入 1–60 字的造型名稱");
    }
    Ok(name.to_string())
}

#[derive(Clone)]
pub struct SkinService {
    directory: PathBuf,
    accounts: AccountManager,
    logs: Logs,
    api: String,
    textures: String,
    /// Capes and skins never change under the same texture id.
    images: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl SkinService {
    pub fn new(directory: PathBuf, accounts: AccountManager, logs: Logs) -> Self {
        Self {
            directory,
            accounts,
            logs,
            api: API.into(),
            textures: TEXTURES.into(),
            images: Arc::default(),
            lock: Arc::default(),
        }
    }

    // ---------------------------------------------------------- account --

    async fn account(&self) -> Result<Option<MinecraftAccount>> {
        self.accounts.valid_selected().await.context("帳號登入已過期，請重新登入")
    }

    async fn request(&self, account: &MinecraftAccount, build: impl FnOnce(&reqwest::Client) -> reqwest::RequestBuilder) -> Result<RawProfile> {
        let response = build(crate::http::no_redirect_client())
            .bearer_auth(&account.minecraft_access_token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| anyhow!("無法連線至 Minecraft 服務，請檢查網路"))?;
        let status = response.status().as_u16();
        if response.status().is_success() {
            return response.json().await.map_err(|_| anyhow!("Minecraft 服務的回應格式不正確"));
        }
        let body: Value = response.json().await.unwrap_or(Value::Null);
        let detail = body.get("errorMessage").and_then(Value::as_str).unwrap_or_default();
        self.logs.warn(format!("Minecraft 服務回應 HTTP {status} {detail}"), "造型");
        match status {
            401 => bail!("帳號登入已失效，請重新登入"),
            403 => bail!("Minecraft 服務拒絕了這個要求"),
            404 => bail!("此帳號尚未擁有 Minecraft: Java Edition"),
            429 => bail!("更換太頻繁，請過幾分鐘再試"),
            400 if detail.contains("does not own cape") => bail!("這個帳號沒有這件披風"),
            _ => bail!("Minecraft 服務無法完成要求（HTTP {status}）"),
        }
    }

    async fn texture(&self, id: &str) -> Result<Vec<u8>> {
        if let Some(data) = self.images.lock().unwrap().get(id) {
            return Ok(data.clone());
        }
        let url = format!("{}/texture/{id}", self.textures);
        let data = crate::http::get_bytes(&url, None, Duration::from_secs(20)).await?;
        if data.len() > MAX_SKIN || !data.starts_with(&[137, 80, 78, 71]) {
            bail!("材質格式不正確");
        }
        self.images.lock().unwrap().insert(id.to_string(), data.clone());
        Ok(data)
    }

    async fn view(&self, raw: RawProfile) -> SkinProfile {
        let image = |url: String| async move {
            self.texture(&texture_id(&url)?).await.ok().map(|d| data_url(&d))
        };
        let skin = async {
            match raw.skin() {
                Some(s) => image(s.url.clone()).await,
                None => None,
            }
        };
        let capes = futures::future::join_all(raw.capes.iter().map(|c| async {
            Cape { id: c.id.clone(), name: c.alias.clone(), active: c.state == "ACTIVE", image: image(c.url.clone()).await }
        }));
        let (skin, capes) = tokio::join!(skin, capes);
        SkinProfile { account_id: raw.id.clone(), username: raw.name.clone(), variant: raw.variant(), texture: raw.texture(), image: skin, capes }
    }

    async fn fetch(&self, account: &MinecraftAccount) -> Result<RawProfile> {
        self.request(account, |c| c.get(format!("{}/minecraft/profile", self.api))).await
    }

    /// Current skin and capes; `None` when nobody is signed in.
    pub async fn profile(&self) -> Result<Option<SkinProfile>> {
        let Some(account) = self.account().await? else { return Ok(None) };
        let raw = self.fetch(&account).await?;
        Ok(Some(self.view(raw).await))
    }

    // ------------------------------------------------------- collection --

    fn file(&self) -> PathBuf {
        self.directory.join("looks.json")
    }
    fn image_path(&self, id: &str) -> PathBuf {
        self.directory.join(format!("{id}.png"))
    }

    async fn read(&self) -> Result<Vec<Look>> {
        match tokio::fs::read(self.file()).await {
            Ok(data) => {
                let file: LooksFile = serde_json::from_slice(&data).context("造型收藏的資料檔已損壞")?;
                // Ids become file names.
                Ok(file.looks.into_iter().filter(|l| uuid::Uuid::parse_str(&l.id).is_ok()).collect())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(e).context("無法讀取造型收藏"),
        }
    }

    async fn write(&self, looks: Vec<Look>) -> Result<()> {
        crate::util::write_atomic(&self.file(), &serde_json::to_vec_pretty(&LooksFile { looks })?).await
    }

    async fn add(&self, looks: &mut Vec<Look>, name: &str, png: &[u8], variant: SkinVariant, texture: Option<String>) -> Result<Look> {
        validate_skin(png)?;
        if looks.len() >= MAX_LOOKS {
            bail!("造型收藏已滿，請先刪除一些");
        }
        let look = Look {
            id: uuid::Uuid::new_v4().to_string(),
            name: clean_name(name)?,
            variant,
            cape: CapeChoice::Keep,
            texture,
            created_at: crate::util::now_ms(),
        };
        crate::util::write_atomic(&self.image_path(&look.id), png).await?;
        looks.insert(0, look.clone());
        self.write(looks.clone()).await?;
        Ok(look)
    }

    pub async fn looks(&self) -> Result<Vec<LookView>> {
        let mut out = vec![];
        for look in self.read().await? {
            let image = tokio::fs::read(self.image_path(&look.id)).await.ok().map(|d| data_url(&d));
            out.push(LookView { look, image });
        }
        Ok(out)
    }

    pub async fn import(&self, path: &Path) -> Result<Look> {
        if tokio::fs::metadata(path).await?.len() > MAX_SKIN as u64 {
            bail!("皮膚檔案太大");
        }
        let data = tokio::fs::read(path).await?;
        let stem: String = path.file_stem().unwrap_or_default().to_string_lossy().chars().take(60).collect();
        let _guard = self.lock.lock().await;
        let variant = guess_variant(&data);
        self.add(&mut self.read().await?, if stem.trim().is_empty() { "新造型" } else { &stem }, &data, variant, None).await
    }

    /// Keeps the skin in use as a look, unless it already is one.
    pub async fn save_current(&self) -> Result<Look> {
        let _guard = self.lock.lock().await;
        let account = self.account().await?.ok_or_else(|| anyhow!("請先登入 Minecraft 帳號"))?;
        let raw = self.fetch(&account).await?;
        let mut looks = self.read().await?;
        let name: String = format!("{} 的造型", raw.name);
        match self.keep(&raw, &mut looks, &name).await? {
            Some(look) => Ok(look),
            None => bail!("目前的造型已經在收藏裡"),
        }
    }

    async fn keep(&self, raw: &RawProfile, looks: &mut Vec<Look>, name: &str) -> Result<Option<Look>> {
        let Some(texture) = raw.texture() else { return Ok(None) };
        if looks.iter().any(|l| l.texture.as_ref() == Some(&texture) && l.variant == raw.variant()) {
            return Ok(None);
        }
        let data = self.texture(&texture).await?;
        self.add(looks, name, &data, raw.variant(), Some(texture)).await.map(Some)
    }

    pub async fn update(&self, payload: UpdateLookPayload) -> Result<()> {
        let _guard = self.lock.lock().await;
        let mut looks = self.read().await?;
        let look = looks.iter_mut().find(|l| l.id == payload.id).ok_or_else(|| anyhow!("找不到這個造型"))?;
        look.name = clean_name(&payload.name)?;
        look.variant = payload.variant;
        look.cape = payload.cape;
        self.write(looks).await
    }

    /// Removes a look; its image goes to the recycle bin.
    pub async fn delete(&self, id: &str) -> Result<()> {
        let _guard = self.lock.lock().await;
        let mut looks = self.read().await?;
        let index = looks.iter().position(|l| l.id == id).ok_or_else(|| anyhow!("找不到這個造型"))?;
        looks.remove(index);
        let image = self.image_path(id);
        if image.exists() {
            tokio::task::spawn_blocking(move || trash::delete(&image).map_err(|e| anyhow!("無法移到資源回收筒：{e}")))
                .await??;
        }
        self.write(looks).await
    }

    // ------------------------------------------------------------ apply --

    /// Puts a look on the selected account.
    pub async fn apply(&self, payload: ApplyLookPayload) -> Result<ApplyResult> {
        let _guard = self.lock.lock().await;
        let account = self.account().await?.ok_or_else(|| anyhow!("請先登入 Minecraft 帳號"))?;
        let mut looks = self.read().await?;
        let look = looks.iter().find(|l| l.id == payload.id).cloned().ok_or_else(|| anyhow!("找不到這個造型"))?;
        let mut raw = self.fetch(&account).await?;
        if raw.id != payload.account_id {
            bail!("選取的帳號已經改變，請重新確認後再套用");
        }
        if let CapeChoice::Show { id, .. } = &look.cape {
            if !raw.capes.iter().any(|c| c.id == *id) {
                bail!("這個帳號沒有造型指定的披風，請先修改造型");
            }
        }
        let mut saved_previous = None;
        if look.texture.is_none() || look.texture != raw.texture() || look.variant != raw.variant() {
            let png = tokio::fs::read(self.image_path(&look.id)).await.context("找不到造型的圖片")?;
            validate_skin(&png)?;
            saved_previous = self
                .keep(&raw, &mut looks, &format!("{} 之前的造型", raw.name))
                .await
                .context("無法先保存目前的造型，所以沒有更換")?
                .map(|l| l.name);
            let (body, content_type) = skin_form(&png, look.variant);
            raw = self
                .request(&account, |c| {
                    c.post(format!("{}/minecraft/profile/skins", self.api)).header("Content-Type", content_type).body(body)
                })
                .await?;
            self.logs.info(format!("已更換皮膚：{}", look.name), "造型");
            if let Some(entry) = looks.iter_mut().find(|l| l.id == look.id) {
                entry.texture = raw.texture();
            }
            self.write(looks).await?;
        }
        let url = format!("{}/minecraft/profile/capes/active", self.api);
        let changed = match &look.cape {
            CapeChoice::Show { id, .. } if raw.cape() != Some(id) => {
                Some(self.request(&account, |c| c.put(url).json(&json!({ "capeId": id }))).await)
            }
            CapeChoice::Hide if raw.cape().is_some() => Some(self.request(&account, |c| c.delete(url)).await),
            _ => None,
        };
        let mut cape_error = None;
        match changed {
            Some(Ok(profile)) => raw = profile,
            Some(Err(error)) => cape_error = Some(error.to_string()),
            None => {}
        }
        Ok(ApplyResult { profile: self.view(raw).await, saved_previous, cape_error })
    }
}

/// Slim skins leave the fourth pixel column of the arms transparent.
fn guess_variant(data: &[u8]) -> SkinVariant {
    let read = || -> Option<SkinVariant> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
        decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
        let mut reader = decoder.read_info().ok()?;
        let mut pixels = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut pixels).ok()?;
        if (info.width, info.height) != (64, 64) {
            return None;
        }
        let channels = info.color_type.samples();
        let alpha = |x: usize, y: usize| pixels[y * info.line_size + x * channels + channels - 1];
        (20..32).all(|y| alpha(54, y) == 0 && alpha(55, y) == 0).then_some(SkinVariant::Slim)
    };
    read().unwrap_or_default()
}

fn skin_form(png: &[u8], variant: SkinVariant) -> (Vec<u8>, String) {
    let boundary = format!("idea{}", uuid::Uuid::new_v4().simple());
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"variant\"\r\n\r\n{}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"skin.png\"\r\nContent-Type: image/png\r\n\r\n",
        variant.as_str()
    )
    .into_bytes();
    body.extend(png);
    body.extend(format!("\r\n--{boundary}--\r\n").bytes());
    (body, format!("multipart/form-data; boundary={boundary}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn png(width: u32, height: u32, slim: bool) -> Vec<u8> {
        let mut out = vec![];
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|i| [1, 2, 3, if slim && matches!(i % width, 54 | 55) { 0 } else { 255 }])
            .collect();
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        out
    }

    const OLD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const NEW: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    struct Server {
        skin: &'static str,
        cape: bool,
        /// Status for cape requests.
        cape_status: u16,
        log: Vec<String>,
    }

    /// Stands in for Mojang; no request of a test leaves the computer.
    async fn serve(state: Arc<Mutex<Server>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut data = vec![];
                let mut buffer = [0; 4096];
                let (head, length) = loop {
                    let read = socket.read(&mut buffer).await.unwrap();
                    data.extend(&buffer[..read]);
                    if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..end]).to_lowercase();
                        let length = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: ").and_then(|v| v.parse::<usize>().ok()))
                            .unwrap_or(0);
                        break (head, end + 4 + length);
                    }
                    if read == 0 {
                        return;
                    }
                };
                while data.len() < length {
                    let read = socket.read(&mut buffer).await.unwrap();
                    data.extend(&buffer[..read]);
                }
                let request = head.lines().next().unwrap().trim_end_matches(" http/1.1").to_string();
                let (status, body) = {
                    let mut s = state.lock().unwrap();
                    let mut status = 200;
                    if request.starts_with("get /texture/") {
                        (200, png(64, 64, false))
                    } else {
                        assert!(head.contains("authorization: bearer tok"));
                        if request != "get /minecraft/profile" {
                            s.log.push(request.clone());
                        }
                        if request == "post /minecraft/profile/skins" {
                            let text = String::from_utf8_lossy(&data);
                            assert!(text.contains("name=\"variant\"\r\n\r\nslim\r\n") && text.contains("Content-Type: image/png"));
                            s.skin = NEW;
                        } else if request.ends_with("/capes/active") {
                            status = s.cape_status;
                            if status == 200 {
                                s.cape = request.starts_with("put");
                            }
                        }
                        let variant = if s.skin == NEW { "SLIM" } else { "CLASSIC" };
                        let profile = json!({
                            "id": "1", "name": "Tester",
                            "skins": [{"id": "s", "state": "ACTIVE", "url": format!("http://textures.minecraft.net/texture/{}", s.skin), "variant": variant}],
                            "capes": [{"id": "c1", "state": if s.cape { "ACTIVE" } else { "INACTIVE" }, "url": format!("http://textures.minecraft.net/texture/{OLD}"), "alias": "Migrator"}],
                        });
                        (status, profile.to_string().into_bytes())
                    }
                };
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(&body).await.unwrap();
                let _ = socket.shutdown().await;
            }
        });
        address
    }

    async fn setup() -> (tempfile::TempDir, SkinService, Arc<Mutex<Server>>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::LauncherPaths::new(dir.path().join("data"), dir.path().join("dl"));
        let core = crate::core::Core::new(paths, Arc::new(crate::events::NullSink));
        core.accounts
            .add(MinecraftAccount {
                id: "1".into(),
                username: "Tester".into(),
                minecraft_access_token: "tok".into(),
                expires_in: 9999,
                expires_at: None,
                xbox_xuid: "x".into(),
                xbox_uhs: "u".into(),
                avatar: None,
                microsoft_home_account_id: None,
            })
            .unwrap();
        let state = Arc::new(Mutex::new(Server { skin: OLD, cape: false, cape_status: 200, log: vec![] }));
        let mut service = core.skins;
        service.api = serve(state.clone()).await;
        service.textures = service.api.clone();
        (dir, service, state)
    }

    fn apply(id: &str) -> ApplyLookPayload {
        ApplyLookPayload { id: id.into(), account_id: "1".into() }
    }

    #[test]
    fn checks_skin_files() {
        assert!(validate_skin(&png(64, 64, false)).is_ok());
        assert!(validate_skin(&png(64, 32, false)).is_ok());
        assert!(validate_skin(&png(128, 128, false)).unwrap_err().to_string().contains("128×128"));
        assert!(validate_skin(b"GIF89a").is_err());
        assert!(validate_skin(&png(64, 64, false)[..80]).is_err());
        assert_eq!(guess_variant(&png(64, 64, true)), SkinVariant::Slim);
        assert_eq!(guess_variant(&png(64, 64, false)), SkinVariant::Classic);
        assert_eq!(texture_id(&format!("http://textures.minecraft.net/texture/{OLD}")).as_deref(), Some(OLD));
        assert_eq!(texture_id(&format!("http://example.com/texture/{OLD}")), None);
        assert_eq!(texture_id("http://textures.minecraft.net/texture/../x"), None);
    }

    #[tokio::test]
    async fn applies_only_what_differs_and_keeps_the_old_skin() {
        let (dir, s, server) = setup().await;
        let file = dir.path().join("My skin.png");
        std::fs::write(&file, png(64, 64, true)).unwrap();
        let look = s.import(&file).await.unwrap();
        assert_eq!((look.name.as_str(), look.variant), ("My skin", SkinVariant::Slim));
        let cape = CapeChoice::Show { id: "c1".into(), name: "Migrator".into() };
        let update = |cape| UpdateLookPayload { id: look.id.clone(), name: "A".into(), variant: SkinVariant::Slim, cape };
        s.update(update(cape)).await.unwrap();

        let result = s.apply(apply(&look.id)).await.unwrap();
        assert_eq!(result.saved_previous.as_deref(), Some("Tester 之前的造型"));
        assert!(result.profile.capes[0].active && result.profile.image.is_some() && result.cape_error.is_none());
        let expected = ["post /minecraft/profile/skins", "put /minecraft/profile/capes/active"];
        assert_eq!(server.lock().unwrap().log, expected);
        assert_eq!(s.looks().await.unwrap().len(), 2);

        // Already in use: nothing is sent.
        assert!(s.apply(apply(&look.id)).await.unwrap().saved_previous.is_none());
        assert_eq!(server.lock().unwrap().log.len(), 2);
        assert!(s.save_current().await.is_err());

        s.update(update(CapeChoice::Hide)).await.unwrap();
        assert!(!s.apply(apply(&look.id)).await.unwrap().profile.capes[0].active);
        assert_eq!(server.lock().unwrap().log[2..], ["delete /minecraft/profile/capes/active"]);
    }

    #[tokio::test]
    async fn refuses_other_accounts_and_foreign_capes() {
        let (dir, s, server) = setup().await;
        let file = dir.path().join("a.png");
        std::fs::write(&file, png(64, 64, true)).unwrap();
        let look = s.import(&file).await.unwrap();
        assert!(s.apply(ApplyLookPayload { account_id: "2".into(), ..apply(&look.id) }).await.is_err());
        let cape = |id: &str| UpdateLookPayload {
            id: look.id.clone(),
            name: "A".into(),
            variant: SkinVariant::Slim,
            cape: CapeChoice::Show { id: id.into(), name: "X".into() },
        };
        s.update(cape("other")).await.unwrap();
        assert!(s.apply(apply(&look.id)).await.is_err());
        assert!(server.lock().unwrap().log.is_empty());

        s.update(cape("c1")).await.unwrap();
        server.lock().unwrap().cape_status = 429;
        let result = s.apply(apply(&look.id)).await.unwrap();
        assert!(result.cape_error.unwrap().contains("頻繁"));
        assert_eq!(server.lock().unwrap().log.len(), 2);
    }
}
