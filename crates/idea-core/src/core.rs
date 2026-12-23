use crate::auth::microsoft::MicrosoftAuth;
use crate::auth::AccountManager;
use crate::content::curseforge::{publisher_key, CurseForgeClient};
use crate::content::ContentService;
use crate::events::SharedSink;
use crate::instances::InstanceService;
use crate::logs::Logs;
use crate::paths::LauncherPaths;
use crate::skins::SkinService;
use crate::worldmap::WorldMapService;
use std::sync::Arc;

/// All launcher services wired together. Cheap to clone.
#[derive(Clone)]
pub struct Core {
    pub paths: LauncherPaths,
    pub logs: Logs,
    pub accounts: AccountManager,
    pub instances: InstanceService,
    pub content: ContentService,
    pub skins: SkinService,
    pub world_maps: WorldMapService,
}

impl Core {
    pub fn new(paths: LauncherPaths, sink: SharedSink) -> Self {
        let _ = std::fs::create_dir_all(paths.data());
        let logs = Logs::new(sink.clone());
        let microsoft = Arc::new(MicrosoftAuth::new(paths.microsoft_tokens()));
        let accounts = AccountManager::new(paths.accounts(), microsoft, None);
        let instances = InstanceService::new(paths.clone(), logs.clone(), sink.clone(), accounts.clone());
        let content = ContentService::new(CurseForgeClient::new(publisher_key()).with_logs(logs.clone()), instances.clone(), sink, logs.clone());
        let skins = SkinService::new(paths.data().join("skins"), accounts.clone(), logs.clone());
        let world_maps = WorldMapService::new(instances.clone());
        logs.info("啟動器已啟動，本次日誌僅保留於記憶體", "啟動器");
        Self { paths, logs, accounts, instances, content, skins, world_maps }
    }
}
