# IdeaLauncher Release Notes

## 1.0.8 - 2026-12-24

- **Modpack safety check**: importing a modpack compares its jars with
  published malware signatures (fractureiser, Stargazers fake mods) and lists
  files that are not on CurseForge or Modrinth. Downloaded files are checked
  again before they are installed, and the install waits for a decision when
  something looks wrong. A clean result is not a guarantee.
- **Worlds**: each instance has a "存檔" tab that lists its worlds. Back a
  world up to a zip, restore it as a copy or in place of the current world
  (which is backed up first), and copy a world to another instance. Backups are
  kept in the data folder and survive deleting the instance.
- **World terrain**: "查看地形" on a world shows its terrain without starting the
  game, as a map from above or in 3D. Drag and zoom, switch dimensions, jump to
  the player or the spawn point, and hide everything above a height to look
  underground. Block textures come from the game and mods installed on this
  computer. The world is only read, so it also works while the game is running.
  Blocks without a usable texture are shown in a plain color.
- **Share an instance**: "分享" on the instance page makes a share code that a
  friend pastes in Discover to get the same game, loader and content versions.
  The code holds the platform ids itself, so no server is involved. Instances
  can also be exported as `.mrpack`. Accounts, servers, launch settings, worlds
  and game options are never included; mod settings only when chosen.
- **Skins and capes**: the new "造型" page previews the account's skin and
  capes in 3D, keeps a collection of looks (skin, arm model and cape) and puts
  one on with a click. The skin being replaced is saved first. Only capes the
  account owns can be chosen.
- **Play time and screenshots**: the new "遊玩紀錄" page shows the time played
  per instance and per day, and the screenshots of all instances. Time keeps
  counting when the launcher closes before the game. Everything stays on this
  computer. Time played before this version is not known.
- **Java detection**: the Java setting lists the Java versions installed on this
  computer, including those of IDEs and other launchers, instead of asking for a
  path. "自動選擇" gives each instance the installed Java that fits its Minecraft
  version and downloads one only when there is none; a Java chosen by hand is
  kept. Minecraft 1.17 now runs on Java 17, because Java 16 can no longer be
  downloaded. Downloaded runtimes are checked against their published SHA-256.
- **CurseForge**: requests that time out or fail for a moment are tried again,
  and the reason is written to the log when they still fail.
- Modpack files of up to 2 GB can be imported (was 512 MB).

## 1.0.5 - 2026-12-20

- **Data location**: Settings has a new "資料位置" tab. Move the launcher's
  data (accounts, settings, instances, versions, libraries, assets, Java
  runtimes) to another folder. Every file is copied and checked before the
  launcher switches over, the original can be deleted afterwards, and a failed
  or cancelled move keeps using the original. The launcher restarts after a
  move.
- **Installer fix**: installing, updating and uninstalling no longer fail with
  "Insufficient permissions to close IdeaLauncher" when security software,
  such as the McAfee firewall, holds the launcher's executable open.

## 1.0.4 - 2026-12-20

- **Background settings and 真透明**: Settings has a new background picker. The
  frosted glass theme turns every surface into glass, and 真透明 makes the
  window itself see-through, so the wallpaper (including Lively Wallpaper /
  Wallpaper Engine live wallpapers) shows behind the launcher while desktop
  icons and other windows stay hidden. Text, buttons and muted text switch
  between dark and light to stay readable over bright or dark wallpaper.
  The WebView now renders on the dedicated GPU.
- **Instance groups and import**: sort instances into groups (rename and
  delete from the group header, or set a group on the instance's settings
  page), and import instances from CurseForge and Prism Launcher with their
  memory and JVM arguments. Instance cards are compact tiles: double-click to
  launch, single click to open the details.
- **Server shortcuts**: bind an instance to a server and join it straight
  from the home page. Add and remove shortcuts yourself.
- **Crash diagnosis**: after a crash the launcher reads the log, recognizes the
  dependency and loading errors of every mod loader, and explains what went
  wrong.
- **Automatic updates** can now be turned on or off, and are off by default.
- The launcher reopens on the page it was closed on, and the home page no
  longer has the hero banner.

## 1.0.3 - 2026-12-20

- **Content management**: each instance has a new "內容管理" tab that lists
  its mods, resource packs and shader packs with the name, version and icon
  read from the files. Enable or disable them, move them to the recycle bin,
  and check CurseForge for newer versions of the content the launcher
  installed, then update one or all of them.
- **Verify and repair game files**: every launch first checks that the client
  jar, libraries and assets exist with the right size and downloads anything
  missing. The new "驗證並修復檔案" button also checks every file's hash.
- **Automatic updates**: the launcher checks GitHub Releases at startup and
  can download, verify and install a new version, then restart. Settings has
  a "關於與更新" tab to check by hand.
- Discord Rich Presence shows the instance being played.

## 1.0.1 - 2026-10-22

This release adds an integrated CurseForge content browser and a more reliable
download and installation workflow for Minecraft instances.

### Highlights

- **CurseForge content browser**
  - Search modpacks, mods, shaders, and resource packs from the new Discover
    page.
  - Filter results by Minecraft version and, where applicable, Forge, Fabric,
    or NeoForge.
  - Browse compatible files before installing them.
- **Modpack import**
  - Import CurseForge ZIP files containing `manifest.json`.
  - Import Modrinth MRPACK files containing `modrinth.index.json`.
  - Create a separate instance using the Minecraft and loader versions defined
    by the pack.
- **Background download center**
  - Track queued, checking, downloading, installing, waiting, completed, and
    failed tasks in one place.
  - Continue downloads while switching pages or minimizing the launcher.
  - View download progress by bytes and content files, and open each task's
    folder directly.
- **More robust content installation**
  - Automatically include required CurseForge mod dependencies.
  - Verify downloaded file sizes and hashes before installation.
  - Roll back files when a multi-file installation into an existing instance
    fails.
  - Continue installations that require manually downloaded CurseForge files
    after the required files have been collected and verified.
- **Launcher UI refresh**
  - Updated the navigation, dark theme, account controls, home screen, and
    instance management experience.
