// Agent 注册表 + 本地存储（实例档案 / 配置）
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub const PROXY_PORT: u16 = 8788;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct AppDef {
    pub id: String,
    pub name: String,
    pub kind: String, // electron | cli | plain
    pub exes: Vec<String>, // 支持 {LOCALAPPDATA} 占位符，按顺序取第一个存在的
    pub env: String,       // CLI 系的隔离环境变量
    pub discovered: bool,  // 自动发现（非手工适配）
    pub isolatable: bool,  // 能否用 --user-data-dir / 环境变量隔离多开
    pub profile: Option<String>, // 默认档案目录（换号模式用）
    #[serde(default)]
    pub first_seen: u64,   // 自动发现首次收录的 unix 秒；内置/手动登记为 0
    #[serde(default)]
    pub seen: bool,        // 用户点开看过一次 → 不再标「新」
}

fn curated(
    id: &str, name: &str, kind: &str, exes: &[&str], env: &str, profile: Option<&str>,
    isolatable: bool,
) -> AppDef {
    AppDef {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        exes: exes.iter().map(|s| s.to_string()).collect(),
        env: env.into(),
        discovered: false,
        isolatable,
        profile: profile.map(|s| s.to_string()),
        first_seen: 0,
        seen: true,   // 内置/手工登记的从来不需要标「新」
    }
}

/// isolatable 的取值来自本机实测：第二次启动若被已有窗口接管（参数被丢弃）就是 false
pub fn apps() -> Vec<AppDef> {
    vec![
        // Qoder 的「档案」必须是登录态真正待着的那个目录。
        // 2026-10-08 实测：0.4.x 换了壳，登录令牌写成了
        //   %APPDATA%\com.<bundle>.app.stable\auth.v1.dat（v10 加密的 {token,expiresAt,user}），
        // 旧的 VS Code 壳那套 %APPDATA%\Qoder\User\globalStorage\state.vscdb 自 8-27 起就没人写了。
        // 早先更错的一版写的是 ~/.qoder —— 那是 Qoder Agent 的运行时家目录（.auth/.bin/ipc/
        // host-actions/mcp-router.json），两个后果都是坏的：
        //   ① 换号换不动登录（IDE 读的不是它），打开还是原来那个号；
        //   ② ~/.qoder 只要有一个 agent 会话在跑就被占着，rename 直接「拒绝访问」。
        // 所以：候选里放上两个壳的目录，由 resolve_profile 挑真有登录数据的那个。
        curated("qoder", "Qoder", "electron",
            &["{LOCALAPPDATA}/Programs/Qoder/Qoder.exe",
              "{PROGRAMFILES}/Qoder/Qoder.exe",
              "{PROGRAMFILES_X86}/Qoder/Qoder.exe"],
            "", Some("{APPDATA}/com.qoder.app.stable|{APPDATA}/Qoder"), false),
        curated("qoder-cn", "Qoder CN", "electron",
            &["{LOCALAPPDATA}/Programs/Qoder CN/Qoder CN.exe",
              "{PROGRAMFILES}/Qoder CN/Qoder CN.exe",
              "{PROGRAMFILES_X86}/Qoder CN/Qoder CN.exe"], "",
            Some("{APPDATA}/com.qodercn.app.stable|{APPDATA}/QoderCN"), false),
        curated("qoder-cn-ide", "Qoder CN IDE", "electron",
            &["{LOCALAPPDATA}/Programs/Qoder CN IDE/Qoder CN IDE.exe",
              "{PROGRAMFILES}/Qoder CN IDE/Qoder CN IDE.exe"],
            "", Some(".qoder-cn-ide"), true),
        curated("workbuddy", "WorkBuddy", "electron",
            &["{LOCALAPPDATA}/Programs/WorkBuddy/WorkBuddy.exe",
              "{PROGRAMFILES}/WorkBuddy/WorkBuddy.exe",
              "{LOCALAPPDATA}/LenovoSoftstore/Install/WorkBuddy/WorkBuddy.exe",
              "{SYSTEMDRIVE}/LenovoSoftstore/Install/WorkBuddy/WorkBuddy.exe"],
            "", Some(".workbuddy"), false),
        // WorkBuddy AI 是**独立的一份安装**，不是国内版的另一张卡。
        // 两个安装的 exe 只差一个 "AI" 后缀，站点、档案（~/.workbuddy vs ~/.workbuddy-ai）
        // 和登录态文件都各存各的。早先这条 curated 的 exe 和 profile 全抄了国内版，
        // 真正的 WorkBuddy AI 安装被自动发现收成第三条 auto-workbuddyai，用户因此看到
        // 两张同名的「WorkBuddy AI」卡并存——那是登记错了，不是重复收录。
        // 现在 exe/profile/lockers 三处都必须只认 WorkBuddy AI 自己那套（见 lockers() 的 workbuddy-intl）。
        curated("workbuddy-intl", "WorkBuddy AI", "electron",
            &["{LOCALAPPDATA}/Programs/WorkBuddyAI/WorkBuddyAI.exe",
              "{PROGRAMFILES}/WorkBuddyAI/WorkBuddyAI.exe"],
            "", Some(".workbuddy-ai"), false),
        // AStudio（科大讯飞 星辰/星火）：登录态明文落在安装目录**同级**的
        //   <安装目录上一级>/AStudio Data/userdata/astron-session.json
        // （asar 里 resolveWindowsDataLocationRoot：parent(dirname(installDir)) + "AStudio Data"）。
        // 单实例产品，只能整目录换号。装到非默认目录时由 resolve_profile 从 exe 位置推导。
        curated("astudio", "AStudio", "electron",
            &["{LOCALAPPDATA}/Programs/AStudio/AStudio.exe",
              "{PROGRAMFILES}/AStudio/AStudio.exe"],
            "", Some("{LOCALAPPDATA}/Programs/AStudio Data/userdata"), false),
        // MiniMax Code：OAuth 令牌落 ~/.minimax/auth/<env>/<region>/mcode-public/。
        // 家目录就是 ~/.minimax，单实例产品，整目录换号。
        // exe 三处候选：官方默认位置 + 联想软件商店的默认落点。
        // 一旦认不到就判 installed=false：侧栏名字被 .missing 打到 --text-faint、
        // 详情页报「未找到可执行文件」，但额度/登录态照常能读（走 ~/.minimax 的令牌），
        // 于是会出现"右边一切正常、只有名字灰"的怪相。
        curated("minimax", "MiniMax Code", "electron",
            &["{LOCALAPPDATA}/Programs/MiniMax Code/MiniMax Code.exe",
              "{LOCALAPPDATA}/LenovoSoftstore/Install/MiniMaxCode/MiniMax Code.exe",
              "{SYSTEMDRIVE}/LenovoSoftstore/Install/MiniMaxCode/MiniMax Code.exe"],
            "", Some(".minimax"), false),
        // TRAE CN（原 TraeWork）：2026-10-11 官方升级改了名，安装目录
        // TRAE SOLO CN → Trae CN，登录档案也跟着搬（%APPDATA%\Trae CN，migration-job.json
        // 记录了迁移；加密格式没变，仍是 byteCrypto）。exe 与档案候选都留两段：
        // 新版优先，还没升级的机器回落旧目录，resolve_profile 挑真有登录数据的那个。
        // ~/.trae-cn 依旧是运行时家目录（assistant/ 对话历史、extensions/ plugins/ skills/
        // mcps/ toolhost/），跟登录态无关——换它既换不动登录，又会把正在用的插件搬乱。
        curated("traework-cn", "TRAE CN", "electron",
            &["{LOCALAPPDATA}/Programs/Trae CN/Trae CN.exe",
              "{PROGRAMFILES}/Trae CN/Trae CN.exe",
              "{LOCALAPPDATA}/Programs/TRAE SOLO CN/TRAE SOLO CN.exe"], "",
            Some("{APPDATA}/Trae CN|{APPDATA}/TRAE SOLO CN"), true),
        curated("zcode", "ZCode", "electron",
            &["{LOCALAPPDATA}/Programs/ZCode/ZCode.exe",
              "{PROGRAMFILES}/ZCode/ZCode.exe"], "", Some(".zcode"), true),
        // 千问办公（QwenWorkCN）：根目录那个 Launcher.exe 只是启动壳（同目录没有
        // resources.pak/locales，不是 Electron 主程序）；真正的 Electron 主程序在版本目录
        //   <安装目录>\<版本>\QwenWorkCN.exe
        // （updater.cfg 的 currentVersion 指着哪个版本；exe 文件名不随版本变）。
        // 候选顺序：版本目录在前（拿到的是真主程序，进程名匹配/--user-data-dir 都按它算），
        // Launcher.exe 兜底（官方升级后版本目录改名，这里还能起得来，dedup 也靠
        // manual_claimed_names 认领全部候选路径，不会漏出一条 auto-千问办公）。
        // 档案 {APPDATA}\QwenWorkCN（auth-v2.dat 是 Chromium os_crypt v10 信封；
        // 同目录 auth.dat 是 v1 旧壳，里面 token 是 "placeholder-" 占位串，别读它）。
        // isolatable=false：未实测 --user-data-dir 隔离性，先按不可多开处理（猜错的后果是
        // "新建了账号2，点启动唤出的还是同一个账号"）。
        curated("qwenwork", "千问办公", "electron",
            &["{LOCALAPPDATA}/Programs/QwenWorkCN/*/QwenWorkCN.exe",
              "{LOCALAPPDATA}/Programs/QwenWorkCN/Launcher.exe",
              "{PROGRAMFILES}/QwenWorkCN/*/QwenWorkCN.exe"],
            "", Some("{APPDATA}/QwenWorkCN|{APPDATA}/QwenWork|{LOCALAPPDATA}/QwenWorkCN"), false),
        // 妙手（美团 CatPaw / CatDesk，product.json: applicationName=catpaw-moon,
        // appId=com.catx.catpaw, cliCommandName=paw, dataFolderName=.meituan-catpaw）。
        // 登录态 ~/.meituan-catpaw/auth.json 是**明文** accessToken（152 字符 Bearer），
        // 额度走服务端 credit/balance；控制面（/cli/send 等）只挂命名管道 \\.\pipe\paw。
        // 反代见 pawbridge.rs + catpaw-bridge/bridge.js。
        // 档案候选里两段：家目录（令牌与 desk 工作区）在前，Electron userData 在后，
        // resolve_profile 挑真有登录数据的那个。
        // isolatable=false：未实测 --user-data-dir 隔离性，先按不可多开处理。
        // 官方升级换装后 Inno Setup 新布局装到 CatPaw\Apps\妙手\ 并把旧目录整个删了，
        // 只认旧路径就断了（详情页报「未找到可执行文件」，额度/登录态走 ~/.meituan-catpaw
        // 照常能读，跟 exe 在不在无关）。候选加 Apps 布局的通配兜底（glob_best 取
        // 修改时间最新的那个）。
        curated("catpaw", "妙手", "electron",
            &["{LOCALAPPDATA}/Programs/CatPaw/Apps/*/妙手.exe",
              "{LOCALAPPDATA}/CatPaw/Apps/*/妙手.exe",
              "{PROGRAMFILES}/CatPaw/Apps/*/妙手.exe"], "",
            Some(".meituan-catpaw|{APPDATA}/catpaw-moon"), false),
        // DeepSeek Harness：Electron（同目录有 resources.pak+locales，实测）。
        // 登录态是明文 ~/.dsh/.credentials.yaml（grant deepseek-account-platform/default 的 token），
        // Electron userData 在 {APPDATA}\@deepseek-ai\dsh-desktop——换号两处都要算，候选写法照 Qoder 系。
        // resolve_profile 靠 has_login_data 认 .credentials.yaml 落在 ~/.dsh。
        // isolatable=false：未实测 --user-data-dir 隔离性，先按不可多开处理。
        curated("dsh", "DeepSeek Harness", "electron",
            &["{LOCALAPPDATA}/Programs/DeepSeek Harness/DeepSeek Harness.exe",
              "{PROGRAMFILES}/DeepSeek Harness/DeepSeek Harness.exe"], "",
            Some(".dsh|{APPDATA}/@deepseek-ai/dsh-desktop"), false),
        // Marvis（腾讯）：Qt+CEF 壳，不是 Electron（安装目录没有 resources.pak/locales），按 plain 登记。
        // 档案 ~\.marvis **本身是个 symlink** → %APPDATA%\Tencent\Marvis\User\<openid>\，
        // openid 编在链接目标里：产品自己换账号会重指这条链接，驾驶舱的 junction 换号
        // 再往上挂就是抢它自己的链接管理——所以 marvis 的登录态只能当"整机一份"看待
        // （直读永远回落，见 local_quota::falls_back_to_default），按账号目录挂链接这条路
        // 目前不成立。登录态 .marvis\mobile_address.json（明文 access_token/mobile_open_id）。
        // isolatable=false：未实测（而且 plain 壳本来就走不了 --user-data-dir）。
        curated("marvis", "Marvis", "plain",
            &["{LOCALAPPDATA}/Programs/Marvis/Application/MarvisLauncher.exe",
              "{PROGRAMFILES}/Marvis/Application/MarvisLauncher.exe"],
            "", Some(".marvis"), false),
        // Xiaomi MiMo：Electron（实测同目录有 resources.pak+locales）。
        // 档案 {APPDATA}\Xiaomi MiMo，登录态在 Partitions\xiaomi-account\Network\Cookies
        // （SQLite，os_crypt 加密）——多分区 Electron 应用，整机一份，
        // 不在账号实例目录（直读永远回落）。
        // isolatable=false：未实测多分区应用吃 --user-data-dir 的行为，先按不可多开处理。
        curated("xiaomi-mimo", "Xiaomi MiMo", "electron",
            &["{LOCALAPPDATA}/Programs/Xiaomi MiMo/Xiaomi MiMo.exe",
              "{PROGRAMFILES}/Xiaomi MiMo/Xiaomi MiMo.exe"], "",
            Some("{APPDATA}/Xiaomi MiMo"), false),
        // OpenCode：只登记档案目录，不接直读（产品自身没有余额接口，
        // 而且 %USERPROFILE%\.local\share\opencode\opencode.db 里不一定有登录态）。
        // 登记 profile 是为了换号/多开有落点：数据家目录 ~/.local/share/opencode，
        // Electron userData {APPDATA}\ai.opencode.desktop（两处都实测存在）。
        // isolatable=false：自动发现曾按 Chromium 特征给过 true，但没实测第二次启动是否
        // 被已有窗口接管，按规矩收回 false。
        curated("opencode", "OpenCode", "electron",
            &["{LOCALAPPDATA}/Programs/@opencode-aidesktop/OpenCode.exe"], "",
            Some(".local/share/opencode|{APPDATA}/ai.opencode.desktop"), false),
        // Codex：多开与切换靠 CODEX_HOME 指向各自的数据目录（每个账号一个目录，
        // launch_cli 注入 env 时就是这个目录），实测第二次启动互不干扰。
        // 2026-10-19 修好本机安装（@openai/codex-win32-x64 原生二进制曾整包缺失，
        // npm 壳报 Missing optional dependency）——原生 exe 走 node 壳里嵌的那层查找，
        // 直连 exe 省一次 node 启动；.cmd 兜底给壳装全但 vendor 目录不同的机器。
        curated("codex", "Codex CLI", "cli", &[
            "{APPDATA}/npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
            "{APPDATA}/npm/codex.cmd",
        ], "CODEX_HOME", Some(".codex"), true),
        // ChatGPT / Codex 桌面版（MSIX 里的 Chromium PWA 壳，主程序叫 ChatGPT.exe）。
        // 多开靠 Chromium 自己的 --user-data-dir：不同目录＝不同进程组、各自一份登录态
        // （实测 2026-10-20：带 --user-data-dir 起第二个实例，进程组独立、profile 正常生成）。
        // 安装目录带版本号，登记只能写通配；profile 是 %APPDATA%\Codex\web\Codex（不是包内 LocalCache）。
        curated("codex-desktop", "ChatGPT", "pwa", &[
            "{PROGRAMFILES}/WindowsApps/OpenAI.Codex_*_x64__2p2nqsd0c76g0/app/ChatGPT.exe",
            "{LOCALAPPDATA}/Microsoft/WindowsApps/OpenAI.Codex_*_x64__2p2nqsd0c76g0/app/ChatGPT.exe",
        ], "", Some("{APPDATA}/Codex/web/Codex"), true),
        curated("claude", "Claude Code CLI", "cli", &[
            "{APPDATA}/npm/claude.cmd",
            "{USERPROFILE}/.local/bin/claude.exe",
        ], "CLAUDE_CONFIG_DIR", Some(".claude"), true),
        // Claude 桌面版包含 Cowork / Code；Claude-3p 是它自行管理的资料目录，
        // 不能当安装目录或换号档案。保留官方包身份启动，不复制/接管这份资料。
        curated("claude-desktop", "Claude 桌面版", "plain", &[
            "{PROGRAMFILES}/WindowsApps/Claude_*_x64__pzs8sxrjxfjjc/app/Claude.exe",
            "{LOCALAPPDATA}/Microsoft/WindowsApps/Claude_*_x64__pzs8sxrjxfjjc/app/Claude.exe",
        ], "", None, false),
        // ------------------------------------------------------------------
        // 以下这批是 2026-10-16 照着 jlcodes99/cockpit-tools 的平台清单补的：
        // Antigravity / Cursor / Kiro / Windsurf / GitHub Copilot / Zed / Grok Bot /
        // CodeBuddy(CN) / Trae(国际) / TRAE SOLO(CN)。
        // 路径一律先给**官方默认安装位置**（%LOCALAPPDATA%\Programs\<名> 或 %ProgramFiles%），
        // 实际安装位置由盘点/本机覆盖兜底——
        // 这份登记是要跟着仓库发出去的，默认安装位置必须排第一。
        // kind 一律 electron：这几个（除 Grok Bot 待定）都是 VS Code / Chromium 壳，
        // isolatable 先按"能吃 --user-data-dir"记 true，与本机实测过的 Trae CN / ZCode 同规格。
        curated("antigravity-ide", "Antigravity IDE", "electron",
            &["{LOCALAPPDATA}/Programs/Antigravity IDE/Antigravity IDE.exe",
              "{PROGRAMFILES}/Antigravity IDE/Antigravity IDE.exe"], "", None, false),
        curated("antigravity", "Antigravity", "electron",
            &["{LOCALAPPDATA}/Programs/antigravity/Antigravity.exe",
              "{LOCALAPPDATA}/Programs/Antigravity/Antigravity.exe",
              "{PROGRAMFILES}/Antigravity/Antigravity.exe"], "",
            Some("{APPDATA}/Antigravity"), true),
        // Coze（扣子，字节）：Electron（LICENSE.electron.txt + chrome_*.pak + locales 实测在），
        // 但它是 app_shell 多版本架构（顶层 Coze.exe 是启动器，实体在 versions\<版本>\），
        // 且 userData 在 {APPDATA}\Coze。登录态读得到（分区 localStorage 里的 userId），
        // 没有余额接口——照 MiMo 的规矩只出账号，见 local_quota::LOCAL_STORES 注释。
        // isolatable=false：没实测 --user-data-dir 对这个壳生不生效，按规矩先收 false。
        // 显示名用中文品牌名「扣子」（2026-12-12 用户要求）：注册表 DisplayName 是
        // "Coze 1.1.53"，快捷方式是「扣子」，两者指向同一个 Coze.exe。分类器现在按
        // **产品身份**归并（见 discovery_classifier::classify），卡片显示名取这里的规范名，
        // 于是版本号不再进卡片、中文名也不会被英文名顶掉。
        curated("coze", "扣子", "electron",
            &["{LOCALAPPDATA}/Programs/Coze/Coze.exe",
              "{PROGRAMFILES}/Coze/Coze.exe"], "",
            Some("{APPDATA}/Coze"), false),
        // 商汤小浣熊（@raccoon/office-desktop，SenseTime 办公小浣熊）：Electron
        // （LICENSE.electron.txt + resources.pak + locales 实测在）。
        //   档案  ~/.office-raccoon（产品里 PROFILE_DIRECTORY='office-raccoon' +
        //         WINDOWS_PROFILE_DIRECTORY='.office-raccoon'；mac/linux 才落在
        //         %APPDATA%\office-raccoon，所以候选里两处都留着，由 has_login_data 钉住）
        //   布局  agent/config/auth.json（登录态，BOX_AGENT_CONFIG_DIR）
        //         user-data/（Chromium：Network/Cookies、Local Storage、local-chat.sqlite3）
        //         workspace/  logs/
        // 登录态是**明文** JSON：access_token 为 HS256 JWT（iss=xiaohuanxiong.com/iam，
        // sub=pu-… 即平台用户 id），另有 refresh_token / office_identity / office_org_name。
        // 直读走 agenthub 的 raccoon store（再调 /api/iam/v1/account 把 id 换成名字）。
        // 额度：桌面端没有"会员/套餐余额"这类接口，但积分读得到（/points/v1/balance 与
        // /points/v1/bills 给可用积分、每日/活动/充值分档与逐笔到期日）；每天 300，当天
        // 登录过桌面客户端的那笔有效期 7 天。签到见 agenthub 的 ci_raccoon。
        // isolatable=false：账号不在 user-data 里（agent/config 是独立的），只给
        // --user-data-dir 起第二个实例会跟第一个共用同一个登录，等于没隔离；
        // 它自带的 `--client-profile <目录>` 才是真多开开关（目录里要有
        // .raccoon-lab-client.json 标记）。
        // **档案默认就在 C 盘家目录**，别为了省空间去搬：客户端把路径写死成
        // join(homedir(), '.office-raccoon')，没有任何配置项；升级器装完会自己拉一次
        // 应用，那次不带参数，于是在默认位置重建一份干净档案并重下 ~3 GB 运行时，
        // 本地会话当场"消失"（2026-11-22 搬到 D、11-25 升级后又踩，已搬回 C）。
        // 真要搬也能救：启动时走 profile-overrides.json 把新位置透传成
        // `--client-profile`（见 launch_profile_override），但**升级后必须重新补快捷方式**，
        // 否则又回默认位置分叉。它拒绝联接（ensurePrivateDirectory 自检），
        // junction 那条路走不通。
        curated("raccoon", "商汤小浣熊", "electron",
            &["{LOCALAPPDATA}/Programs/@raccoonoffice-desktop/商汤小浣熊.exe",
              "{PROGRAMFILES}/@raccoonoffice-desktop/商汤小浣熊.exe"], "",
            Some(".office-raccoon|{APPDATA}/office-raccoon"), false),
        // 豆包（doubao.com）：CEF/Chromium 147 壳（同目录有 app\ 与 147.0.7727.149.manifest，
        // 主程序是 app\Doubao.exe，根目录那个 Doubao.exe 只是 1.8MB 的启动壳）。
        // 登录态就是 doubao.com 的会话 cookie，在
        //   {LOCALAPPDATA}\Doubao\User Data\Default\Network\Cookies（SQLite + os_crypt v10），
        // 所以档案目录取 {LOCALAPPDATA}\Doubao（换号整目录搬），不是 ~/Doubao
        // （那里面只有 chats/ 与 skills/，跟登录无关）。
        // 豆包运行时 Cookies 库可能被独占打开。需要先退出客户端再刷新登录态。
        // 不把会话 cookie 持久化到驾驶舱数据目录。
        // 直读走 agenthub 的 doubao store；签到见 ci_doubao（每天 200，周一翻倍，服务端幂等）。
        // 反代见 doubao.rs（进程内云端直连，不要求客户端常开）。
        // isolatable=false：没有实测 --user-data-dir 是否真能隔离出第二个账号。
        curated("doubao", "豆包", "electron",
            &["{LOCALAPPDATA}/Programs/Doubao/Doubao.exe",
              "{PROGRAMFILES}/Doubao/Doubao.exe"], "",
            Some("{LOCALAPPDATA}/Doubao"), false),
        curated("cursor", "Cursor", "electron",
            &["{LOCALAPPDATA}/Programs/cursor/Cursor.exe",
              "{LOCALAPPDATA}/Programs/Cursor/Cursor.exe",
              "{PROGRAMFILES}/cursor/Cursor.exe"], "",
            Some("{APPDATA}/Cursor"), true),
        curated("kiro", "Kiro", "electron",
            &["{LOCALAPPDATA}/Programs/Kiro/Kiro.exe",
              "{PROGRAMFILES}/Kiro/Kiro.exe"], "",
            Some("{APPDATA}/Kiro"), true),
        curated("windsurf", "Windsurf", "electron",
            &["{LOCALAPPDATA}/Programs/Windsurf/Windsurf.exe",
              "{PROGRAMFILES}/Windsurf/Windsurf.exe"], "",
            Some("{APPDATA}/Windsurf"), true),
        // GitHub Copilot 本身不是独立程序，它跑在 VS Code 里——档案就是 VS Code 的 userData。
        // 登录态在 User/globalStorage/state.vscdb 里那块 github.copilot 的 secret。
        curated("github-copilot", "GitHub Copilot", "electron",
            &["{LOCALAPPDATA}/Programs/Microsoft VS Code/Code.exe",
              "{PROGRAMFILES}/Microsoft VS Code/Code.exe"], "",
            Some("{APPDATA}/Code|{APPDATA}/Code - Insiders"), true),
        curated("zed", "Zed", "electron",
            &["{LOCALAPPDATA}/Programs/Zed/Zed.exe", "{PROGRAMFILES}/Zed/Zed.exe"], "",
            Some("{APPDATA}/Zed"), true),
        // Grok：xAI 的桌面客户端叫 Grok Bot（Electron 壳，同目录有 resources.pak+locales）。
        // CLI 那份 ~/.grok 是它自己的运行时家目录，一并放进候选，换号两处都算得到。
        curated("grok", "Grok Bot", "electron",
            &["{LOCALAPPDATA}/Programs/Grok Bot/Grok Bot.exe",
              "{PROGRAMFILES}/Grok Bot/Grok Bot.exe"], "",
            Some("{APPDATA}/Grok Bot|.grok"), true),
        // CodeBuddy 有两个落点：登录态在 Electron userData `{APPDATA}\CodeBuddy`，
        // 而 CLI 内核的会话（`projects\<cwd>\*.jsonl`，逐条带 usage.inputTokens/
        // outputTokens/totalTokens）写在运行时家目录 `~\.codebuddy`。
        // 家目录放候选**末尾**：resolve_profile 的 first 仍是 userData，换号行为不变；
        // 但 worth_showing 会看见家目录里的 projects/，桌面端没装时也认得出"本机还在用"。
        curated("codebuddy", "CodeBuddy", "electron",
            &["{LOCALAPPDATA}/Programs/CodeBuddy/CodeBuddy.exe",
              "{PROGRAMFILES}/CodeBuddy/CodeBuddy.exe"], "",
            Some("{APPDATA}/CodeBuddy|.codebuddy"), true),
        curated("codebuddy-cn", "CodeBuddy CN", "electron",
            &["{LOCALAPPDATA}/Programs/CodeBuddy CN/CodeBuddy CN.exe",
              "{PROGRAMFILES}/CodeBuddy CN/CodeBuddy CN.exe"], "",
            Some("{APPDATA}/CodeBuddy CN|.codebuddy-cn"), true),
        curated("trae", "Trae", "electron",
            &["{LOCALAPPDATA}/Programs/Trae/Trae.exe", "{PROGRAMFILES}/Trae/Trae.exe"], "",
            Some("{APPDATA}/Trae"), true),
        curated("trae-solo", "TRAE SOLO", "electron",
            &["{LOCALAPPDATA}/Programs/TRAE SOLO/TRAE SOLO.exe",
              "{PROGRAMFILES}/TRAE SOLO/TRAE SOLO.exe"], "",
            Some("{APPDATA}/TRAE SOLO"), true),
        curated("trae-solo-cn", "TRAE SOLO CN", "electron",
            &["{LOCALAPPDATA}/Programs/TRAE SOLO CN/TRAE SOLO CN.exe",
              "{PROGRAMFILES}/TRAE SOLO CN/TRAE SOLO CN.exe"], "",
            Some("{APPDATA}/TRAE SOLO CN"), true),
        // OfficePLUS 的旧开始菜单项可能仍指向旧版本的安装引导程序。
        // 仅登记独立助手启动器，不接管 Office 登录态。
        curated("officeplus-agent", "OfficePLUS AI 助手", "plain",
            &["{LOCALAPPDATA}/OfficePLUSAgent/launcher/OfficePLUS.AgentLauncher.exe"], "", None, false),
        // 玻尔·科学空间（Bohrium / SciX，深势科技 DP Technology）：Tauri + WebView2 原生客户端，
        // 不是 Electron（安装目录没有 resources.pak/locales，跑的是 WebView2 的 EBWebView），按 plain 登记。
        // 2026-12-15 本机实测（装于 D:\Apps\玻尔·科学空间，NSIS 安装包，v0.11.8）：
        //   - 顶层 `scix-launcher.exe` 只是事务启动器（FileDescription "SciX transactional launcher"）：
        //     读 `active-version` → `versions\<版本>\scix-version.json` → 校验哈希后拉起真主程序
        //     `versions\<版本>\scix.exe`（ProductName 才是「玻尔·科学空间」）。所以**启动入口只登记启动器**，
        //     版本目录不写进 exes（直接跑 scix.exe 绕过了启动器校验，升级换目录还会失配）。
        //   - 进程认领靠词根：exe_name=scix-launcher.exe → product_root 剥掉 launcher → ["scix"]，
        //     正好命中真主进程 `scix.exe`（实测有主窗口的那个）；`scix-launcher.exe` 本身命 L1。
        //   - 登录态（明文 cookie 罐，不是 SQLite/os_crypt）：
        //       {LOCALAPPDATA}\com.bohrium.scix\.cookies —— JSON 数组，raw_cookie 带
        //       brmToken / sso-brmToken / sessionId / muse-refresh-token（domain=bohrium.com，2027 年到期）。
        //     同目录 EBWebView\ 是 WebView2 的 userData；{APPDATA}\com.bohrium.scix 是文档/阅读器/导航的
        //     sqlite（与登录无关）；~/.bohrium 是 brain.db（会话/工作区）+ skills/plugins。
        //     换号档案候选以 {LOCALAPPDATA}\com.bohrium.scix 为主（cookie 在那儿）。
        //   - 安装器默认位置没在安装包外留下证据，候选按 NSIS 常见落点写 ProgramFiles / LOCALAPPDATA Programs 两处；
        //     本机装在 D 盘，由盘点/快捷方式修复写 exe-overrides（和豆包/妙手/小浣熊同一套路）。
        //   - 额度直读已接（local_quota::LOCAL_STORES 的 bohrium）：.cookies 里的 brmToken 认人，
        //     平台接口给「光子」两档汇总（本月套餐 + 额外）+ 会员到期日；换号凭据包只收 .cookies。
        //   - 不做多开：单实例产品，实测没有 --user-data-dir；BOHR_CONFIG_DIR / BRAIN_DATA_DIR 是
        //     brain sidecar 的（brain.db/skills），套在 scix.exe 上没验证过，不写进登记表。
        //   - isolatable=false：未实测多开/--user-data-dir 隔离性，按规矩先收 false。
        curated("bohrium", "玻尔·科学空间", "plain",
            &["{PROGRAMFILES}/玻尔·科学空间/scix-launcher.exe",
              "{LOCALAPPDATA}/Programs/玻尔·科学空间/scix-launcher.exe",
              "{PROGRAMFILES}/SciX/scix-launcher.exe",
              "{LOCALAPPDATA}/Programs/SciX/scix-launcher.exe"], "",
            Some("{LOCALAPPDATA}/com.bohrium.scix|.bohrium"), false),
    ]
}

pub fn app_def(app_id: &str) -> Option<AppDef> {
    // 用 raw：被隐藏的条目仍要能被操作（否则无法"恢复显示"）
    all_apps_raw().into_iter().find(|a| a.id == app_id)
}
fn discovered_cache() -> &'static std::sync::Mutex<Vec<AppDef>> {
    static C: std::sync::OnceLock<std::sync::Mutex<Vec<AppDef>>> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 自动发现的历史快照：存进 config，保证下次启动/重扫仍能识别「已卸载」的程序
pub fn discovered_seen() -> Vec<AppDef> {
    load_config()
        .get("discovered_apps")
        .and_then(|v| serde_json::from_value::<Vec<AppDef>>(v.clone()).ok())
        .unwrap_or_default()
}

/// 手工适配（内置 + 手动登记）已经认领的名字与 exe 名（归一化）。
/// 自动扫描跳过这些，历史快照里撞上的条目也该摘掉——不然产品改名升级
/// （TraeWork→TRAE CN，2026-10-11）后，同一个 exe 会留下一条永远不再更新的
/// 自动条目，跟内置条目抢同一个程序。
/// 判据是**双键**：① 归一化显示名 + 归一化主 exe 文件名；② 全部 exe 候选解析后的
/// **绝对路径**（大小写、分隔符归一）。第二把键是给"名字键认不出来"的场景兜底的：
/// 快捷方式名（"WorkBuddy AI" → `workbuddyai`）与内置显示名未必是同一个写法，
/// 靠 exe 键 `workbuddyai.exe` 才认得出同一个程序；千问办公的启动壳 Launcher.exe
/// 文件名太通用、不能按裸文件名全局认领（会误吞别家恰好叫 Launcher.exe 的程序），
/// 但它落在候选里——按解析后的绝对路径认领，既摘掉快照里的 auto-千问办公，
/// 又不动别的路径上的同名壳。
fn add_claim_keys(skip: &mut std::collections::HashSet<String>, a: &AppDef) {
    skip.insert(crate::discover::norm(&a.name));
    // 主 exe 文件名认领（exes[0] 是产品真身；兜底候选只认领完整路径，见上）
    skip.insert(crate::discover::norm(&exe_name(a)));
    for x in &a.exes {
        skip.insert(crate::discover::norm_path(&expand(x).to_string_lossy()));
    }
    // 本机覆盖后的真实 exe 也要认领：只认**完整路径**，不认裸文件名——
    // 千问办公覆盖后可能是 Launcher.exe，裸文件名会误吞别家同名启动器。
    if let Some(p) = resolve_exe(a) {
        skip.insert(crate::discover::norm_path(&p.to_string_lossy()));
    }
}

/// 内置条目的认领键。`installed` 决定哪些条目有资格占名字：
/// 跨机收录只能让**本机真的能解析到 exe** 的条目认领；否则别的机器上新装的
/// 同名程序会被直接跳过，而那个内置条目自己的路径又不存在，最后就是
/// 「盘点看得见、列表收不进来」。测试用 `|_| true` 模拟"全部已安装"来验身份键。
pub(crate) fn claimed_names_for(
    curated: &[AppDef],
    installed: &dyn Fn(&AppDef) -> bool,
) -> std::collections::HashSet<String> {
    let mut skip: std::collections::HashSet<String> = std::collections::HashSet::new();
    for a in curated {
        if !installed(a) {
            continue;
        }
        add_claim_keys(&mut skip, a);
    }
    skip
}

pub fn manual_claimed_names() -> std::collections::HashSet<String> {
    let mut skip = claimed_names_for(&apps(), &|_| true);
    for a in custom_apps() {
        add_claim_keys(&mut skip, &a);
    }
    skip.insert(crate::discover::norm("agent-cockpit"));
    skip
}

/// 本机实际可用的认领键：失效的内置或自定义路径都不能挡住迁机后的扫描。
pub fn local_claimed_names() -> std::collections::HashSet<String> {
    let local: Vec<AppDef> = apps().into_iter().chain(custom_apps()).collect();
    let mut skip = claimed_names_for(&local, &|a| resolve_exe(a).is_some());
    skip.insert(crate::discover::norm("agent-cockpit"));
    skip
}

/// 盘点/快捷方式找回的新 exe，能对应到一个**本机还没装上的内置条目**时，
/// 返回该内置条目的 id，由调用方写成本机路径覆盖，而不是再生成一张重复卡。
pub(crate) fn adoption_target(
    curated: &[AppDef],
    installed: &dyn Fn(&AppDef) -> bool,
    name: &str,
    exe: &str,
) -> Option<String> {
    use crate::inventory::classifier::{known_match, KnownProduct, ProgramTrace};
    let trace = ProgramTrace { name: name.into(), path: exe.into(), executable: true, ..Default::default() };
    let products = curated.iter().map(|a| {
        let mut exe_names = a.exes.clone();
        if a.kind == "cli" { exe_names.push(format!("{}.cmd", a.id)); }
        KnownProduct { id:a.id.clone(), name:a.name.clone(), exe_names }
    }).collect::<Vec<_>>();
    let (id, _) = known_match(&trace, &products)?;
    curated.iter().any(|a| a.id == id && !installed(a)).then_some(id)
}

fn save_discovered_seen(list: &[AppDef]) {
    let _ = save_discovered_seen_checked(list);
}

fn save_discovered_seen_checked(list: &[AppDef]) -> Result<(), String> {
    let mut cfg = load_config();
    cfg["discovered_apps"] = serde_json::to_value(list).map_err(|e| e.to_string())?;
    save_config_checked(&cfg)
}

/// 把本次扫描结果与历史快照合并：
/// - 新出现的程序记 first_seen（用于侧栏「新」标记）
/// - 历史收录过、这次没扫到且 exe 已消失的，保留下来（识别为「已卸载」）
/// - 历史收录过、这次没扫到但 exe 还在的（如快捷方式被删），照旧保留为已安装
fn discovery_history_key(app: &AppDef) -> String {
    if app.id.starts_with("auto-inventory-") { app.id.clone() }
    else { app.exes.first().map(|s| crate::discover::norm_path(s)).unwrap_or_default() }
}

pub fn set_discovered(fresh: Vec<AppDef>) {
    let _ = set_discovered_checked(fresh);
}

/// 历史快照里的这条记录是不是已经被手工适配（内置/手动登记）认领了。
///
/// 通用发现的条目（`auto-inventory-`）原来是**无条件**豁免的，理由是"共享宿主的两条
/// 快捷方式不能因 exe 同名互吞"。可这条豁免也放过了另一种情况：内置产品已经通过
/// 本机路径覆盖认回了这个 exe（Coze 装在 D 盘就是），历史里那两张 auto 卡却永远摘不掉，
/// 侧栏就一直挂着"Coze 1.1.53"和「扣子」两张指向同一个 exe 的卡（2026-12-12 用户报的）。
///
/// 现在 auto 条目按**绝对路径或显示名**认领（不看裸 exe 文件名）：共享宿主上没有任何
/// 内置产品认领那个路径时，两条入口照旧各自留着；一旦内置产品接管了这个 exe，
/// 历史里的重复卡就跟着退出——与 `merge_extra_apps` 对非 auto 条目的判据保持一致。
fn claimed_history_entry(claimed: &std::collections::HashSet<String>, a: &AppDef) -> bool {
    if a.id.starts_with("auto-inventory-") {
        return claimed.contains(&crate::discover::norm(&a.name))
            || a.exes.first().is_some_and(|x| claimed.contains(&crate::discover::norm_path(x)));
    }
    claimed.contains(&crate::discover::norm(&exe_name(a)))
        || a.exes.first().is_some_and(|x| claimed.contains(&crate::discover::norm_path(x)))
}

pub(crate) fn set_discovered_checked(fresh: Vec<AppDef>) -> Result<(), String> {
    reconcile_discovered(fresh, &Default::default())
}

// 一次合并本轮收录、人工排除与历史记录，只写一次配置。
pub(crate) fn reconcile_discovered(fresh: Vec<AppDef>, rejected: &std::collections::HashSet<String>) -> Result<(), String> {
    let now = now_secs();
    // 手工适配已认领的 exe（主文件名或解析后的绝对路径）：历史快照里撞上的条目不再保留。
    // 这种条目本来就被 all_apps_raw 的同名去重遮蔽（界面上看不见），留着只会在 config 里堆僵尸——
    // 产品改名升级（TraeWork→TRAE CN，2026-10-11）后，同一个 exe 会先后记成两个 id；
    // 修正内置条目的 exe 之后（workbuddy-intl 改指 WorkBuddyAI.exe，2026-10-11），
    // 原先被错误登记遮蔽的 auto-workbuddyai 也得跟着摘掉，不然它又浮出来和内置条目并列。
    // 主文件名按 norm 比、绝对路径按归一化（大小写/分隔符）比；不按显示名，
    // 同名不同 exe 的程序（便携版等）是两个东西，别误删。
    let claimed = local_claimed_names();
    let mut prev: std::collections::HashMap<String, AppDef> = discovered_seen()
        .into_iter()
        .filter(|a| !rejected.contains(&a.id) && !claimed_history_entry(&claimed, a))
        .map(|a| {
            let key = discovery_history_key(&a);
            (key, a)
        })
        .collect();
    let mut out: Vec<AppDef> = Vec::new();
    for mut a in fresh {
        let key = discovery_history_key(&a);
        match prev.remove(&key) {
            Some(p) => {
                a.first_seen = p.first_seen.max(1);
                a.seen = p.seen;   // 用户已经点开看过，下次扫描也别再标「新」
            }
            None => {
                if a.first_seen == 0 {
                    a.first_seen = now;
                }
            }
        }
        out.push(a);
    }
    out.extend(prev.into_values());
    out.sort_by(|a, b| a.name.cmp(&b.name));
    save_discovered_seen_checked(&out)?;
    let mut g = match discovered_cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *g = out;
    drop(g);
    crate::appcache::invalidate();
    Ok(())
}

pub fn discovered() -> Vec<AppDef> {
    let cached = match discovered_cache().lock() {
        Ok(g) => g.clone(),
        Err(p) => p.into_inner().clone(),
    };
    if !cached.is_empty() {
        return cached;
    }
    // 本次会话还没扫过：用持久化快照顶上，保证启动瞬间侧栏就有已发现的程序
    let seen = discovered_seen();
    let mut g = match discovered_cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    *g = seen.clone();
    seen
}

/// 「清理记录」：把某条自动发现的程序从列表与快照里摘掉（不碰账号目录）
pub fn forget_discovered(app_id: &str) -> bool {
    forget_discovered_checked(app_id).unwrap_or(false)
}

pub(crate) fn forget_discovered_checked(app_id: &str) -> Result<bool, String> {
    let mut seen = discovered_seen();
    let before = seen.len();
    seen.retain(|a| a.id != app_id);
    if seen.len() == before {
        return Ok(false);
    }
    save_discovered_seen_checked(&seen)?;
    let mut g = match discovered_cache().lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    g.retain(|a| a.id != app_id);
    Ok(true)
}

/// 用户点开看过某条自动收录的程序：记下来，侧栏不再标「新」。
/// 只在第一次点开时写盘，避免每次点击都动 config.json。
pub fn mark_seen(app_id: &str) -> bool {
    let mut list = discovered_seen();
    let mut hit = false;
    for a in list.iter_mut() {
        if a.id == app_id && !a.seen {
            a.seen = true;
            hit = true;
        }
    }
    if hit {
        save_discovered_seen(&list);
        let mut g = match discovered_cache().lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        for a in g.iter_mut() {
            if a.id == app_id {
                a.seen = true;
            }
        }
    }
    hit
}

/// 用户手动登记的程序：自动扫描认不出的那些（绿色版、没建快捷方式、名字不含 AI 关键词）
pub fn custom_apps() -> Vec<AppDef> {
    load_config()
        .get("custom_apps")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let exe = c.get("exe")?.as_str()?;
            let name = c.get("name")?.as_str()?;
            if exe.is_empty() || name.is_empty() {
                return None;
            }
            Some(AppDef {
                id: custom_id(name),
                name: name.to_string(),
                kind: c.get("kind").and_then(|v| v.as_str()).unwrap_or("plain").to_string(),
                exes: vec![exe.to_string()],
                env: String::new(),
                discovered: false,
                isolatable: c.get("isolatable").and_then(|v| v.as_bool()).unwrap_or(false),
                profile: c.get("profile").and_then(|v| v.as_str()).map(String::from),
                first_seen: 0,
                seen: true,   // 手工登记的从不标「新」
            })
        })
        .collect()
}

pub fn custom_id(name: &str) -> String {
    format!("custom-{}", crate::discover::slug(name))
}

/// 按可执行文件同目录的特征判断能不能用 --user-data-dir 多开
pub fn make_custom(name: &str, exe: &str) -> AppDef {
    let cli = Path::new(exe).extension().is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let chromium = !cli && crate::discover::is_chromium(Path::new(exe));
    AppDef {
        id: custom_id(name),
        name: name.to_string(),
        kind: if cli { "cli" } else if chromium { "electron" } else { "plain" }.to_string(),
        exes: vec![exe.to_string()],
        env: String::new(),
        discovered: false,
        isolatable: crate::discover::can_auto_isolate(name, exe, chromium),
        profile: if cli || crate::discover::is_xiaoai(name, exe) {
            None
        } else {
            crate::discover::detect_profile(name)
        },
        first_seen: 0,
        seen: true,
    }
}

pub fn save_custom(def: &AppDef) -> Result<(), String> {
    let mut cfg = load_config();
    let mut list = cfg
        .get("custom_apps")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let exe = def.exes.first().cloned().unwrap_or_default();
    list.retain(|c| {
        c.get("id").and_then(|v| v.as_str()) != Some(&def.id)
            && c.get("exe").and_then(|v| v.as_str()) != Some(&exe)
    });
    list.push(json!({
        "id": def.id, "name": def.name, "exe": exe, "kind": def.kind,
        "isolatable": def.isolatable, "profile": def.profile,
    }));
    cfg["custom_apps"] = json!(list);
    save_config_checked(&cfg)
}

/// 只从列表里摘掉，账号目录与实例档案一律不动
pub fn remove_custom(app_id: &str) -> bool {
    let mut cfg = load_config();
    let mut list = cfg
        .get("custom_apps")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let before = list.len();
    list.retain(|c| c.get("id").and_then(|v| v.as_str()) != Some(app_id));
    if list.len() == before {
        return false;
    }
    cfg["custom_apps"] = json!(list);
    save_config(&cfg);
    true
}

/// 手工适配的 + 手动添加的 + 自动发现的；同一可执行文件只留靠前的那份。
/// 认领键与 manual_claimed_names 同一套判据：exe 文件名 + **全部候选解析后的绝对路径**
/// （大小写/分隔符归一）。只按文件名会漏：千问办公内置条目主 exe 是版本目录里的
/// QwenWorkCN.exe，自动发现那条记的是启动壳 Launcher.exe——名字键对不上，
/// 靠 Launcher.exe 的完整路径键才能把它遮蔽掉。
pub fn all_apps_raw() -> Vec<AppDef> {
    crate::appcache::all_apps_raw()
}

/// 真正合并三份清单的本体。走 `appcache` 的短时缓存——直接调它会绕过缓存。
pub fn all_apps_raw_uncached() -> Vec<AppDef> {
    let extra: Vec<AppDef> = custom_apps().into_iter().chain(discovered()).collect();
    merge_extra_apps(apps(), extra, &|a| resolve_exe(a).is_some())
}

/// 内置条目 + 手动/自动条目合并。`installed` 决定内置条目有没有资格按 exe 名去重：
/// 没装的内置条目路径本来就是失效的，不能因为名字相同把本机真正能跑的那条藏掉。
fn merge_extra_apps(
    base: Vec<AppDef>,
    extra: Vec<AppDef>,
    installed: &dyn Fn(&AppDef) -> bool,
) -> Vec<AppDef> {
    let mut out = base;
    let mut taken: std::collections::HashSet<String> = out
        .iter()
        // 只有本机能解析到的内置条目才占 exe 名；失效的内置条目不能把同名的
        // 自动/手动条目藏掉（换台电脑装到官方默认位置时就是这种情况）。
        .filter(|a| installed(a))
        .flat_map(|a| {
            let mut v = vec![exe_name(a).to_lowercase()];
            if let Some(p) = resolve_exe(a) {
                // 只按完整路径认覆盖后的 exe；裸文件名可能是通用的 Launcher.exe
                v.push(crate::discover::norm_path(&p.to_string_lossy()));
            }
            v.extend(
                a.exes
                    .iter()
                    .map(|x| crate::discover::norm_path(&expand(x).to_string_lossy())),
            );
            v
        })
        .collect();
    for d in extra {
        // 通用发现已经按产品+安装位置+入口建立稳定身份。共享宿主的两条
        // 快捷方式不能再因 exe 同名合并；内置产品认领在候选层完成。
        if d.id.starts_with("auto-inventory-") {
            if !out.iter().any(|a| a.id == d.id) { out.push(d); }
            continue;
        }
        let path_hit = d
            .exes
            .first()
            .map(|x| taken.contains(&crate::discover::norm_path(x)))
            .unwrap_or(false);
        let filename = exe_name(&d).to_lowercase();
        if !path_hit && (crate::discover::generic_exe(&filename) || taken.insert(filename)) {
            out.push(d);
        }
    }
    out
}

/// 所有已知程序（手工适配 + 手动添加）认领的档案目录（归一化键）。
/// 自动发现猜目录时必须避开：抢了**别人**的默认目录，之后「沿用本机原有档案」
/// 会把别人的真档案整个搬走 —— WorkBuddy AI 误认 `.workbuddy` 就这么出过一次事。
pub fn claimed_profile_dirs() -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for a in apps().into_iter().chain(custom_apps()) {
        if let Some(spec) = a.profile.as_deref() {
            for one in spec.split('|').map(str::trim).filter(|s| !s.is_empty()) {
                out.insert(path_key(&one_profile(one).to_string_lossy()));
            }
        }
    }
    out
}

/// 左侧列表的手动次序（把常用的挪到前面）。没列进去的程序按原顺序跟在后面。
pub fn app_order() -> Vec<String> {
    crate::settings::get()
        .get("app_order")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub fn set_app_order(ids: &[String]) {
    let mut cfg = load_config();
    cfg["settings"]["app_order"] = json!(ids);
    save_config(&cfg);
}

/// 按用户排的次序稳定排序：排过的排前面并保持他们之间的顺序，没排过的原样跟在后面
pub fn sort_apps(out: &mut Vec<AppDef>) {
    let order = app_order();
    if order.is_empty() {
        return;
    }
    out.sort_by_key(|a| order.iter().position(|x| *x == a.id).unwrap_or(order.len()));
}

/// 各家 Agent 的限时/每日福利活动（"Qoder 每天免费用 Qwen3.8-Max"这类）。
/// 这类信息官方没有接口，全靠手动记一条，所以存一个独立小文件，坏了也不影响账号档案。
pub fn perks_file() -> PathBuf {
    base_dir().join("perks.json")
}

pub fn load_perks() -> Vec<Value> {
    read_perks(&perks_file()).unwrap_or_default()
}

fn read_perks(path: &Path) -> Result<Vec<Value>, String> {
    match fs::File::open(path) {
        Ok(file) => serde_json::from_reader(file).map_err(|e| format!("福利与邀请数据读取失败：{e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("福利与邀请文件打不开：{e}")),
    }
}

// 两个写入动作由 commands 的 CMD_LOCK 串行执行。读取失败时保留原文件。
pub(super) fn change_perks(change: impl FnOnce(&mut Vec<Value>) -> Result<(), String>) -> Result<(), String> {
    let path = perks_file();
    let mut list = read_perks(&path)?;
    change(&mut list)?;
    fs::create_dir_all(base_dir()).map_err(|e| e.to_string())?;
    let tmp = tempfile::NamedTempFile::new_in(base_dir()).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file(), &list).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| format!("福利与邀请保存失败：{}", e.error))?;
    Ok(())
}

pub(super) fn put_perk(list: &mut Vec<Value>, p: &Value) -> Result<(), String> {
    let field = |key: &str| p[key].as_str().unwrap_or("").trim();
    let id = field("id");
    let app = field("app");
    let name = field("name");
    let invite = field("kind") == "invite";
    let title = if invite { name } else { field("title") };
    if invite {
        if app.is_empty() || name.is_empty() { return Err("邀请链接要绑定程序和账号".into()); }
        if field("url").is_empty() { return Err("邀请链接不能为空".into()); }
        if list.iter().any(|row| row["kind"] == "invite" && row["app"] == app
            && row["name"] == name && (id.is_empty() || row["id"] != id)) {
            return Err("这个账号已登记邀请链接，请编辑已有记录或选择其他账号".into());
        }
    } else if title.is_empty() {
        return Err("福利内容不能为空".into());
    }
    let mut item = json!({
        "kind": if invite { "invite" } else { "perk" }, "app": app, "name": name,
        "title": title, "detail": field("detail"), "url": field("url"),
        "ends_on": field("ends_on"), "daily": p["daily"].as_bool().unwrap_or(false),
    });
    if id.is_empty() {
        let mut n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_nanos();
        loop {
            let candidate = format!("p{n}");
            if !list.iter().any(|row| row["id"].as_str() == Some(&candidate)) {
                item["id"] = candidate.into();
                break;
            }
            n += 1;
        }
        list.push(item);
    } else {
        let existing = list.iter_mut().find(|row| row["id"] == id)
            .ok_or("这条记录已经删除，请重新添加")?;
        item["id"] = id.into();
        *existing = item;
    }
    Ok(())
}

pub fn hidden() -> Vec<String> {
    load_config()
        .get("hidden")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

pub fn set_hidden(app_id: &str, hide: bool) {
    let mut cfg = load_config();
    let mut list: Vec<String> = cfg
        .get("hidden")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    if hide {
        if !list.iter().any(|x| x == app_id) {
            list.push(app_id.to_string());
        }
    } else {
        list.retain(|x| x != app_id);
    }
    cfg["hidden"] = json!(list);
    save_config(&cfg);
}

/// 「显示未安装的程序」开关。默认关：登记表里补进来的那批官方默认路径的产品，
/// 在没装的机器上不该占侧栏格子（见 worth_showing）。
pub fn set_show_uninstalled(on: bool) {
    let mut cfg = load_config();
    cfg["show_uninstalled"] = json!(on);
    save_config(&cfg);
}

pub fn show_uninstalled() -> bool {
    load_config()["show_uninstalled"].as_bool().unwrap_or(false)
}

/// 侧栏展示用：排除被用户屏蔽的条目
/// 一条产品在界面上值不值得占一格：装了、或被自动发现过、或名下已经有账号卡。
/// 2026-10-16 照着 cockpit-tools 的平台清单补进一批（Antigravity / Cursor / Kiro /
/// Windsurf / GitHub Copilot / Zed / Grok / CodeBuddy / Trae 系）之后，这台机器上
/// 大多数都没装——**它们必须被登记**（换台装了的机器要能自动认出来、路径与档案目录都是对的），
/// 但不该在没装的机器上把侧栏塞满。想看得见去 设置 → 高级 → 「显示未安装的程序」。
/// 判据只认三件磁盘事实，不看"登记表里有没有"——否则刚补进来的这批会全部冒出来。
pub(crate) fn worth_showing(a: &AppDef) -> bool {
    if a.discovered {
        return true;
    }
    if let Some(path) = resolve_exe(a) {
        if a.id != "github-copilot" || has_copilot(&path) { return true; }
    }
    if std::fs::read_dir(instances_dir(&a.id))
        .map(|rd| {
            rd.filter_map(|e| e.ok()).any(|e| {
                e.path().extension().map(|x| x == "json").unwrap_or(false)
            })
        })
        .unwrap_or(false)
    {
        return true;
    }
    // 没有 exe 也可能是"本机还在用"：CLI 内核型产品把会话写在运行时家目录
    // （CodeBuddy 的 ~\.codebuddy\projects），桌面端卸了/没装都不影响这些记录存在。
    // 只认 projects/ 这一种明确形态，别的候选目录（{APPDATA}\xxx）普遍存在，不能当判据。
    a.profile
        .as_deref()
        .map(|spec| {
            spec.split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .any(|one| one_profile(one).join("projects").is_dir())
        })
        .unwrap_or(false)
}

pub fn all_apps() -> Vec<AppDef> {
    let h = hidden();
    let show_all = load_config()["show_uninstalled"].as_bool().unwrap_or(false);
    all_apps_raw()
        .into_iter()
        .filter(|a| !h.iter().any(|x| x == &a.id))
        .filter(|a| show_all || worth_showing(a))
        .collect()
}

/// 侧栏收成图标条时用的短名（首字母会撞车：三个 Q）
pub fn short_name(app_id: &str) -> &'static str {
    match app_id {
        "qoder" => "Q",
        "qoder-cn" => "Q中",
        "qoder-cn-ide" => "QIDE",
        "workbuddy" => "WB",
        "workbuddy-intl" => "WAI",
        "astudio" => "AS",
        "minimax" => "MM",
        "traework-cn" => "TC",
        "zcode" => "ZC",
        "codex" => "CX",
        "claude" => "CC",
        "claude-desktop" => "CL",
        "qwenwork" => "QW",
        "dsh" => "DSH",
        "marvis" => "MV",
        "xiaomi-mimo" => "XM",
        "opencode" => "OC",
        // 2026-10-16 补齐的那批：首字母会撞（T/C/Q 各三家），所以都留两三个字母
        "antigravity" => "AG",
        "coze" => "CZ",
        "bohrium" => "玻尔",
        "raccoon" => "小浣熊",
        "cursor" => "CU",
        "kiro" => "KI",
        "windsurf" => "WS",
        "github-copilot" => "GH",
        "zed" => "ZD",
        "grok" => "GK",
        "codebuddy" => "CB",
        "codebuddy-cn" => "CB中",
        "trae" => "TR",
        "trae-solo" => "TS",
        "trae-solo-cn" => "TS中",
        _ => "?",
    }
}

/// 自动发现的程序没有预置短名，取名称各词首字母（最多 3 个）
pub fn short_of(app: &AppDef) -> String {
    let fixed = short_name(&app.id);
    if fixed != "?" {
        return fixed.to_string();
    }
    let initials: String = app
        .name
        .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
        .filter(|w| !w.is_empty())
        .take(3)
        .map(|w| w.chars().next().unwrap_or('?'))
        .collect();
    if initials.chars().count() >= 2 {
        initials.to_uppercase()
    } else {
        app.name.chars().take(3).collect::<String>().to_uppercase()
    }
}

pub fn home() -> PathBuf {
    dirs_home().unwrap_or_else(|| PathBuf::from("."))
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// 档案目录可能坐落在的三个顶层位置。换号入口（junction）只会被建在这三处，
/// 迁移数据根时要改的入口链接、以及自动发现探测档案，都按这三层找。
/// APPDATA / LOCALAPPDATA 缺失时（被别的程序唤起的子进程常有这问题）直接跳过，
/// 不能退化成相对路径，那样会把当前工作目录当成档案区。
pub fn profile_search_dirs() -> Vec<PathBuf> {
    let mut out = vec![home()];
    for k in ["APPDATA", "LOCALAPPDATA"] {
        if let Some(v) = std::env::var_os(k) {
            let p = PathBuf::from(v);
            if p.is_absolute() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// 展开路径模板。`{APPDATA}` / `{LOCALAPPDATA}` / `{USERPROFILE}` 都支持——
/// Qoder 系的登录档案在 `%APPDATA%` 下，不能只认 LOCALAPPDATA。
pub(crate) fn expand(p: &str) -> PathBuf {
    let la = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let ad = std::env::var("APPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let pf86 = std::env::var("ProgramFiles(x86)")
        .unwrap_or_else(|_| r"C:\Program Files (x86)".into());
    let sd = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let up = home().to_string_lossy().into_owned();
    let s = p
        .replace("{LOCALAPPDATA}", &la)
        .replace("{APPDATA}", &ad)
        .replace("{PROGRAMFILES_X86}", &pf86)
        .replace("{PROGRAMFILES}", &pf)
        .replace("{SYSTEMDRIVE}", &sd)
        .replace("{USERPROFILE}", &up);
    // 模板（和 exes 列表）里惯用正斜杠，这里统一落成 Windows 规范形式：
    // 界面上显示、写进 config.json 的路径才不会一半 `\` 一半 `/`
    #[cfg(windows)]
    let s = s.replace('/', "\\");
    PathBuf::from(s)
}

/// MSIX 应用的安装目录带版本号（`OpenAI.Codex_26.1013.4894.0_x64__2p2nqsd0c76g0`），
/// 每次升级整段换名字——登记路径只能写通配。这里只支持**路径里一个 `*`**：
/// 命中前缀+后缀的兄弟目录里取修改时间最新的那个（升级后旧的通常还在，会残留）。
///
/// 但对 MSIX 包「最新目录」不等于「能用」：商店更新分两步，先把新版本 Stage 到
/// `WindowsApps`（目录和文件全齐、mtime 最新），再往 AppModel Repository 写注册。
/// 中间这段时间（本机 2026-11-25 实测：Codex 26.1120.6357.0 07:13 Stage 完成，
/// 08:48 仍未注册）按 mtime 挑就会挑中未注册的包，越过了启动链路
/// （`chatgpt-launch.ps1` 会拿 `Get-AppxPackage` 校验传进来的 exe）直接报
/// 「The selected Codex Store executable is not registered」。
/// 所以：有已注册的候选就只在已注册里挑最新的；一个都没有才退回纯 mtime（老行为）。
fn glob_best(pattern: &Path, registered: &impl Fn(&Path) -> bool) -> Option<(bool, PathBuf)> {
    let wildcard_dir = pattern.ancestors().find(|p| {
        p.file_name().is_some_and(|n| n.to_string_lossy().contains('*'))
    })?;
    let wildcard = wildcard_dir.file_name()?.to_str()?.to_ascii_lowercase();
    let (head, tail) = wildcard.split_once('*')?;
    let root = wildcard_dir.parent()?;
    let suffix = pattern.strip_prefix(wildcard_dir).ok()?;
    let msix = root.file_name().is_some_and(|n| n.eq_ignore_ascii_case("WindowsApps"));
    fs::read_dir(root).ok()?.flatten().filter_map(|entry| {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.starts_with(head) || !name.ends_with(tail) { return None; }
        let dir = entry.path();
        let exe = if suffix.as_os_str().is_empty() { dir.clone() } else { dir.join(suffix) };
        if !exe.is_file() { return None; }
        let modified = entry.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        Some((!msix || registered(&dir), modified, exe))
    }).max().map(|(usable, _, exe)| (usable, exe))
}

/// 这个 MSIX 包（目录名就是 PackageFullName）是否**已注册给当前用户**。
/// 只看 HKCU 的 AppModel Repository——Stage 完但没提交的包不会出现在这里。
#[cfg(windows)]
fn msix_registered(dir: &Path) -> bool {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let Some(full_name) = dir.file_name() else { return false };
    let key = Path::new(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages").join(full_name);
    let Ok(package) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(key, KEY_READ) else { return false };
    // 同一包名可残留在旧卷；启动脚本比对的是实际 InstallLocation。
    package.get_value::<std::ffi::OsString, _>("PackageRootFolder")
        .is_ok_and(|root| Path::new(&root).components().map(|c| c.as_os_str().to_ascii_lowercase())
            .eq(dir.components().map(|c| c.as_os_str().to_ascii_lowercase())))
}

#[cfg(not(windows))]
fn msix_registered(_dir: &Path) -> bool {
    false
}

pub fn resolve_exe(app: &AppDef) -> Option<PathBuf> {
    // 解析可执行文件要 glob 扫目录 + 读 `.qoder-versions`，一次几十毫秒。
    // `all_apps()` 的过滤和 `build_state` 的每条记录都要问一遍，
    // 缓存几秒足够挡住同一轮里的重复探测。
    let cache_key = format!("{}|{}", app.id, app.exes.join(";"));
    let mut cache = RESOLVE_CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, path)) = cache.get(&cache_key) {
        if at.elapsed() < RESOLVE_TTL { return path.clone(); }
    }
    let found = resolve_exe_uncached(app);
    cache.retain(|_, (at, _)| at.elapsed() < RESOLVE_TTL);
    cache.insert(cache_key, (Instant::now(), found.clone()));
    found
}

static RESOLVE_CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<PathBuf>)>>> = OnceLock::new();
const RESOLVE_TTL: std::time::Duration = std::time::Duration::from_secs(5);

fn resolve_exe_uncached(app: &AppDef) -> Option<PathBuf> {
    let saved = exe_overrides().get(&app.id).map(PathBuf::from);
    let base = select_exe(app, saved.as_deref(), &msix_registered)?;
    Some(newest_update(&base).unwrap_or(base))
}

// 路径覆盖和历史启动入口都要过同一个检查，避免修好了主程序却仍启动旧宿主。
pub(crate) fn wrong_host(id: &str, path: &Path) -> bool {
    let leaf = path.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    matches!((id, leaf.as_str()),
        ("codex-desktop", "firefox.exe" | "chrome.exe" | "msedge.exe" | "brave.exe" | "opera.exe")
        | ("workbuddy", "workbuddysharetarget.exe"))
}

fn select_exe(app: &AppDef, saved: Option<&Path>, registered: &impl Fn(&Path) -> bool) -> Option<PathBuf> {
    // 本机修过的路径优先：内置候选写的是官方默认位置，换台机器/换安装盘后
    // 由盘点或手动添加写一条覆盖，不必去改共享的内置清单。
    let mut saved_pattern = None;
    let mut saved_fallback = None;
    // 旧扫描可能仅凭快捷方式标题认领了浏览器或分享组件。保留原配置供回退。
    if let Some(exe) = saved.filter(|p| !wrong_host(&app.id, p)) {
        let store = exe.ancestors().find(|dir| dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("WindowsApps")));
        if let Some(root) = store.filter(|_| app.id == "codex-desktop") {
            if let Some(package) = codex_package_for_exe(root, exe).filter(|_| exe.is_file()) {
                if registered(package) { return Some(exe.to_owned()); }
                saved_fallback = Some(exe.to_owned());
            }
            // 覆盖路径可能来自其他盘；即使旧版本已被删除，也要搜索该卷。
            saved_pattern = Some(root.join("OpenAI.Codex_*__2p2nqsd0c76g0").join("app").join("ChatGPT.exe"));
        } else if exe.is_file() {
            return Some(exe.to_owned());
        }
    }
    let mut fallback = None;
    for path in saved_pattern.into_iter().chain(app.exes.iter().map(|p| expand(p))) {
        if path.is_file() { return Some(path); }
        if let Some((usable, exe)) = glob_best(&path, registered) {
            if usable || app.id != "codex-desktop" { return Some(exe); }
            fallback.get_or_insert(exe);
        }
    }
    fallback.or(saved_fallback)
}

fn codex_package_for_exe<'a>(root: &Path, exe: &'a Path) -> Option<&'a Path> {
    let app = exe.parent()?;
    let package = app.parent()?;
    let name = package.file_name()?.to_str()?.to_ascii_lowercase();
    (package.parent() == Some(root)
        && name.starts_with("openai.codex_") && name.ends_with("__2p2nqsd0c76g0")
        && app.file_name()?.eq_ignore_ascii_case("app")
        && exe.file_name()?.eq_ignore_ascii_case("ChatGPT.exe")).then_some(package)
}

fn exe_override_file() -> PathBuf {
    base_dir().join("exe-overrides.json")
}

fn profile_override_file() -> PathBuf {
    base_dir().join("profile-overrides.json")
}

/// 有些客户端把「档案在哪」写死在启动参数里（商汤小浣熊的 `--client-profile`）：
/// 光把目录搬到别的盘不够，启动时还得把新位置喂回去，否则它按默认位置重建一份，
/// 连带把 python/node/Chromium 整套运行时重装一遍（C 盘多出 3 GB / 4.3 万文件，
/// 且它拒绝联接，C 侧接不住）。
/// **默认应当留空**：小浣熊的档案就该在 `~/.office-raccoon`，搬走之后每次自动更新
/// 都会被升级器那次无参自启打回默认位置并分叉（2026-11-25 又踩一次，已搬回）。
/// 这张表只在用户明确要求搬走、且接受"每次升级后补快捷方式"时才有值。
/// 覆盖表独立于 config.json，键是 app_id，值是目录绝对路径：
///     {"raccoon": "D:\\某个真实目录"}      ← 目录不能是联接，客户端会自检拒掉
/// 没有这个文件、没有该键、目录不存在、或给的是相对路径时一律 None —— 不改动任何原有启动行为。
pub fn launch_profile_override(app_id: &str) -> Option<PathBuf> {
    profile_override_in(&profile_override_file(), app_id)
}

fn profile_override_in(file: &Path, app_id: &str) -> Option<PathBuf> {
    let text = fs::read_to_string(file).ok()?;
    let table: Value = serde_json::from_str(&text).ok()?;
    let raw = table.get(app_id)?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = PathBuf::from(raw);
    // 相对路径不认：启动参数的语义是绝对目录，猜相对路径只会落到别处去。
    if !dir.is_absolute() || !dir.is_dir() {
        return None;
    }
    Some(dir)
}

fn exe_overrides_cache() -> &'static std::sync::Mutex<Option<std::collections::HashMap<String, String>>> {
    static C: std::sync::OnceLock<
        std::sync::Mutex<Option<std::collections::HashMap<String, String>>>,
    > = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(None))
}

fn exe_overrides() -> std::collections::HashMap<String, String> {
    let mut g = exe_overrides_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some(m) = &*g {
        return m.clone();
    }
    let m: std::collections::HashMap<String, String> = fs::read_to_string(exe_override_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    *g = Some(m.clone());
    m
}

fn save_exe_overrides(m: &std::collections::HashMap<String, String>) {
    let _ = fs::create_dir_all(base_dir());
    let p = exe_override_file();
    let tmp = p.with_extension("json.tmp");
    if let Ok(s) = serde_json::to_string_pretty(m) {
        if fs::write(&tmp, s).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}

/// 记下这台机器上某个内置产品的真实 exe 位置。文件独立存放，
/// 不跟 config.json 抢写（那边有整份覆盖的老问题）。
pub(crate) fn set_exe_override_checked(app_id: &str, exe: &str) -> Result<(), String> {
    use std::io::Write;
    if app_id.is_empty() || !Path::new(exe).is_file() { return Err("产品路径无效".into()); }
    let mut map = exe_overrides();
    map.insert(app_id.into(), exe.into());
    fs::create_dir_all(base_dir()).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(base_dir()).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), &map).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(exe_override_file()).map_err(|e| e.error.to_string())?;
    *exe_overrides_cache().lock().unwrap_or_else(|p| p.into_inner()) = Some(map);
    invalidate_app_paths();
    Ok(())
}

// 扩展可能随当前 VS Code 内置，也可能由用户安装。只读清单和入口，
// 不启动编辑器，不读取账号，不把旧版本目录或 PATH 中的 copilot-shim 当作证明。
fn copilot_manifest(dir: &Path) -> bool {
    let manifest = dir.join("package.json");
    if !fs::metadata(&manifest).is_ok_and(|m| m.is_file() && m.len() <= 4 * 1024 * 1024) { return false; }
    let Some(data) = fs::read(manifest).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { return false };
    if !data["publisher"].as_str().is_some_and(|p| p.eq_ignore_ascii_case("github"))
        || !matches!(data["name"].as_str(), Some("copilot" | "copilot-chat")) { return false; }
    let Some(main) = data["main"].as_str().filter(|m| !m.is_empty()) else { return false };
    if !Path::new(main).components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir)) {
        return false;
    }
    dir.join(main).is_file() || dir.join(format!("{main}.js")).is_file()
}

fn detect_copilot(code: &Path, user_extensions: &Path) -> bool {
    let Some(root) = code.parent() else { return false; };
    if !code.file_name().is_some_and(|s| s.eq_ignore_ascii_case("Code.exe")) { return false; }
    let layout = fs::read_to_string(root.join("Code.VisualElementsManifest.xml")).unwrap_or_default();
    let version = layout.split_whitespace().find_map(|s| s.strip_prefix("Square150x150Logo=\""))
        .and_then(|s| s.split_once(['\\','/']))
        .map(|(dir, _)| dir).filter(|s| (7..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()));
    let bundled = version.map_or_else(|| root.to_owned(), |dir| root.join(dir)).join("resources/app/extensions");
    if ["copilot","github.copilot","github.copilot-chat"].iter().any(|n| copilot_manifest(&bundled.join(n))) {
        return true;
    }
    let obsolete = fs::read(user_extensions.join(".obsolete")).ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok()).unwrap_or(Value::Null);
    let Ok(entries) = fs::read_dir(user_extensions) else { return false };
    entries.flatten().take(2048).any(|entry| {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        name.starts_with("github.copilot-") && obsolete[&name] != true && copilot_manifest(&entry.path())
    })
}

static COPILOT_CACHE: OnceLock<Mutex<Option<(PathBuf, Instant, bool)>>> = OnceLock::new();
pub(crate) fn has_copilot(code: &Path) -> bool {
    let mut cache = COPILOT_CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some((path, at, found)) = cache.as_ref() {
        if path == code && at.elapsed() < RESOLVE_TTL { return *found; }
    }
    let found = detect_copilot(code, &home().join(".vscode/extensions"));
    *cache = Some((code.to_owned(), Instant::now(), found));
    found
}

#[test]
fn copilot_needs_current_github_extension_and_real_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let code = root.join("Code.exe");
    let user = root.join("extensions");
    let pkg = root.join("b0a88f1ae0/resources/app/extensions/copilot");
    fs::create_dir_all(pkg.join("dist")).unwrap();
    fs::write(&code, b"x").unwrap();
    let manifest = root.join("Code.VisualElementsManifest.xml");
    fs::write(&manifest, r#"<VisualElements ShowNameOnSquare150x150Logo="on" Square150x150Logo="b0a88f1ae0\resources\a.png" />"#).unwrap();
    fs::write(pkg.join("package.json"), br#"{"publisher":"GitHub","name":"copilot-chat","main":"./dist/extension"}"#).unwrap();
    assert!(!detect_copilot(&code, &user));
    fs::write(pkg.join("dist/extension.js"), b"x").unwrap();
    assert!(detect_copilot(&code, &user));
    fs::write(&manifest, r#"<VisualElements Square150x150Logo="c0ffee1234\resources\a.png" />"#).unwrap();
    assert!(!detect_copilot(&code, &user));
    fs::create_dir(&user).unwrap();
    fs::rename(&pkg, user.join("github.copilot-chat-1.2")).unwrap();
    assert!(detect_copilot(&code, &user));
    fs::write(user.join(".obsolete"), br#"{"github.copilot-chat-1.2":true}"#).unwrap();
    assert!(!detect_copilot(&code, &user));
}

pub(crate) fn invalidate_app_paths() {
    if let Some(cache) = COPILOT_CACHE.get() { *cache.lock().unwrap_or_else(|e| e.into_inner()) = None; }
    if let Some(cache) = RESOLVE_CACHE.get() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
    crate::appcache::invalidate();
}

pub fn set_exe_override(app_id: &str, exe: &str) {
    if app_id.is_empty() || exe.is_empty() {
        return;
    }
    let mut m = exe_overrides();
    m.insert(app_id.to_string(), exe.to_string());
    save_exe_overrides(&m);
    *exe_overrides_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(m);
    invalidate_app_paths();
}

pub fn clear_exe_override(app_id: &str) {
    let mut m = exe_overrides();
    if m.remove(app_id).is_none() {
        return;
    }
    save_exe_overrides(&m);
    *exe_overrides_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(m);
    invalidate_app_paths();
}

/// 盘点/快捷方式找回一个 exe：如果它对应某个本机还没装上的内置产品，
/// 就写成该产品的本机路径覆盖，返回内置 id；否则返回 None 交给调用方登记成自定义程序。
pub fn adopt_exe_for_candidate(name: &str, exe: &str) -> Result<Option<String>, String> {
    let all: Vec<_> = custom_apps().into_iter().chain(apps()).collect();
    let Some(target) = adoption_target(&all, &|a| resolve_exe(a).is_some(), name, exe) else {
        return Ok(None);
    };
    set_exe_override_checked(&target, exe)?;
    Ok(Some(target))
}

/// MSIX 的启动身份独立于版本目录。由 Windows 激活已注册主应用，
/// 不直接运行包内 exe，以免丢失包身份而进入另一套资料目录。
pub fn registered_app_id(app_id: &str) -> Option<&'static str> {
    match app_id {
        "claude-desktop" => Some("Claude_pzs8sxrjxfjjc!Claude"),
        _ => None,
    }
}

/// 仅供查看的官方资料位置；不参与 profile、实例建档或目录换号。
pub fn native_data_dir(app_id: &str) -> Option<PathBuf> {
    if app_id != "claude-desktop" {
        return None;
    }
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    if !local.is_absolute() {
        return None;
    }
    Some(local.join("Claude-3p"))
}

/// Qoder 系的更新把新构建放在 `<安装目录>/.qoder-versions/<版本>/<同名 exe>`，顶层那个 exe
/// 可能还是旧版。直接跑顶层会用旧 schema 去开已被新版迁移过的本地库，官方自检弹
/// 「本地数据库版本 85 与当前版本 64 不兼容」然后拒绝启动——所以哪个新跑哪个。
pub fn newest_update(base: &Path) -> Option<PathBuf> {
    let name = base.file_name()?;
    let dir = base.parent()?.join(".qoder-versions");
    let newest = std::fs::read_dir(&dir).ok()?.filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.path().join(name))
        .filter(|p| p.is_file())
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())?;
    let base_t = base.metadata().and_then(|m| m.modified()).ok()?;
    let new_t = newest.metadata().and_then(|m| m.modified()).ok()?;
    (new_t > base_t).then_some(newest)
}

pub fn exe_name(app: &AppDef) -> String {
    app.exes.first().map(PathBuf::from).unwrap_or_default()
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 换号模式：Agent 的登录档案目录（junction 的目标）。
/// 手工适配的可以写 `~/.xxx` 相对名、`{APPDATA}/Xxx` 模板或绝对路径；
/// 多个候选用 `|` 分隔——Qoder 0.4.x 换了壳，登录档案挪到了 `%APPDATA%\com.<bundle>.app.stable`
/// （auth.v1.dat），旧的 VS Code 壳那套 `%APPDATA%\<产品>` 可能还留着但早就没人写了。
/// 见 resolve_profile：挑"真的有登录数据"的那个，认错了就换不动登录。
pub fn profile_dir(app_id: &str) -> Option<PathBuf> {
    let app = app_def(app_id)?;
    let spec = app.profile.as_deref()?;
    if spec.trim().is_empty() {
        return None;
    }
    if let Some(p) = adopted_profile_dir(app_id, spec) {
        return Some(p);
    }
    // 档案被搬到别处（走 `--client-profile` 启动的产品，如商汤小浣熊）：
    // profile-overrides.json 记的是**当前真实位置**，必须优先于登记表里的历史默认值。
    // 否则登记表里的旧路径（C 盘的 ~/.office-raccoon）会一直冒出来——换号提示照着它
    // 念路径、认领账号照着它找目录，而那个目录早就搬走了。
    // 没有覆盖项的产品这里恒为 None，行为不变。
    if let Some(p) = launch_profile_override(app_id) {
        return Some(p);
    }
    if let Some(p) = derived_profile(app_id) {
        return Some(p);
    }
    resolve_profile(app_id, spec)
}

/// 有些产品的资料目录不是固定家目录，而是跟着安装位置走（AStudio 的
/// `<安装目录上一级>/AStudio Data/userdata`）。内置候选只写默认安装位置，
/// 装到别处时从本机 exe 推一次，不再把开发机的绝对路径写进登记表。
fn derived_profile(app_id: &str) -> Option<PathBuf> {
    if app_id != "astudio" {
        return None;
    }
    let exe = resolve_exe(&app_def(app_id)?)?;
    let p = astudio_data_dir(&exe)?;
    p.is_dir().then_some(p)
}

pub(crate) fn astudio_data_dir(exe: &Path) -> Option<PathBuf> {
    let install = exe.parent()?;
    let parent = install.parent()?;
    Some(parent.join("AStudio Data").join("userdata"))
}

/// 这个候选目录上的链接是不是**本产品换号挂上去的入口**。
///
/// 只有目标落在本产品自己的 `instances/<产品>/` 下才算换号——那种必须认它，
/// 否则换号之后解析会漂回另一个"有登录数据"的候选，`swap_clear` 就把备份还到没换过的目录上。
///
/// **指向别处的不算。** Qoder CN 的 `%APPDATA%\QoderCN` 就被一次失败的换号重新接成了
/// 指向同一个真实档案 `com.qodercn.app.stable` 的自指链接（`.cockpit-original` 也还躺在旁边）：
/// `resolve_profile` 每次挑走这个别名 → `shares_one_profile` 又把它当成"已被换号接管" →
/// 卡片掉进「仅可换号」，点切换就去杀整个客户端进程树，而磁盘上一个字节都不需要改。
/// 别名链接必须被看穿，继续按登录数据挑真档案。
///
/// 断链（目标已被删）仍算换号入口：那正是最需要被认出来并修掉的形态（见 swap::self_check）。
fn is_swap_link_in(p: &Path, instances: &Path) -> bool {
    if !is_reparse_point(p) {
        return false;
    }
    match reparse_bound_dir(p) {
        None => true,
        Some(t) => instance_name_under(&t, instances).is_some(),
    }
}

/// 见 `is_swap_link_in`：按本产品自己的 instances 目录判。
pub(crate) fn is_swap_link(app_id: &str, p: &Path) -> bool {
    is_swap_link_in(p, &instances_dir(app_id))
}

fn path_key(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// 「沿用本机原有档案」会把默认目录整个搬进账号目录（记在 seeded_from 里），于是
/// 默认目录本身消失。这时 junction 的目标必须还是**那个空出来的位置**——
/// 否则 resolve_profile 会漂到同产品另一个"还有登录数据"的旧壳目录，
/// 换号换了个没人读的路径，程序照旧起不来。
/// 只在"有候选目录不存在"时才去翻实例档案，正常情况零额外 IO。
fn adopted_profile_dir(app_id: &str, spec: &str) -> Option<PathBuf> {
    let cands: Vec<PathBuf> = spec
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(one_profile)
        .collect();
    if cands.iter().all(|c| c.exists()) {
        return None;
    }
    let src = load_instances(app_id)
        .into_iter()
        .find_map(|m| m["seeded_from"].as_str().map(str::to_string))?;
    pick_adopted(&cands, &[src])
}

fn pick_adopted(cands: &[PathBuf], sources: &[String]) -> Option<PathBuf> {
    let keys: Vec<String> = sources.iter().map(|s| path_key(s)).collect();
    cands
        .iter()
        .find(|c| keys.contains(&path_key(&c.to_string_lossy())))
        .cloned()
}

fn one_profile(p: &str) -> PathBuf {
    if p.starts_with('.') {
        home().join(p)
    } else {
        expand(p)
    }
}

/// 目录是不是 reparse point（junction / symlink）——也就是"已经被换号接管"。
pub(crate) fn is_reparse_point(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(p)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

/// 联接真正指向的目录，前缀 `\\?\` 与 `\??\` 都剥掉（junction 的 SubstituteName 常是后者）。
fn link_target_plain(p: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_link(p).ok()?;
    let s = raw.to_string_lossy().into_owned();
    let s = s
        .strip_prefix(r"\\?\")
        .or_else(|| s.strip_prefix(r"\??\"))
        .unwrap_or(&s)
        .to_string();
    let t = PathBuf::from(s);
    t.exists().then_some(t)
}

/// 这个联接是不是"整体搬家"留下的入口链接。
///
/// 两种联接必须分开看：
/// - **换号残留**：目标在驾驶舱自己的档案库（`instances/`、`backups/`）里，说明这本是换号
///   留下的、却没被记录承认的指针。这类必须继续拦——放过去就是串号。
/// - **整体搬家**：用户把整个数据目录挪到别的盘（如 `~/.zcode` → `D:\AIHome\.zcode`），
///   原位置只留入口指针。这是合法且稳定的状态，不该被当成旧链接拦下来。
///
/// 判据只看"目标在不在档案库之外"，不看盘符、不看是否 verbatim，避免把判据写死成本机路径。
pub(crate) fn is_relocation_link(p: &Path) -> bool {
    if !is_reparse_point(p) { return false; }
    let target = match link_target_plain(p) { Some(t) => t, None => return false };
    let base = crate::storage::key(&base_dir()).trim_end_matches('\\').to_string();
    let t = crate::storage::key(&target);
    !(t == base || t.starts_with(&format!("{}\\", base)))
}

/// 把"整体搬家的入口链接"换成它的真实目标；普通路径原样返回。
///
/// 交给子进程（Python 同步脚本、外部工具）之前一定要走这一步——那些实现只认普通目录，
/// 见到重解析点就拒。这里在 Rust 侧先解析掉，比在每种子进程里各写一份放宽逻辑安全得多。
pub(crate) fn resolve_relocation(p: PathBuf) -> PathBuf {
    if !is_relocation_link(&p) { return p; }
    link_target_plain(&p).unwrap_or(p)
}

pub(crate) fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(t) => PathBuf::from(t),
        None => p.to_path_buf(),
    }
}

/// 一个 reparse point 真正指向哪个目录；目标已经不在了（断链）就返回 None。
pub(crate) fn reparse_bound_dir(p: &Path) -> Option<PathBuf> {
    if !is_reparse_point(p) {
        return None;
    }
    let t = strip_verbatim(&std::fs::read_link(p).ok()?);
    t.exists().then_some(t)
}

/// 默认档案目录（换号入口）此刻在磁盘上真正指向哪个账号目录。
/// junction 指着的目标已经不存在时返回 None——那就是"断链"，程序会报
/// 「无法创建或写入本地数据目录」，开始菜单图标也会因为读不到
/// application-icons 而变成白纸。
pub(crate) fn bound_instance_dir(app_id: &str) -> Option<PathBuf> {
    reparse_bound_dir(&profile_dir(app_id)?)
}

/// 磁盘上真正绑定的账号名（junction 目标落在 instances/<app>/ 下才算）。
/// UI 上"当前账号"这种状态必须以它为准，否则记录过时会把界面带偏。
pub(crate) fn bound_instance_name(app_id: &str) -> Option<String> {
    if app_id == crate::zcode::APP { return crate::zcode::current_card(); }
    if let Some(dir) = bound_instance_dir(app_id) {
        if let Some(n) = instance_name_under(&dir, &instances_dir(app_id)) {
            return Some(n);
        }
    }
    in_place_instance_name(app_id)
}

/// 默认入口是普通目录（没挂链接）时，它是不是某个「原地账号」的本尊。
/// 已经让位的卡不算：单窗口换号的产品只有一份档案，档案里现在登的是新号，
/// 旧号那张卡只是历史记录（released），不能再让它认领这份档案，否则两张卡抢同一个目录。
fn in_place_instance_name(app_id: &str) -> Option<String> {
    let p = profile_dir(app_id)?;
    if is_reparse_point(&p) || !p.is_dir() {
        return None;
    }
    let key = path_key(&p.to_string_lossy());
    load_instances(app_id)
        .into_iter()
        .filter(|m| m["released"].as_bool() != Some(true))
        .find(|m| m["data_dir"].as_str().map(path_key).as_deref() == Some(key.as_str()))
        .and_then(|m| m["name"].as_str().map(str::to_string))
}

/// junction 目标算不算"这个产品名下的账号"。
/// 必须卡父目录：WorkBuddy 和 WorkBuddy AI 是同一产品的两个安装、共用一个档案目录，
/// 不卡就会让其中一个把另一个的账号认成自己的当前账号，把换号记录写脏。
fn instance_name_under(dir: &Path, parent: &Path) -> Option<String> {
    if dir.parent() != Some(parent) {
        return None;
    }
    Some(dir.file_name()?.to_string_lossy().into_owned())
}

/// 这个账号目录是不是**当前真正挂着的那个**默认档案。
/// 只看 config 里的换号记录不够：记录会和磁盘脱节（手动删过目录、改过名、
/// 换号中途失败），照着记录放行删除，就会把默认档案删成断链。
pub(crate) fn is_bound_to(app_id: &str, dir: &Path) -> bool {
    if is_in_place(app_id, dir) {
        // 原地账号：默认入口必须是普通目录。挂着链接说明它正让位给别人。
        return profile_dir(app_id)
            .map(|p| p.is_dir() && !is_reparse_point(&p))
            .unwrap_or(false);
    }
    match bound_instance_dir(app_id) {
        Some(t) => path_key(&t.to_string_lossy()) == path_key(&dir.to_string_lossy()),
        None => false,
    }
}

/// 「原地账号」：这个账号的数据就住在程序的默认档案路径上，没搬家、也没挂链接。
/// 接管本机原有档案本该是这个形态——早期 adopt 把整个目录 rename 进 instances/，
/// 用户天天用的档案因此离开原位，`swaps.original` 还记成空串，
/// 「还原默认」按下去只能还回一个空档案。
pub fn is_in_place(app_id: &str, dir: &Path) -> bool {
    match profile_dir(app_id) {
        Some(p) => path_key(&p.to_string_lossy()) == path_key(&dir.to_string_lossy()),
        None => false,
    }
}

/// 默认档案位置同级那份「换号让位」备份（`xxx.cockpit-original`）的真实路径，没有则空串。
/// 它是「还原默认」唯一的退路，记录丢了就得从磁盘上找回来。
pub fn aside_backup_of(p: &Path) -> String {
    let cand = PathBuf::from(format!("{}.cockpit-original", p.display()));
    cand.is_dir()
        .then(|| cand.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 把「换到这个账号」在磁盘上真正要做的事说清楚。换号按钮与账号设置里那行说明都读它，
/// 免得两处各自猜——猜错的代价是用户只是换个号，却被程序要求把客户端关掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapOp {
    /// 默认档案此刻已经就是这个账号：磁盘上没有任何东西可换。
    /// 这类产品所有账号共用一份档案，切换账号＝在客户端里退出登录再登录。
    Nothing,
    /// 要摘/挂 junction，或要把同级让位备份换回来：真动文件，必须先让程序退出。
    Moves,
    /// 这个产品压根没登记可换号的档案目录。
    Unsupported,
}

pub fn swap_op(app_id: &str, dir: &Path) -> SwapOp {
    if app_id == crate::zcode::APP { return SwapOp::Unsupported; }
    if app_id == "codex-desktop" { return SwapOp::Unsupported; }
    let p = match profile_dir(app_id) {
        Some(p) => p,
        None => return SwapOp::Unsupported,
    };
    swap_op_for(&p, dir, is_swap_link(app_id, &p), !aside_backup_of(&p).is_empty())
}

/// `swap_op` 的决策表本体（磁盘事实由调用方给），单测钉的是这张表而不是某台机器的状态。
/// `prof_is_link` 是"默认入口挂着**本产品换号**的链接"（见 is_swap_link），
/// 同产品另一个真实档案目录上的别名链接不算——那种换号照样什么都不用动。
fn swap_op_for(prof: &Path, dir: &Path, prof_is_link: bool, has_aside: bool) -> SwapOp {
    if path_key(&prof.to_string_lossy()) != path_key(&dir.to_string_lossy()) {
        return SwapOp::Moves;
    }
    // 目录名相同但默认入口是链接：那是这个账号正被挂成默认档案，
    // 换走它要摘链接、还原还要把真身改回来——仍是要动文件的活
    if prof_is_link || has_aside {
        return SwapOp::Moves;
    }
    SwapOp::Nothing
}

/// 换号是不是空操作（见 `SwapOp::Nothing`）。按磁盘形状判定，不按产品名单硬编码：
/// Qoder 系、WorkBuddy、ZCode、TRAE 这些单窗口产品都会自然落在这里。
pub fn swap_changes_nothing(app_id: &str, dir: &Path) -> bool {
    matches!(swap_op(app_id, dir), SwapOp::Nothing)
}

/// 这个产品是不是「几个账号共用同一份档案」：默认档案位置此刻就是某个账号的本尊——
/// 没挂换号链接、同级也没有让位备份，而且真有一张卡认领着它。
///
/// 四条都不能少。要它不隔离（能多开的产品每个账号有自己的 `--user-data-dir`，
/// 窗口本来分得清，不该按登录态归并）；要它不是 CLI（终端类靠环境变量隔离，另一套）；
/// 默认位置挂着**本产品换号的**链接说明现在正走 junction 换号，那种确实要先关程序
/// （同产品另一个真实档案目录上的**别名**链接不算——那种磁盘上什么都不用动，见 is_swap_link）；
/// 最后还得真有一张卡认领这份档案，否则"共用"无从谈起。
pub fn shares_one_profile(app_id: &str) -> bool {
    if app_id == crate::zcode::APP { return !is_reparse_point(&crate::zcode::native_root()); }
    // Antigravity 登录态在系统凭据库（整机一份），切换只切凭据 + 重启客户端，不做目录 junction——
    // 数据目录 {APPDATA}\Antigravity 与 ~/.gemini 整机共享，和 ZCode 同一类「凭据注入换号」。
    if app_id == crate::antigravity::APP { return true; }
    let app = match app_def(app_id) {
        Some(a) => a,
        None => return false,
    };
    if app.kind == "cli" || app.isolatable {
        return false;
    }
    let p = match profile_dir(app_id) {
        Some(p) => p,
        None => return false,
    };
    if is_swap_link(app_id, &p) || !aside_backup_of(&p).is_empty() {
        return false;
    }
    // 有没有账号真的住在这份档案上——只看 data_dir 相等，不看「让位」标记：
    // 两张卡都标了让位也不能让产品退回"换号要先关程序"那套，那是错觉
    let key = path_key(&p.to_string_lossy());
    load_instances(app_id)
        .into_iter()
        .any(|m| m["data_dir"].as_str().map(path_key).as_deref() == Some(key.as_str()))
}

/// 这个账号是不是「被搬进 instances/ 的接管账号」，是的话返回它原来的位置。
/// 归位动作与界面入口共用这一条判据，别在两处各写一遍。
pub fn rehome_slot(app_id: &str, meta: &Value) -> Option<PathBuf> {
    if app_id == "codex-desktop" { return None; }
    let dir = PathBuf::from(meta["data_dir"].as_str()?);
    if dir.parent()? != instances_dir(app_id) {
        return None;
    }
    let seeded = meta["seeded_from"].as_str().unwrap_or("").trim();
    if seeded.is_empty() {
        return None;
    }
    let native = profile_dir(app_id)?;
    (path_key(&native.to_string_lossy()) == path_key(seeded)).then_some(native)
}

/// 从候选里挑真正在用的那个档案目录，优先级：
///   ① **真换号链接**（reparse point 且目标落在本产品 `instances/` 下）—— 那就是换号目标，
///      必须认它。否则换号之后目标目录变成指向空账号的链接、has_login_data 变假，
///      解析会漂回另一个"有登录数据"的候选，还原（swap_clear）就还错了地方。
///      同产品另一个真实档案目录上挂着的**别名**链接不算（见 is_swap_link_in）。
///   ② 有登录数据的候选（按候选顺序）
///   ③ 第一个候选（谁都没有时也得给个目标，新建账号要用）
fn resolve_profile(app_id: &str, spec: &str) -> Option<PathBuf> {
    resolve_profile_in(spec, &instances_dir(app_id))
}

fn resolve_profile_in(spec: &str, instances: &Path) -> Option<PathBuf> {
    let cands: Vec<PathBuf> = spec
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(one_profile)
        .collect();
    let first = cands.first()?.clone();
    if let Some(j) = cands.iter().find(|c| is_swap_link_in(c, instances)) {
        return Some(j.clone());
    }
    for c in &cands {
        if has_login_data(c) {
            return Some(c.clone());
        }
    }
    Some(first)
}

/// 这个目录里有没有"登录数据"。各家标志文件都算：
/// Qoder 新壳 `auth.v1.dat` / 旧壳 `User/globalStorage/state.vscdb`；
/// AStudio 明文 `astron-session.json`；MiniMax `auth/<env>/<region>/mcode-public/`。
/// 2026-10-11 新登记的三家：
///   千问办公 `auth-v2.dat`（Chromium os_crypt v10 信封；同目录 auth.dat 是 v1 旧壳、
///     里面 token 是 "placeholder-" 占位串，不能当登录标志）；
///   DeepSeek Harness `.credentials.yaml`（明文，grant deepseek-account-platform/default）
///     ——dsh 的 profile 是 `.dsh|{APPDATA}/@deepseek-ai/dsh-desktop` 两候选，
///     靠这条把解析钉在真档案 ~/.dsh 上；
///   Marvis `mobile_address.json`（明文 access_token，就在 .marvis symlink 的目标里）。
///   商汤小浣熊 `agent/config/auth.json`（明文 access_token，档案根下就是登录态）；
///     旧版布局把 agent 家目录放在 `~/.box-agent`，那份也一并认。
pub fn has_login_data(dir: &Path) -> bool {
    dir.join("auth.v1.dat").is_file()
        || dir.join("auth-v2.dat").is_file()
        || dir.join("astron-session.json").is_file()
        || dir.join("User Data/Default/Network/Cookies").is_file()
        || dir.join(".credentials.yaml").is_file()
        || dir.join("mobile_address.json").is_file()
        || dir.join("agent").join("config").join("auth.json").is_file()
        || dir.join(".box-agent").join("config").join("auth.json").is_file()
        // 玻尔·科学空间：明文 cookie 罐就在档案根下（brmToken 在里面）
        || dir.join(".cookies").is_file()
        || (dir.join("Local State").is_file()
            && dir.join("User").join("globalStorage").join("state.vscdb").is_file())
        || minimax_credential_files(dir).next().is_some()
}

/// MiniMax 的 mcode 凭据文件（env/region 两段可变，遍历两层）。
fn minimax_credential_files(root: &Path) -> impl Iterator<Item = PathBuf> {
    let auth = root.join("auth");
    let mut out = Vec::new();
    if let Ok(envs) = fs::read_dir(&auth) {
        for e in envs.flatten() {
            if let Ok(regions) = fs::read_dir(e.path()) {
                for r in regions.flatten() {
                    let f = r.path().join("mcode-public").join("auth.json");
                    if f.is_file() {
                        out.push(f);
                    }
                }
            }
        }
    }
    out.into_iter()
}

/// Qoder 这类产品的 Agent 运行时家目录长这样：`.auth` `bin` `ipc` `host-actions`
/// `projects` `tasks` `mcp-router.json`…。它跟"可换号的登录档案"是两回事——
/// 换它既换不动登录（IDE 读的是 %APPDATA%\<产品>），又必然被正在跑的 agent 占住。
/// 这里按标志文件认出来，换号前直接拦住（见 swap.rs）。
const RUNTIME_HOME_MARKERS: &[&str] = &[
    "mcp-router.json",
    ".qoder-app-status.json",
    "host-actions",
    "shell-snapshots",
    "skill-usage.json",
];

/// 命中几个运行时标志才算运行时家目录（要求 ≥2，避免普通档案里恰好有个同名文件）
pub fn looks_like_runtime_home(dir: &Path) -> bool {
    RUNTIME_HOME_MARKERS
        .iter()
        .filter(|m| dir.join(m).exists())
        .count()
        >= 2
}

/// 「一键换号」要存/要写的就是这几个文件：它们决定"从这个入口打开是哪个号"。
/// 条目可以是相对 `profile_dir` 的路径，也可以是带 `{LOCALAPPDATA}` 这类占位符的绝对路径
/// （WorkBuddy 的登录态就不在它自己的档案目录里）。
/// 只列真正含登录态的文件——`auth.machine-id` 这种机器身份绝不能跟着号走，
/// 换了它等于让服务端看见一台新设备。没登记的产品返回空，界面就不摆一键换号。
pub fn auth_pack_files(app_id: &str) -> &'static [&'static str] {
    match app_id {
        // 0.4.x 新壳：os_crypt v10 包着的 {token, refreshToken, expiresAt, user}
        "qoder" | "qoder-cn" => &["auth.v1.dat"],
        // ZCode uses a provider-scoped OAuth snapshot. Bot/project API credentials
        // in this shared JSON stay in place; zcode.rs filters the snapshot.
        "zcode" => &["v2/credentials.json"],
        // WorkBuddy：登录态不在 ~/.workbuddy，在 CodeBuddy 扩展那份 .info 里。
        // 里面是 $wbEncrypted 信封——我们不解它（解不出来是"读余额"那条路的坎），
        // 换号只要把整份文件原样搬回去就行。
        "workbuddy" => &[
            "{LOCALAPPDATA}/CodeBuddyExtension/Data/Public/auth/workbuddy-desktop.info",
        ],
        "workbuddy-intl" => &[
            "{LOCALAPPDATA}/CodeBuddyExtension/Data/Public/auth/workbuddy-desktop-ai.info",
        ],
        // TRAE CN：登录态在 User/globalStorage/storage.json 的 iCubeAuthInfo://icube.cloudide
        // （byteCrypto 静态密钥，不绑机器）。只收这一个文件——state.vscdb 那个 868 KB 的
        // SQLite 里登录只是其中一小块，整份换会把对话、插件、设置一起换走，故不入包。
        // 收包让"按卡刷新额度/签到"成为可能：本机此刻登着别的号也读得到这个号自己的数。
        "traework-cn" => &["User/globalStorage/storage.json"],
        // 玻尔·科学空间：登录态就是档案根下那个明文 cookie 罐（brmToken 是 RS256 JWT）。
        // 只收 .cookies 这一个文件——EBWebView（WebView2 的 userData）、brain.db、阅读器库
        // 都与"登的是谁"无关，整份收进去只会让包里带上图纸、文献与聊天记录。
        "bohrium" => &[".cookies"],
        // 2026-12-17 官方登录（浏览器）新增四家：登录包就是客户端自己那份登录文件，
        // 之后按卡刷新额度 / 换号都认这一个条目。
        // 商汤小浣熊：明文 JWT 落在 <档案>/agent/config/auth.json（profile-overrides 可搬走档案）。
        "raccoon" => &["agent/config/auth.json"],
        // 妙手 CatPaw：明文 accessToken 落在 <档案>/auth.json。
        "catpaw" => &["auth.json"],
        // AStudio：网页会话 + 模型凭据落在 <档案>/astron-session.json。
        "astudio" => &["astron-session.json"],
        _ => &[],
    }
}

/// 把一条登录包条目解析成绝对路径：带占位符或以路径分隔符/盘符开头的按模板展开，
/// 其余相对该产品的档案目录。
pub fn auth_pack_path(app_id: &str, entry: &str) -> Option<PathBuf> {    let e = entry.trim();
    if e.is_empty() {
        return None;
    }
    if e.starts_with('{') || e.starts_with('/') || e.starts_with('\\')
        || e.as_bytes().get(1) == Some(&b':')
    {
        return Some(expand(e));
    }
    let dir = profile_dir(app_id)?;
    Some(dir.join(e))
}

/// 这个产品能不能一键换号（登记表里有文件、且路径解析得出来）。
/// TRAE CN 也走这条路（2026-12-14 用户要求「切换账号」）：它的 storage.json 是全机一份，
/// 写回默认档案再重启默认窗口，就等于"默认客户端换成了这个号"；多开窗口各用各的档案，
/// 不受影响（`auth_switch` 只结束默认窗口那批进程）。
/// 玻尔·科学空间同理：登录态是档案根下那个明文 `.cookies`，换号＝把另一个号的罐子写回去
/// 再重开客户端（它是单实例产品，没有多开窗口要照顾）。
pub fn auth_switch_ok(app_id: &str) -> bool {
    auth_pack_files(app_id)
        .iter()
        .any(|e| auth_pack_path(app_id, e).map(|p| p.is_file()).unwrap_or(false))
}

/// 光有登录文件还解不开它——这些是**同一台机器上、跟着档案目录走的辅助文件**，
/// 缺了它们那份登录态就是一堆读不了的密文。按账号铺临时档案目录时要一并带过去。
///
/// Qoder 系：auth.v1.dat 是 os_crypt v10 信封，主密钥由 DPAPI 包在 `Local State` 里。
/// 同一个 Windows 账户下这份主密钥是稳定的，所以把**当前**那份 Local State 借过去，
/// 就能解开**这台机器上任何一个号**存过的 auth.v1.dat。
pub fn auth_pack_support_files(app_id: &str) -> &'static [&'static str] {
    match app_id {
        "qoder" | "qoder-cn" => &["Local State"],
        _ => &[],
    }
}

/// 这个产品的登录态是**按账号各存一份**的吗——只有这种才做得出"按账号查签到"。
/// 判据落在磁盘事实上：登记了登录包文件，且这些文件落在该产品的档案目录**里面**
/// （落在目录外面的，比如 WorkBuddy 那份 %LOCALAPPDATA%\CodeBuddyExtension\…，
///  是按账号铺得出来的，靠 auth_file 走另一条路，见 checkin.rs 的 materialize_kind）。
pub fn per_account_login(app_id: &str) -> bool {
    !auth_pack_files(app_id).is_empty()
}

/// 已知会后台持有登录档案句柄的进程（进程名小写）。
/// 注意 Qoder 国际版与 Qoder CN 是两个 exe，任何一个都可能占着同一个档案空间。
/// 换号时"可能持有该档案句柄"的额外进程名（程序自己的 exe 由 program_pids 覆盖）。
/// **每个产品只能列自己的 exe**：曾经把 qoder 和 qoder-cn 合成一条，结果给国际版换号时
/// 把正在跑的 12 个 `qoder cn.exe` 全当成占用者，CN 开着就永远换不动国际版。
pub fn lockers(app_id: &str) -> &'static [&'static str] {
    match app_id {
        "qoder" => &["qoder.exe"],
        "qoder-cn" | "qoder-cn-ide" => &["qoder cn.exe", "qoder-cn.exe", "qoder cn ide.exe"],
        "codex" => &["chatgpt.exe", "codex.exe"],
        "workbuddy" => &["workbuddy.exe"],
        // WorkBuddy AI 是另一个 exe（WorkBuddyAI.exe）：绝不能把国内版的 workbuddy.exe 算成
        // WorkBuddy AI 的占用者——Qoder 系就踩过这个坑（CN 开着就永远换不动 WorkBuddy AI）。
        "workbuddy-intl" => &["workbuddyai.exe"],
        "astudio" => &["astudio.exe"],
        "minimax" => &["minimax code.exe", "minimax.exe"],
        "traework-cn" => &["trae cn.exe", "trae solo cn.exe"],
        "zcode" => &["zcode.exe"],
        // 千问办公：主程序 QwenWorkCN.exe（版本目录里那个）+ 官方自带辅助进程 qwenworkhelper.exe，
        // 都是自家名字；启动壳 Launcher.exe 是短命的，不用列。
        "qwenwork" => &["qwenworkcn.exe", "qwenworkhelper.exe"],
        "dsh" => &["deepseek harness.exe"],
        // Marvis 自家进程族（版本目录下 Marvis*.exe），只认 marvis 前缀的名字。
        "marvis" => &["marvis.exe", "marvislauncher.exe", "marvissvr.exe", "marvisassistant.exe"],
        "xiaomi-mimo" => &["xiaomi mimo.exe"],
        "opencode" => &["opencode.exe"],
        // 妙手：主程序就叫「妙手.exe」（product.json 的 nameShort），产品标识 catpaw-moon /
        // com.catx.catpaw；进程族里还有它自带的 CLI（paw.exe 是软链，实际还是它自己）。
        "catpaw" => &["妙手.exe", "catpaw.exe"],
        // 豆包：主进程和它自己拉起的渲染/GPU/工具进程都叫 Doubao.exe（Chromium 那套
        // --type=xxx 子进程同名），所以只认这一个名字就够。
        "doubao" => &["doubao.exe"],
        // 玻尔·科学空间：真主进程 scix.exe（启动器 scix-launcher.exe 是短命的），
        // 另有随包的原生助手 bohr.exe / brain-node.exe（brain sidecar）。
        "bohrium" => &["scix.exe", "scix-launcher.exe", "bohr.exe", "brain-node.exe"],
        _ => &[],
    }
}

pub const CLEAN_DIRS: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "logs",
    "Crashpad",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "ShaderCache",
    "Service Worker",
    "CachedData",
    "CachedExtensionVSIXs",
    "CachedProfilesData",
    "tmp",
    "CrashFeedback",
    "Backups",
];

pub const BACKUP_SKIP: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "logs",
    "Crashpad",
    "DawnCache",
    "ShaderCache",
    "Service Worker",
];

/// 驾驶舱数据根。真身在哪由 storage 一层解析（环境变量 > 指针文件 > 默认家目录），
/// 这里只负责转发——**别在任何地方再算一遍**，否则迁移后新旧两处都会被人当成本尊。
pub fn base_dir() -> PathBuf {
    crate::storage::resolve_root()
}
pub fn instances_dir(app_id: &str) -> PathBuf {
    base_dir().join("instances").join(app_id)
}
pub fn backup_dir() -> PathBuf {
    base_dir().join("backups")
}
pub fn config_file() -> PathBuf {
    base_dir().join("config.json")
}

pub fn ensure_dirs() {
    let _ = fs::create_dir_all(instances_dir(""));
    let _ = fs::create_dir_all(backup_dir());
}

/// 账号自带 token（抓额度用的）在保管箱里的编号
pub fn token_id(app_id: &str, name: &str) -> String {
    format!("token:{}:{}", app_id, name)
}

/// 把各账号文档里残留的明文 token 收进保管箱（启动时、以及解锁之后各跑一次）。
/// 走 save_instance 这一个写出口，判据不和别处重复。
pub fn sweep_tokens() -> usize {
    if !crate::secrets::available() {
        return 0;
    }
    let mut n = 0usize;
    for app in all_apps_raw() {
        let id = app.id.as_str();
        for m in load_instances(id) {
            let token = m["token"].as_str().unwrap_or("").trim();
            if !token.is_empty() {
                save_instance(id, &m);
                n += 1;
            }
        }
    }
    n
}

pub fn load_instances(app_id: &str) -> Vec<Value> {
    let dir = instances_dir(app_id);
    let mut out = Vec::new();
    let rd = match fs::read_dir(&dir) {
        Ok(r) => r,
        Err(_) => return out,
    };
    let mut files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    files.sort();
    for f in files {
        if let Ok(s) = fs::read_to_string(&f) {
            if let Ok(mut v) = serde_json::from_str::<Value>(&s) {
                // token 存在保管箱里，读出来补回字段，调用方照旧用 meta["token"]
                if v["token"].as_str().unwrap_or("").is_empty() {
                    let name = v["name"].as_str().unwrap_or("").to_string();
                    if let Some(t) = crate::secrets::get(&token_id(app_id, &name)) {
                        v["token"] = json!(t);
                    }
                }
                v["_file"] = json!(f.to_string_lossy());
                out.push(v);
            }
        }
    }
    out
}

pub fn find_instance(app_id: &str, name: &str) -> Option<Value> {
    load_instances(app_id)
        .into_iter()
        .find(|m| m["name"].as_str() == Some(name))
}

/// 账号卡「隐藏」标记（她 2026-11-12：某个号暂时不用了，先灰掉、别再查也别再自动签）。
/// 只改驾驶舱自己这张卡的记录，**不动档案目录、不碰登录包**——恢复时一切照旧。
/// 存成 `hidden: true` 字段（false 直接删字段，老版本读到的仍是"没这个键"）。
pub fn set_instance_hidden(app_id: &str, name: &str, hide: bool) -> Result<(), String> {
    let mut m = find_instance(app_id, name)
        .ok_or_else(|| format!("找不到「{name}」这张账号卡（可能已被改名或删除）"))?;
    if m["hidden"].as_bool() == Some(hide) {
        return Ok(());
    }
    match m.as_object_mut() {
        Some(o) => {
            if hide {
                o.insert("hidden".into(), json!(true));
            } else {
                o.remove("hidden");
            }
        }
        None => return Err("账号记录格式不对".to_string()),
    }
    save_instance_checked(app_id, &m)
}

/// 账号名直接当文件名用（`instances/<产品>/<名字>.json`），Windows 文件名禁用的
/// 字符必须一票否决：`< > : " | ? *` 加控制字符，尾部的点和空格也不行。
/// 以前只挡了 `/ \ : ..`——向导拿打码账号名（`demo***@example.test` 这种带 `*` 的）
/// 预填卡名时直接漏过去，写盘那步又被 `let _ =` 吞掉，卡"建好了"、磁盘上没有，
/// 下一步换号才报"实例不存在"（DSH 2026-10-17 实测）。返回 None＝名字可以用。
pub fn bad_account_name(name: &str) -> Option<String> {
    let n = name.trim();
    if n.is_empty() {
        return Some("不能为空".to_string());
    }
    for ch in n.chars() {
        if matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') {
            return Some(format!("不能含 {}（这个系统的文件名不认）", ch));
        }
        if (ch as u32) < 0x20 {
            return Some("不能含控制字符（看起来像空格的怪字符）".to_string());
        }
    }
    if n.contains("..") {
        return Some("不能含 ..".to_string());
    }
    if n.ends_with('.') || n.ends_with(' ') {
        return Some("结尾不能是点或空格".to_string());
    }
    // 60 字：够放下「昵称 + 邮箱」这种向导自动预填的名字（Demo User〈demo@example.test〉
    // 这类 46 字），又不至于把 instances\<产品>\<名字>.json 顶到 MAX_PATH。
    // 40 字那会儿连向导自己预填的名字都过不去——建卡弹「名字太长」，而名字根本是它填的。
    if n.chars().count() > 60 {
        return Some("太长了（最多 60 个字）——括号里的邮箱可以删掉".to_string());
    }
    None
}

pub fn save_instance(app_id: &str, meta: &Value) {
    if let Err(e) = save_instance_checked(app_id, meta) {
        // 后台刷新路径不该为一次写失败中断，但必须留下痕迹——静默吞掉
        // 就是当年 DSH"建卡成功却找不到卡"的成因
        eprintln!("[registry] 账号文件没写成：{e}");
    }
}

/// 和 save_instance 同一套落盘逻辑，但把失败原因交回调用方。
/// 建卡（new_instance）这条路必须用这个：以前写盘失败被 `let _ =` 吞掉，
/// 前端照到"已新建"，磁盘上却没有文件，下一步换号才报"实例不存在"。
pub fn save_instance_checked(app_id: &str, meta: &Value) -> Result<(), String> {
    let dir = instances_dir(app_id);
    fs::create_dir_all(&dir).map_err(|e| format!("建账号目录失败：{e}"))?;
    let Some(name) = meta["name"].as_str() else {
        return Err("账号记录里没有名字".to_string());
    };
    if let Some(why) = bad_account_name(name) {
        return Err(format!("账号名{why}（当前：{name}）"));
    }
    let mut clean = meta.as_object().cloned().unwrap_or_default();
    clean.remove("_file");
    // token 落盘前先收进保管箱。保管箱锁着（有主密码还没解锁）时不能删字段，
    // 也不能把"补不出来的空值"当成用户清空——那会把真凭据抹掉。
    let token = clean
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let held = crate::secrets::available();
    if !token.is_empty() {
        if held && crate::secrets::put(&token_id(app_id, name), &token) {
            clean.remove("token");
            clean.insert("token_held".into(), json!(true));
            let _ = crate::secrets::flush();
        }
    } else if held {
        clean.remove("token_held");
        crate::secrets::remove(&token_id(app_id, name));
        let _ = crate::secrets::flush();
    }
    let v = Value::Object(clean);
    let path = dir.join(format!("{}.json", name));
    let body = serde_json::to_string_pretty(&v).map_err(|e| format!("账号记录序列化失败：{e}"))?;
    fs::write(&path, body).map_err(|e| format!("写 {} 失败：{e}", path.display()))?;
    Ok(())
}

/// 一个账号可能出现在进程命令行里的所有路径写法：
/// 账号目录本身、它的 canonical 路径、以及"该账号被设为当前"时的默认档案目录（junction 场景）
pub fn account_candidates(app_id: &str, meta: &Value, swaps: &Value) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut push = |s: String| {
        let s = s.trim_end_matches('\\').to_lowercase();
        if !s.is_empty() && !v.contains(&s) {
            v.push(s);
        }
    };
    if let Some(d) = meta["data_dir"].as_str() {
        push(d.to_string());
        if let Ok(c) = std::fs::canonicalize(d) {
            let s = c.to_string_lossy().replace("\\\\?\\", "");
            push(s);
        }
    }
    let swapped_here = swaps
        .get(app_id)
        .and_then(|s| s["instance"].as_str())
        .map(|i| i == meta["name"].as_str().unwrap_or(""))
        .unwrap_or(false);
    if swapped_here {
        if let Some(p) = profile_dir(app_id) {
            push(p.to_string_lossy().into_owned());
        }
    }
    v
}

/// 最后一次成功解析的账本。load_config 万一读到半截文件（进程被强杀、磁盘满），
/// 退回这一份，**绝不退回空默认值**——那等于把 instances/swaps/perks 全抹了。
fn last_good() -> &'static std::sync::Mutex<Option<Value>> {
    use std::sync::OnceLock;
    static CACHE: OnceLock<std::sync::Mutex<Option<Value>>> = OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// 账本文本的解析规则，单拎出来才能测（真文件路径不能碰）。
/// 解析不出来时退回上一份好数据；**没有上一份才用默认值**——
/// 直接返回默认值等于把 instances/swaps/perks 全清空，下一次保存就写回去了。
fn parse_config(text: &str, last_good: Option<&Value>) -> Option<Value> {
    match serde_json::from_str::<Value>(text) {
        Ok(v) if v.is_object() => Some(v),
        _ => last_good.cloned(),
    }
}

pub fn load_config() -> Value {
    let text = fs::read_to_string(config_file()).unwrap_or_default();
    let cached = last_good().lock().ok().and_then(|c| c.clone());
    if let Some(v) = parse_config(&text, cached.as_ref()) {
        if let Ok(mut c) = last_good().lock() {
            *c = Some(v.clone());
        }
        return v;
    }
    json!({"proxy": {"upstream": "https://api.openai.com", "strategy": "round-robin"}})
}

/// 先写临时文件再改名覆盖：fs::write 会把文件截断，另一边正在读的话
/// 就会拿到半截 JSON，解析失败后一次保存就能把账本清空。
pub fn save_config(cfg: &Value) {
    let _ = save_config_checked(cfg);
}

pub(crate) fn save_config_checked(cfg: &Value) -> Result<(), String> {
    use std::io::Write;
    fs::create_dir_all(base_dir()).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(base_dir()).map_err(|e| e.to_string())?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), cfg).map_err(|e| e.to_string())?;
    tmp.flush().map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(config_file()).map_err(|e| format!("配置保存失败，原文件未截断：{}", e.error))?;
    if let Ok(mut c) = last_good().lock() { *c = Some(cfg.clone()); }
    invalidate_app_paths();
    Ok(())
}

pub fn swaps_of(cfg: &Value) -> Value {
    cfg.get("swaps").cloned().unwrap_or_else(|| json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_binding_is_unique_per_app_and_rebinding_preserves_the_record() {
        let old_perk = json!({"id":"p1","app":"a","title":"原福利"});
        let mut rows = vec![old_perk.clone()];
        let mut invite = json!({"kind":"invite","app":"a","name":"甲","title":"旧名","url":" https://example.test/1 "});
        put_perk(&mut rows, &invite).unwrap();
        assert_eq!(rows[1]["title"], "甲");
        assert_eq!(rows[1]["url"], "https://example.test/1");
        assert!(put_perk(&mut rows, &invite).is_err());
        invite["app"] = "b".into();
        put_perk(&mut rows, &invite).unwrap();
        assert_ne!(rows[1]["id"], rows[2]["id"]);
        let mut editing = rows[1].clone();
        editing["app"] = "b".into();
        let before = rows.clone();
        assert!(put_perk(&mut rows, &editing).is_err());
        assert_eq!(rows, before);
        editing["name"] = "乙".into();
        put_perk(&mut rows, &editing).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1]["id"], editing["id"]);
        assert_eq!(rows[1]["title"], "乙");
        assert_eq!(rows[0], old_perk);
    }

    #[test]
    fn xiaoai_custom_scan_entry_does_not_claim_a_shared_profile() {
        // inventory::collect_detected 使用 make_custom，和 discover 路径必须遵守同一保护。
        let exe = r"C:\Program Files\MI\HyperConnect\2.0.4.577\hyperConnect.exe";
        let app = make_custom("超级小爱", exe);
        assert_eq!(app.id, "custom-超级小爱");
        assert_eq!(app.name, "超级小爱");
        assert_eq!(app.exes, [exe]);
        assert!(!app.isolatable, "不得把共享宿主推测为可隔离多开");
        assert!(app.profile.is_none(), "不得自动接管小米互联共享档案");
        assert!(app.env.is_empty());
    }

    #[test]
    fn inventory_identity_keeps_distinct_entries_on_one_shared_host() {
        let exe = r"C:\\Apps\\Shared\\host.exe";
        let a = fake_app("auto-inventory-a", "Product A", exe, true);
        let b = fake_app("auto-inventory-b", "Product B", exe, true);
        let merged = merge_extra_apps(Vec::new(), vec![a.clone(), b, a], &|_| true);
        assert_eq!(merged.len(), 2);
        assert_ne!(merged[0].id, merged[1].id);
        assert_ne!(discovery_history_key(&merged[0]), discovery_history_key(&merged[1]));
    }

    /// 内置产品已经认回本机 exe 之后，历史里指向同一个 exe 的通用条目要跟着退出。
    /// 原来的实现给 `auto-inventory-` 开了无条件豁免，于是 Coze 装在 D 盘时，
    /// "Coze 1.1.53" 和「扣子」两张 auto 卡永远摘不掉（2026-12-12 用户报的重复卡）。
    /// 豁免本身要留着：共享宿主上没有任何内置产品认领时，两条入口必须各自留着。
    #[test]
    fn auto_inventory_history_is_claimed_once_the_curated_entry_adopts_that_exe() {
        let exe = r"D:\Apps\Coze\Coze.exe";
        let claimed = std::collections::HashSet::from([
            crate::discover::norm_path(exe),
            crate::discover::norm("扣子"),
        ]);
        assert!(claimed_history_entry(&claimed, &fake_app("auto-inventory-7ab3", "Coze 1.1.53", exe, true)), "同一路径的旧卡该被认领");
        assert!(claimed_history_entry(&claimed, &fake_app("auto-inventory-eeb7", "扣子", exe, true)), "名字命中的旧卡也该被认领");
        // 共享宿主：内置产品没认领这个路径时，两条入口照旧都留着
        let host = r"C:\Program Files\MI\HyperConnect\hyperConnect.exe";
        assert!(!claimed_history_entry(&claimed, &fake_app("auto-inventory-x", "小米互联服务", host, true)));
        assert!(!claimed_history_entry(&claimed, &fake_app("auto-inventory-y", "超级小爱", host, true)));
    }

    /// 内置条目显示名改用中文品牌名之后，额度/账号页的文案要跟着变（同一份真值）。
    #[test]
    fn coze_uses_chinese_brand_name_as_its_canonical_name() {
        let app = apps().into_iter().find(|a| a.id == "coze").expect("coze 该在登记表里");
        assert_eq!(app.name, "扣子", "显示名该是中文品牌名，注册表那个带版本号的名字不能进卡片");
    }

    fn store_fixture(root: &Path, full_name: &str, seconds: u64) -> PathBuf {
        let package = root.join(full_name);
        let app = package.join("app");
        fs::create_dir_all(&app).unwrap();
        let exe = app.join("ChatGPT.exe");
        fs::write(&exe, b"x").unwrap();
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Windows needs a directory handle with FILE_WRITE_ATTRIBUTES and BACKUP_SEMANTICS.
            options.access_mode(0x100).custom_flags(0x02000000);
        }
        options.open(package).unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)).unwrap();
        exe
    }

    #[test]
    fn resolves_versioned_msix_dir() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("WindowsApps");
        let old = store_fixture(&root, "OpenAI.Codex_1.0.0.0_x64__2p2nqsd0c76g0", 100);
        let new = store_fixture(&root, "OpenAI.Codex_2.0.0.0_x64__2p2nqsd0c76g0", 200);
        let pattern = root.join("OpenAI.Codex_*_x64__2p2nqsd0c76g0/app/ChatGPT.exe");
        let app = fake_app("codex-desktop", "ChatGPT", pattern.to_str().unwrap(), false);
        let registered = |dir: &Path| dir == old.parent().unwrap().parent().unwrap();
        assert_eq!(select_exe(&app, None, &registered), Some(old.clone()));
        assert_eq!(select_exe(&app, None, &|_| false), Some(new.clone()));
        // 已保存的具体版本（包括另一个卷）仍须通过同一套筛选。
        let alternate = fake_app("codex-desktop", "ChatGPT", "missing", false);
        assert_eq!(select_exe(&alternate, Some(&new), &registered), Some(old.clone()));
        fs::remove_file(&new).unwrap();
        assert_eq!(select_exe(&alternate, Some(&new), &registered), Some(old.clone()));
        let plain = temp.path().join("custom.exe");
        fs::write(&plain, b"x").unwrap();
        assert_eq!(select_exe(&app, Some(&plain), &registered), Some(plain.clone()));
    }

    #[test]
    fn saved_store_path_must_match_registered_install_and_entry() {
        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other-volume/WindowsApps");
        let root = temp.path().join("registered-volume/WindowsApps");
        let full_name = "OpenAI.Codex_1.0.0.0_x64__2p2nqsd0c76g0";
        let stale = store_fixture(&other, full_name, 200);
        let good = store_fixture(&root, full_name, 100);
        let foreign = store_fixture(&other, "Another.App_1.0.0.0_x64__2p2nqsd0c76g0", 300);
        let wrong_entry = good.with_file_name("worker.exe");
        fs::write(&wrong_entry, b"x").unwrap();
        let pattern = root.join("OpenAI.Codex_*_x64__2p2nqsd0c76g0/app/ChatGPT.exe");
        let app = fake_app("codex-desktop", "ChatGPT", pattern.to_str().unwrap(), false);
        let registered = |dir: &Path| dir == good.parent().unwrap().parent().unwrap()
            || dir == foreign.parent().unwrap().parent().unwrap();
        for saved in [&stale, &foreign, &wrong_entry, &good] {
            assert_eq!(select_exe(&app, Some(saved), &registered), Some(good.clone()));
        }
    }

    fn fake_app(id: &str, name: &str, exe: &str, discovered: bool) -> AppDef {
        AppDef {
            id: id.into(),
            name: name.into(),
            kind: "electron".into(),
            exes: vec![exe.into()],
            env: String::new(),
            discovered,
            isolatable: true,
            profile: None,
            first_seen: 0,
            seen: true,
        }
    }

    /// 没装的内置条目不能占名字/exe 名；否则异机新装的同名程序会被 discovery 跳过。
    #[test]
    fn uninstalled_curated_does_not_claim_discovery_names() {
        let app = fake_app(
            "qoder-cn",
            "Qoder CN",
            r"C:\Apps\Curated\Qoder CN\Qoder CN.exe",
            false,
        );
        let none = claimed_names_for(std::slice::from_ref(&app), &|_| false);
        assert!(!none.contains(&crate::discover::norm("Qoder CN")));
        assert!(!none.contains(&crate::discover::norm("Qoder CN.exe")));
        let some = claimed_names_for(&[app], &|_| true);
        assert!(some.contains(&crate::discover::norm("Qoder CN")));
        assert!(some.contains(&crate::discover::norm("Qoder CN.exe")));
    }

    /// 内置条目没装时，同 exe 名的自动/手动条目必须能显示，不能被同名去重吞掉。
    #[test]
    fn uninstalled_curated_does_not_shadow_same_exe() {
        let base = fake_app(
            "qoder-cn",
            "Qoder CN",
            r"C:\Apps\Curated\Qoder CN\Qoder CN.exe",
            false,
        );
        let extra = fake_app("auto-qoder", "Qoder CN", r"C:\Apps\Qoder CN\Qoder CN.exe", true);
        let merged = merge_extra_apps(vec![base.clone()], vec![extra.clone()], &|a| a.id != "qoder-cn");
        assert!(merged.iter().any(|a| a.id == "auto-qoder"));
        let merged2 = merge_extra_apps(vec![base], vec![extra], &|_| true);
        assert!(!merged2.iter().any(|a| a.id == "auto-qoder"));
    }

    /// 新 exe 优先收进本机没装上的内置条目，而不是再造一张重复卡。
    #[test]
    fn false_shortcut_names_cannot_override_known_programs() {
        let tmp = tempfile::tempdir().unwrap();
        for (id, name, wrong) in [("codex-desktop","ChatGPT","firefox.exe"),("workbuddy","WorkBuddy","WorkBuddyShareTarget.exe")] {
            let exe = tmp.path().join(wrong);
            fs::write(&exe, b"x").unwrap();
            let app = fake_app(id, name, &format!("{name}.exe"), false);
            assert_eq!(select_exe(&app, Some(&exe), &|_| true), None);
            assert_eq!(adoption_target(&[app], &|_| false, name, exe.to_str().unwrap()), None);
        }
    }

    #[test]
    fn uninstalled_curated_adopts_matching_candidate() {
        let app = fake_app(
            "qoder-cn",
            "Qoder CN",
            r"C:\Apps\Curated\Qoder CN\Qoder CN.exe",
            false,
        );
        let id = adoption_target(
            std::slice::from_ref(&app),
            &|_| false,
            "Qoder CN",
            r"C:\Apps\Qoder CN\Qoder CN.exe",
        );
        assert_eq!(id.as_deref(), Some("qoder-cn"));
        assert!(adoption_target(
            &[app],
            &|_| true,
            "Qoder CN",
            r"C:\Apps\Qoder CN\Qoder CN.exe",
        )
        .is_none());
        // CLI 盘点回来的是 codex（id），显示名是 Codex CLI；按 id 也要能认领
        let codex = AppDef {
            kind: "cli".into(),
            ..fake_app("codex", "Codex CLI", r"C:\Apps\npm\codex.exe", false)
        };
        assert_eq!(
            adoption_target(
                &[codex],
                &|_| false,
                "codex",
                r"C:\Apps\npm\codex.cmd"
            )
            .as_deref(),
            Some("codex")
        );
        // 桌面版 Claude.exe 不能借 id 兜底塞进 Claude Code CLI
        let cli = AppDef {
            kind: "cli".into(),
            ..fake_app("claude", "Claude Code CLI", r"C:\Apps\npm\claude.cmd", false)
        };
        assert!(adoption_target(
            &[cli],
            &|_| false,
            "claude",
            r"C:\Apps\Claude\Claude.exe"
        )
        .is_none());
    }

    /// AStudio 的资料目录跟着安装位置走，不能写死某个盘符。
    #[test]
    fn astudio_profile_follows_install_location() {
        let exe = Path::new(r"C:\Apps\AStudio\AStudio.exe");
        assert_eq!(
            astudio_data_dir(exe),
            Some(PathBuf::from(r"C:\Apps\AStudio Data\userdata"))
        );
    }

    /// 半截 JSON / 空文件必须退回上一份好数据，不能退回空默认值
    #[test]
    fn torn_config_falls_back_to_last_good_not_to_empty() {
        let good = json!({ "instances": { "qoder-cn": ["账号1"] }, "swaps": { "workbuddy": {} } });
        // 读到截断内容：拿回上一份
        let got = parse_config("{\"instances\":", Some(&good)).expect("该退回上一份好数据");
        assert_eq!(got["instances"]["qoder-cn"][0], json!("账号1"));
        // 空文件同理
        assert!(parse_config("", Some(&good)).is_some());
        // 数组/标量这种"能解析但不是账本"的内容也不算好数据
        assert!(parse_config("[1,2]", Some(&good)).is_some());
        assert_eq!(parse_config("[1,2]", Some(&good)).unwrap(), good);
        // 第一次启动、连上一份都没有 → None，由调用方决定用默认值
        assert!(parse_config("garbage", None).is_none());
        // 正常内容原样返回
        let ok = parse_config("{\"a\":1}", Some(&good)).unwrap();
        assert_eq!(ok["a"], json!(1));
    }

    /// 商汤小浣熊：档案候选是 `~/.office-raccoon` 与 mac/linux 那层 `office-raccoon`，
    /// 登录态在 `agent/config/auth.json`。认不出这条就会漂到空候选上，
    /// 加账号向导又变回"这个程序的登录态驾驶舱读不到"。
    #[test]
    fn raccoon_profile_is_pinned_by_its_auth_json() {
        let tmp = std::env::temp_dir().join("cockpit-raccoon-profile-test");
        let _ = fs::remove_dir_all(&tmp);
        let windows_root = tmp.join(".office-raccoon");
        let roaming_root = tmp.join("Roaming").join("office-raccoon");
        fs::create_dir_all(&windows_root).unwrap();
        fs::create_dir_all(&roaming_root).unwrap();
        let instances = tmp.join("instances");
        fs::create_dir_all(&instances).unwrap();
        let spec = format!(
            "{}|{}",
            windows_root.to_string_lossy(),
            roaming_root.to_string_lossy()
        );
        // 两边都空：按候选顺序落到第一个，别给 None（新建账号要用）
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(windows_root.as_path())
        );
        // 只有 Windows 那份有登录态 → 必须钉在它上面
        let cfg = windows_root.join("agent").join("config");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("auth.json"), "{}").unwrap();
        assert!(has_login_data(&windows_root));
        assert!(!has_login_data(&roaming_root));
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(windows_root.as_path())
        );
    }

    /// 收录了产品却没有直读通道，等于把"读不到登录态"再演一遍：两处登记必须同时存在
    #[test]
    fn raccoon_is_curated_and_readable() {
        let def = app_def("raccoon").expect("商汤小浣熊必须在内置登记表里");
        assert_eq!(def.name, "商汤小浣熊");
        assert!(def.profile.is_some(), "没登记档案目录就换不了号");
        assert!(!def.discovered, "内置条目不该被当成自动发现");
        assert_eq!(crate::local_quota::store_for("raccoon"), Some("raccoon"));
    }

    /// adopt（沿用原有档案）把默认目录搬走后，junction 目标必须还是那个空出来的位置，
    /// 不能漂到同产品另一个"还有登录数据"的旧壳目录上
    #[test]
    fn adopted_dir_stays_the_junction_target() {
        let new_shell = PathBuf::from(r"C:\Users\x\AppData\Roaming\com.qoder.app.stable");
        let legacy = PathBuf::from(r"C:\Users\x\AppData\Roaming\Qoder");
        let cands = [new_shell.clone(), legacy];
        let moved = vec![r"C:\Users\x\AppData\Roaming\com.qoder.app.stable".to_string()];
        assert_eq!(pick_adopted(&cands, &moved).as_deref(), Some(new_shell.as_path()));
        // 反斜杠/大小写/尾部分隔符都得认
        let moved2 = vec![r"C:\USERS\x\AppData\Roaming\com.qoder.app.stable\".to_string()];
        assert!(pick_adopted(&cands, &moved2).is_some());
        assert!(pick_adopted(&cands, &[]).is_none(), "没搬过家就别插手");
        assert!(
            pick_adopted(&cands, &["C:\\Users\\x\\AppData\\Roaming\\Other".to_string()]).is_none(),
            "搬的是别的目录，不该认领候选"
        );
    }

    /// 顶层 exe 是旧构建时要用 `.qoder-versions` 里更新过的那个：
    /// 跑旧的会拿旧 schema 去开被新版迁移过的本地库，官方直接拒绝启动
    #[test]
    fn newest_update_prefers_updated_build() {
        let tmp = std::env::temp_dir().join("cockpit-newest-update-test");
        let _ = fs::remove_dir_all(&tmp);
        let root = tmp.join("Qoder.exe");
        fs::create_dir_all(&tmp).unwrap();
        fs::write(&root, b"old").unwrap();
        assert_eq!(newest_update(&root), None, "没有 .qoder-versions 时用顶层");

        let v1 = tmp.join(".qoder-versions").join("0.4.1");
        let v3 = tmp.join(".qoder-versions").join("0.4.3");
        fs::create_dir_all(&v1).unwrap();
        fs::create_dir_all(&v3).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(v1.join("Qoder.exe"), b"0.4.1").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let newest = v3.join("Qoder.exe");
        fs::write(&newest, b"0.4.3").unwrap();
        assert_eq!(newest_update(&root).as_deref(), Some(newest.as_path()));

        // 顶层被重新装过、比版本目录还新 → 别再去翻旧的版本目录
        std::thread::sleep(std::time::Duration::from_millis(30));
        fs::write(&root, b"reinstalled").unwrap();
        assert_eq!(newest_update(&root), None);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 真机才跑：本机 Qoder 国际版做过「沿用原有档案」（默认目录被搬进账号目录），
    /// 这时换号目标必须还是 com.qoder.app.stable 那个空出来的位置，
    /// 不能漂到旧壳 %APPDATA%\Qoder —— 漂了就换错地方，程序照旧起不来
    #[test]
    #[ignore]
    fn qoder_profile_targets_the_live_shell() {
        let p = profile_dir("qoder").expect("qoder 该有档案目录");
        let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
        assert!(
            s.ends_with("com.qoder.app.stable"),
            "换号目标错了：{}（旧壳 %APPDATA%\\Qoder 没人读，adopt 之后更不该选它）",
            p.display()
        );
    }

    /// 换号账号的运行状态靠"默认档案目录"匹配，这里验证候选路径集合的正确性
    #[test]
    fn account_candidates_cover_junction_case() {
        let tmp = std::env::temp_dir().join("cockpit-cand-test");
        let _ = fs::create_dir_all(&tmp);
        let dir = tmp.join("demo_account_cn");
        let _ = fs::create_dir_all(&dir);
        let meta = json!({ "name": "demo_account_cn", "data_dir": dir.to_string_lossy() });

        // 未换号：只有账号目录本身
        let c = account_candidates("workbuddy", &meta, &json!({}));
        assert!(c.iter().any(|s| s.ends_with("demo_account_cn")), "应含账号目录: {:?}", c);
        assert!(c.iter().all(|s| !s.contains(".workbuddy")), "未换号不该含默认档案");

        // 已换号：默认档案目录也要进候选（进程命令行里出现的是它）
        let swaps = json!({ "workbuddy": { "instance": "demo_account_cn" } });
        let c2 = account_candidates("workbuddy", &meta, &swaps);
        assert!(
            c2.iter().any(|s| s.contains(".workbuddy")),
            "换号后应含默认档案目录: {:?}",
            c2
        );
        // 别人的换号记录不该混进来
        let c3 = account_candidates("workbuddy", &meta, &json!({ "workbuddy": { "instance": "别人" } }));
        assert!(c3.iter().all(|s| !s.contains(".workbuddy")), "不该误认成当前账号");

        // 统一小写、去尾部分隔符
        assert!(c2.iter().all(|s| s == &s.to_lowercase() && !s.ends_with('\\')));
        let _ = fs::remove_dir_all(&tmp);
    }

    /// Qoder 的登录档案在 0.4.x 换壳后有两个可能位置，profile 写的是候选列表；
    /// 必须挑"真有登录数据"的那个——认错了要么读到几个月前的旧账，要么换号换不动登录
    #[test]
    fn profile_candidates_pick_the_dir_with_login_data() {
        let tmp = std::env::temp_dir().join("cockpit-profile-cands-test");
        let _ = fs::remove_dir_all(&tmp);
        let instances = tmp.join("instances");
        let new_shell = tmp.join("com.qoder.app.stable");
        let legacy = tmp.join("Qoder");
        fs::create_dir_all(&new_shell).unwrap();
        fs::create_dir_all(&legacy).unwrap();

        let spec = format!("{}|{}", new_shell.to_string_lossy(), legacy.to_string_lossy());
        // 谁都没有登录数据 → 取第一个候选（新建账号时也得有个目标）
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(new_shell.as_path())
        );

        // 只有旧壳有 state.vscdb → 选旧壳
        fs::create_dir_all(legacy.join("User").join("globalStorage")).unwrap();
        fs::write(legacy.join("Local State"), "{}").unwrap();
        fs::write(legacy.join("User").join("globalStorage").join("state.vscdb"), "").unwrap();
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(legacy.as_path())
        );
        assert!(has_login_data(&legacy));

        // 新壳也有 auth.v1.dat → 按候选顺序优先新壳（0.4.3 就是它）
        fs::write(new_shell.join("auth.v1.dat"), b"v10xx").unwrap();
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(new_shell.as_path())
        );
        assert!(has_login_data(&new_shell));
        // 只有 Local State 还不算登录过
        assert!(!has_login_data(&new_shell.join("nonexistent")));

        // CEF 产品（例如豆包）的登录态位于 User Data 下的 Network/Cookies。
        let cef = tmp.join("CEF");
        let cookies = cef.join("User Data/Default/Network/Cookies");
        fs::create_dir_all(cookies.parent().unwrap()).unwrap();
        fs::write(cookies, b"sqlite fixture").unwrap();
        assert!(has_login_data(&cef));

        // 单个候选（不带 `|`）照旧可用
        let one = legacy.to_string_lossy().to_string();
        assert_eq!(
            resolve_profile_in(&one, &instances).as_deref(),
            Some(legacy.as_path())
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    /// Qoder 系换号目标绝不能是 agent 的运行时家目录（~/.qoder）：
    /// 那是被会话占着的目录，rename 必然「拒绝访问」
    #[test]
    fn qoder_profile_is_not_the_agent_runtime_home() {
        for (id, ok_ends) in [("qoder", ["com.qoder.app.stable", "Qoder"]),
                              ("qoder-cn", ["com.qodercn.app.stable", "QoderCN"])] {
            let d = profile_dir(id).expect("Qoder 系该有换号目标");
            let s = d.to_string_lossy().into_owned();
            // 注意 `com.qoder.app.stable` 本身含 ".qoder"，所以按路径分量判
            let runtime = d.components().any(|c| c.as_os_str() == ".qoder");
            assert!(!runtime, "{id} 的换号目标不该落在运行时家目录：{d:?}");
            assert_ne!(d, home().join(".qoder"));
            assert!(d.is_absolute(), "{id} 的换号目标该是绝对路径：{d:?}");
            assert!(
                ok_ends.iter().any(|e| s.ends_with(e)),
                "{id} 的换号目标看着不对：{d:?}"
            );
        }
    }

    /// 换号到底要不要动文件——这张表决定驾驶舱有没有资格要求用户关掉客户端。
    /// 共用一份档案的产品（Qoder 系 / WorkBuddy / ZCode / TRAE…）账号目录就是默认档案本身，
    /// 切过去一个字节都不改，却曾被按"换号"流程去 kill 整个程序的进程树。
    #[test]
    fn switching_to_the_shared_profile_itself_moves_nothing() {
        let prof = std::path::Path::new("C:/Users/x/AppData/Roaming/com.qodercn.app.stable");
        // 目标 == 默认档案、没挂链接、同级没让位备份：空操作
        assert_eq!(
            swap_op_for(prof, prof, false, false),
            SwapOp::Nothing,
            "共用一份档案的换号不该要求关程序"
        );
        // 路径只差大小写与尾斜杠，仍是同一份
        let same = std::path::Path::new("C:\\users\\x\\AppData\\Roaming\\com.qodercn.app.stable\\");
        assert_eq!(swap_op_for(prof, same, false, false), SwapOp::Nothing);
        // 别的目录（instances/ 下的账号档案）：要挂 junction，是真活
        let other = std::path::Path::new("D:/AgentData/.agent-cockpit/instances/qoder-cn/账号2");
        assert_eq!(swap_op_for(prof, other, false, false), SwapOp::Moves);
        // 同名但默认入口现在是 junction（这个号正被挂着）：换走要摘链接
        assert_eq!(swap_op_for(prof, prof, true, false), SwapOp::Moves);
        // 同级躺着让位备份：换回来要改名
        assert_eq!(swap_op_for(prof, prof, false, true), SwapOp::Moves);
    }

    /// TRAE CN（原 TraeWork）的换号目标必须是 userData（%APPDATA% 下的登录目录，
    /// storage.json 在那），不是 ~/.trae-cn——那是它的运行时数据目录（对话历史
    /// assistant / 插件 plugins / skills / mcps），换它既换不动登录，
    /// 又可能把正在用的插件和对话记录搬乱。
    /// 2026-10-11 升级把目录从 TRAE SOLO CN 改名 Trae CN：新版优先，老安装回落旧目录。
    #[test]
    fn trae_profile_points_at_userdata_not_runtime_home() {
        let d = profile_dir("traework-cn").expect("TRAE CN 该有换号目标");
        let s = d.to_string_lossy().to_lowercase();
        assert!(
            s.ends_with("trae cn") || s.ends_with("trae solo cn"),
            "TRAE CN 的换号目标该是 %APPDATA% 下的登录目录（Trae CN 优先、TRAE SOLO CN 回落），实际：{s}"
        );
        assert!(d.is_absolute(), "该是绝对路径：{d:?}");
        assert_ne!(d, home().join(".trae-cn"));
        // 运行时数据目录 ~/.trae-cn 不该被当成换号目标
        assert!(!d.components().any(|c| c.as_os_str() == ".trae-cn"));
        // 有登录数据（Local State + state.vscdb），has_login_data 该认得出
        assert!(has_login_data(&d), "userData 目录该有登录数据标志：{d:?}");
    }

    /// 换号后目标目录变成 junction，解析必须继续认它——否则会漂回另一个"有登录数据"的
    /// 候选目录，swap_clear 就还原到错的地方（把备份还到没换过的那个目录上）
    #[test]
    fn swapped_junction_wins_over_other_candidates_with_login() {
        let tmp = std::env::temp_dir().join("cockpit-junction-resolve-test");
        let _ = fs::remove_dir_all(&tmp);
        let instances = tmp.join("instances");
        let new_shell = tmp.join("com.qoder.app.stable");
        let legacy = tmp.join("Qoder");
        // 换号链接的目标必须是本产品 instances/ 下的账号目录（is_swap_link 的判据）
        let inst = instances.join("账号1");
        for d in [&new_shell, &legacy, &inst] {
            fs::create_dir_all(d).unwrap();
        }
        // 旧壳那份有登录数据，新壳是空的 → 没换号时该选旧壳
        fs::create_dir_all(legacy.join("User").join("globalStorage")).unwrap();
        fs::write(legacy.join("Local State"), "{}").unwrap();
        fs::write(legacy.join("User").join("globalStorage").join("state.vscdb"), "").unwrap();
        let spec = format!(
            "{}|{}",
            new_shell.to_string_lossy(),
            legacy.to_string_lossy()
        );
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(legacy.as_path())
        );

        // 把新壳那个目录换成指向账号目录的 junction（就是"已换号"的状态）→ 解析必须认它
        let _ = fs::remove_dir(&new_shell);
        let st = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &new_shell.to_string_lossy(),
                &inst.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "mklink /J 失败：{}",
            String::from_utf8_lossy(&st.stdout)
        );
        assert!(is_reparse_point(&new_shell), "该是 reparse point");
        assert!(is_swap_link_in(&new_shell, &instances), "目标在 instances/ 下，算换号链接");
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(new_shell.as_path())
        );

        // 即便这时旧壳那份仍然是"有登录数据"的，也不能把它选走
        assert!(has_login_data(&legacy));
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(new_shell.as_path())
        );
        let _ = fs::remove_dir(&new_shell);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 别名链接不算换号：`%APPDATA%\QoderCN` 曾被一次失败的换号重新接成了指向同一个
    /// 真实档案 `com.qodercn.app.stable` 的自指链接，`.cockpit-original` 也还躺在旁边。
    /// 以前 resolve_profile 只要看见 reparse point 就选它，于是 profile_dir 变成那个别名，
    /// `shares_one_profile` 又因为"默认入口挂着链接"判成"已被换号接管"——
    /// 卡片掉进「仅可换号」，点「切到本账号并打开」就去 kill 整个 qoder.cn.exe 进程树，
    /// 而磁盘上一个字节都不需要改。别名必须被看穿，继续按登录数据挑真档案。
    #[test]
    fn alias_link_does_not_hijack_the_real_profile() {
        let tmp = std::env::temp_dir().join("cockpit-alias-link-test");
        let _ = fs::remove_dir_all(&tmp);
        let instances = tmp.join("instances");
        let real = tmp.join("com.qodercn.app.stable");
        let alias = tmp.join("QoderCN");
        fs::create_dir_all(&real).unwrap();
        fs::create_dir_all(&instances).unwrap();
        // 真档案里有登录数据（0.4.x 新壳就写这儿）
        fs::write(real.join("auth.v1.dat"), b"v10xx").unwrap();
        fs::write(real.join("Local State"), "{}").unwrap();
        // 别名：指向同一个真档案的链接（不是换号——目标是同级的真档案，不在 instances/ 下）
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &alias.to_string_lossy(), &real.to_string_lossy()])
            .output()
            .unwrap();
        assert!(st.status.success(), "mklink /J 失败：{}", String::from_utf8_lossy(&st.stdout));
        assert!(is_reparse_point(&alias));
        assert!(!is_swap_link_in(&alias, &instances), "指向同级真档案的别名不是换号链接");

        let spec = format!("{}|{}", real.to_string_lossy(), alias.to_string_lossy());
        assert_eq!(
            resolve_profile_in(&spec, &instances).as_deref(),
            Some(real.as_path()),
            "别名不该把真档案挤走（挤走了这张卡就会掉进「仅可换号」）"
        );

        // 断链仍是换号入口：目标已被删的那种最需要被认出来并修掉
        let dangling = tmp.join("QoderCN-dangling");
        let gone = tmp.join("no-such-account");
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &dangling.to_string_lossy(), &gone.to_string_lossy()])
            .output()
            .unwrap();
        assert!(st.status.success(), "mklink /J 失败：{}", String::from_utf8_lossy(&st.stdout));
        assert!(is_swap_link_in(&dangling, &instances), "断链该被认成换号入口");
        let _ = fs::remove_dir(&alias);
        let _ = fs::remove_dir(&dangling);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 真机才跑（`cargo test -- --include-ignored`）：这台机器上 Qoder CN 的默认入口
    /// `%APPDATA%\QoderCN` 是一次失败换号留下的**自指别名链接**（指向同一个真实档案
    /// `com.qodercn.app.stable`，`.cockpit-original` 还躺在旁边）。
    /// 别名不许把真档案挤走，也不许把产品判成「仅可换号」——掉进那条分支之后，
    /// 点「切到本账号并打开」会去 kill 整个 qoder.cn.exe 进程树，而磁盘上一个字节都不需要改。
    #[test]
    #[ignore]
    fn real_machine_qoder_cn_is_a_shared_profile_not_a_swap() {
        let d = profile_dir("qoder-cn").expect("Qoder CN 该有档案目录");
        assert!(
            d.to_string_lossy().ends_with("com.qodercn.app.stable"),
            "别名链接不该把真档案挤走：{d:?}"
        );
        assert!(!is_swap_link("qoder-cn", &d), "真档案本身不该被认成换号链接：{d:?}");
        assert!(shares_one_profile("qoder-cn"), "它就该被认成「账号共用一份档案」");
        let inst = load_instances("qoder-cn");
        let dir = inst
            .first()
            .and_then(|m| m["data_dir"].as_str())
            .map(std::path::PathBuf::from)
            .expect("这台机器上该有 Qoder CN 的账号卡");
        assert!(swap_changes_nothing("qoder-cn", &dir), "切到共用档案不该动任何文件");
    }

    fn mk_junction(link: &Path, target: &Path) {
        let st = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "mklink /J 失败：{}",
            String::from_utf8_lossy(&st.stdout)
        );
    }

    /// 断链（junction 指向已经不存在的账号目录）必须判成"没绑定"。
    /// 判错的话：换号会以为"已经是它"而不去修链接，删除也不会先还原默认——
    /// Qoder 国际版那次「无法创建或写入本地数据目录」+ 开始菜单图标变白纸就是这么留下的。
    #[test]
    fn dangling_junction_is_not_a_binding() {
        let tmp = std::env::temp_dir().join("cockpit-dangling-junction-test");
        let _ = fs::remove_dir_all(&tmp);
        let link = tmp.join("com.qoder.app.stable");
        let inst = tmp.join("账号1");
        fs::create_dir_all(&link).unwrap();
        fs::create_dir_all(&inst).unwrap();
        fs::remove_dir(&link).unwrap();
        mk_junction(&link, &inst);
        assert_eq!(reparse_bound_dir(&link).as_deref(), Some(inst.as_path()));

        fs::remove_dir_all(&inst).unwrap();
        assert_eq!(reparse_bound_dir(&link), None, "目标没了就不算绑定");
        assert!(is_reparse_point(&link), "链接本身还挂在那儿");

        let _ = fs::remove_dir_all(&tmp);
    }

    /// junction 目标只有落在**这个产品自己的** instances/<app>/ 下才算它的当前账号。
    /// WorkBuddy 与 WorkBuddy AI 共用一个档案目录，不卡父目录就会互相把对方的账号
    /// 认成自己的，然后 self_check 把换号记录写脏。
    #[test]
    fn bound_name_only_counts_instances_under_this_app() {
        let inst = Path::new(r"C:\Users\x\.agent-cockpit\instances");
        let zcode = inst.join("zcode");
        assert_eq!(
            instance_name_under(&zcode.join("demo_account_intl"), &zcode).as_deref(),
            Some("demo_account_intl")
        );
        assert_eq!(instance_name_under(&inst.join("workbuddy/demo_account_cn"), &zcode), None);
        assert_eq!(instance_name_under(Path::new("D:\\Somewhere\\Else"), &zcode), None);
        assert_eq!(instance_name_under(&zcode, &zcode), None, "产品目录本身不是账号");
    }

    /// Qoder 的登录档案在 %APPDATA%\<产品>，不能只认 LOCALAPPDATA——
    /// 认错了就换不动登录（打开还是原来那个号）
    #[test]
    fn appdata_template_is_expanded_for_qoder_profiles() {
        let ad = std::env::var("APPDATA").unwrap_or_default();
        assert!(!ad.is_empty(), "本机该有 APPDATA");
        let p = expand("{APPDATA}/Qoder");
        assert!(p.to_string_lossy().ends_with("AppData\\Roaming\\Qoder")
            || p.to_string_lossy().ends_with("AppData/Roaming/Qoder"), "实际：{p:?}");

        let q = app_def("qoder").expect("qoder 该在 curated 里");
        assert_eq!(q.profile.as_deref(), Some("{APPDATA}/com.qoder.app.stable|{APPDATA}/Qoder"));
        // 0.4.x 新壳的目录里就有 auth.v1.dat，所以解析结果是它
        let d = profile_dir("qoder").unwrap();
        assert_eq!(d, PathBuf::from(&ad).join("com.qoder.app.stable"));
        // 一定不能是 ~/.qoder（那是 agent 运行时家目录，换它既无效又被占）
        assert_ne!(d, home().join(".qoder"));
        assert!(!d.components().any(|c| c.as_os_str() == ".qoder"));
    }

    /// `~/.qoder` 不是可换号的登录档案，要能被认出来并拦住
    #[test]
    fn runtime_home_is_recognized_and_refused() {
        let tmp = std::env::temp_dir().join("cockpit-runtime-home-test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // 空目录 / 只有 1 个标志文件：不算
        assert!(!looks_like_runtime_home(&tmp));
        fs::write(tmp.join("mcp-router.json"), "{}").unwrap();
        assert!(!looks_like_runtime_home(&tmp), "只命中 1 个不算，避免误伤普通档案");

        // 真实的 ~/.qoder：.auth bin ipc host-actions projects tasks mcp-router.json …
        fs::write(tmp.join(".qoder-app-status.json"), "{}").unwrap();
        fs::create_dir_all(tmp.join("host-actions")).unwrap();
        assert!(looks_like_runtime_home(&tmp), "命中 3 个该判为运行时家目录");

        // 真正的登录档案（Local State + state.vscdb）不该被误判
        let pf = std::env::temp_dir().join("cockpit-real-profile-test");
        let _ = fs::remove_dir_all(&pf);
        fs::create_dir_all(pf.join("User").join("globalStorage")).unwrap();
        fs::write(pf.join("Local State"), "{}").unwrap();
        fs::write(pf.join("User").join("globalStorage").join("state.vscdb"), "").unwrap();
        assert!(!looks_like_runtime_home(&pf));

        let _ = fs::remove_dir_all(&tmp);
        let _ = fs::remove_dir_all(&pf);
    }

    /// 换号前要能点出"谁占着"：Qoder 系的 locker 曾经错抄成 codex 的 exe 名，
    /// 结果"强制换号"杀不掉真正的占用者，rename 照样拒绝访问。
    /// 反过来也不能串：qoder 和 qoder-cn 共用一张名单时，给国际版换号会把正在跑的
    /// 12 个 `qoder cn.exe` 全列成占用者——CN 开着就永远换不动国际版。
    /// WorkBuddy 与国内版/WorkBuddy AI 也不能互串：WorkBuddy AI 的 exe 是 WorkBuddyAI.exe，
    /// **绝不能把国内版的 WorkBuddy.exe 算成 WorkBuddy AI 的占用者**（这条 curated 早先整条
    /// 抄了国内版，就是这个坑的档案版；现在三处——exes / profile / lockers——全部拆开）。
    /// 新登记的四家（qwenwork/dsh/marvis/xiaomi-mimo）也各自只认自家 exe。
    #[test]
    fn lockers_stay_per_product() {
        let q = lockers("qoder");
        assert!(q.contains(&"qoder.exe"), "qoder 该认自己的 exe：{q:?}");
        assert!(!q.contains(&"qoder cn.exe"), "qoder 不该把 CN 的进程算成占用者：{q:?}");
        let cn = lockers("qoder-cn");
        assert!(cn.contains(&"qoder cn.exe"), "qoder-cn 该认自己的 exe：{cn:?}");
        assert!(!cn.contains(&"qoder.exe"), "qoder-cn 不该把国际版的进程算成占用者：{cn:?}");
        for id in ["qoder", "qoder-cn"] {
            let l = lockers(id);
            assert!(!l.contains(&"codex.exe"), "{id} 不该带 codex 的 exe：{l:?}");
            assert!(!l.contains(&"chatgpt.exe"), "{id} 不该带 chatgpt 的 exe：{l:?}");
        }
        assert_eq!(lockers("codex"), &["chatgpt.exe", "codex.exe"]);
        assert!(lockers("不存在的产品").is_empty());
    }

    /// 新登记几家：档案目录解析的落点必须各归各家（本机实测判据）。
    /// 千问办公 auth-v2.dat 在 {APPDATA}\QwenWorkCN（resolve_profile 靠 has_login_data 认它，
    /// 不会漂到 {APPDATA}\QwenWork 这类旧壳残留）；dsh 认 ~/.dsh（.credentials.yaml）；
    /// marvis 就是一条 symlink → 腾讯用户目录，原样返回；xiaomi-mimo 在 {APPDATA}。
    #[test]
    fn new_products_profiles_resolve_to_their_own_dirs() {
        let ad = std::env::var("APPDATA").expect("本机该有 APPDATA");
        let d = profile_dir("qwenwork").expect("千问办公该有档案目录");
        assert_eq!(d, PathBuf::from(&ad).join("QwenWorkCN"), "实际：{d:?}");
        let d = profile_dir("dsh").expect("dsh 该有档案目录");
        assert_eq!(d, home().join(".dsh"), "登录态在 ~/.dsh，不该漂到 APPDATA 那份 userData");
        let d = profile_dir("marvis").expect("marvis 该有档案目录");
        assert_eq!(d, home().join(".marvis"));
        // ~/.marvis 是 Marvis 自己建的 symlink（指向腾讯用户目录）。**本机没装 Marvis 时
        // 这条路径压根不存在**，此时"是不是 symlink"无从谈起——判红只会让所有人在
        // 没装过 Marvis 的机器上编译不过（2026-11-10 踩到：本机 Marvis 已卸载）。
        // 所以只在目录存在时验这条判据。
        if d.exists() {
            assert!(
                is_reparse_point(&d),
                ".marvis 是产品自建 symlink，换号判据走不通（见 apps() 注释）"
            );
        }
        let d = profile_dir("xiaomi-mimo").expect("xiaomi-mimo 该有档案目录");
        assert_eq!(d, PathBuf::from(&ad).join("Xiaomi MiMo"), "实际：{d:?}");
        // WorkBuddy AI 档案解析到 .workbuddy-ai，和国内版 .workbuddy 不撞车
        assert_eq!(profile_dir("workbuddy-intl").as_deref(), Some(home().join(".workbuddy-ai").as_path()));
        assert_eq!(profile_dir("workbuddy").as_deref(), Some(home().join(".workbuddy").as_path()));
    }

    /// WorkBuddy 国内版与 WorkBuddy AI 的占用者名单互不越界：
    /// WorkBuddy AI 换号绝不能把国内版的 WorkBuddy.exe 列成占用者（反之亦然）。
    #[test]
    fn workbuddy_intl_does_not_claim_domestic_exe_as_locker() {
        let intl = lockers("workbuddy-intl");
        assert!(intl.contains(&"workbuddyai.exe"), "workbuddy-intl 该认自己的 exe：{intl:?}");
        assert!(!intl.contains(&"workbuddy.exe"), "workbuddy-intl 不该把国内版进程算成占用者：{intl:?}");
        let dom = lockers("workbuddy");
        assert!(dom.contains(&"workbuddy.exe"), "workbuddy 该认自己的 exe：{dom:?}");
        assert!(!dom.contains(&"workbuddyai.exe"), "workbuddy 不该把 WorkBuddy AI 进程算成占用者：{dom:?}");
    }

    /// 新登记的四家（qwenwork/dsh/marvis/xiaomi-mimo）各自只认自家 exe，互不越界；
    /// 也不能把 WorkBuddy/Qoder 系的 exe 混进来。
    #[test]
    fn new_products_lockers_are_self_only() {
        let cases: &[(&str, &[&str])] = &[
            ("qwenwork", &["qwenworkcn.exe"]),
            ("dsh", &["deepseek harness.exe"]),
            ("marvis", &["marvis.exe"]),
            ("xiaomi-mimo", &["xiaomi mimo.exe"]),
        ];
        for (id, must) in cases {
            let l = lockers(id);
            for m in must.iter() {
                assert!(l.contains(m), "{id} 该认自己的 {m}：{l:?}");
            }
            // 不得越界
            for other in ["workbuddy.exe", "workbuddyai.exe", "qoder.exe", "qoder cn.exe"] {
                assert!(!l.contains(&other), "{id} 不该把 {other} 算成占用者：{l:?}");
            }
        }
    }

    /// WorkBuddy AI与国内版的档案目录不共用：
    /// 早先 workbuddy-intl 的 profile 整条抄了国内版的 .workbuddy，于是两张卡
    /// 指向同一份档案，自动发现又把真正的 .workbuddy-ai 收成 auto-workbuddyai，
    /// 用户因此看到"两条 WorkBuddy"。这条钉死判据：两者 profile 不同、
    /// WorkBuddy AI 的档案目录就是 .workbuddy-ai（账号用户目录 示例用户 B 确实在它下面）。
    #[test]
    fn workbuddy_intl_and_domestic_have_separate_profiles() {
        let dom = app_def("workbuddy").expect("workbuddy 该在 curated 里");
        let intl = app_def("workbuddy-intl").expect("workbuddy-intl 该在 curated 里");
        assert_eq!(dom.profile.as_deref(), Some(".workbuddy"));
        assert_eq!(intl.profile.as_deref(), Some(".workbuddy-ai"), "WorkBuddy AI 该指自己的档案");
        // 两者档案目录归一化后不能相同（不共用）
        let k = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
        assert_ne!(k(dom.profile.as_deref().unwrap()), k(intl.profile.as_deref().unwrap()));
        // 两者 exe 文件名也不能相同（不共用）
        assert_ne!(exe_name(&dom).to_lowercase(), exe_name(&intl).to_lowercase());
        assert_eq!(exe_name(&intl).to_lowercase().as_str(), "workbuddyai.exe");
        // claimed_profile_dirs 必须同时认下两个目录（发现条目不能抢任何一个）
        let claimed = claimed_profile_dirs();
        assert!(claimed.iter().any(|p| p.ends_with("/.workbuddy")), "国内版档案该被认领");
        assert!(claimed.iter().any(|p| p.ends_with("/.workbuddy-ai")), "WorkBuddy AI 档案该被认领");
    }
}

pub fn set_swap(cfg: &mut Value, app_id: &str, val: Option<Value>) {
    let obj = cfg
        .as_object_mut()
        .expect("config must be object")
        .entry("swaps")
        .or_insert_with(|| json!({}));
    let o = obj.as_object_mut().expect("swaps must be object");
    match val {
        Some(v) => {
            o.insert(app_id.into(), v);
        }
        None => {
            o.remove(app_id);
        }
    }
}

#[cfg(test)]
mod msix_tests {
    use super::*;

    #[test]
    fn claude_desktop_is_distinct_from_cli_and_does_not_manage_user_data() {
        let desktop = app_def("claude-desktop").expect("Claude 桌面版应已登记");
        let cli = app_def("claude").expect("Claude Code CLI 应保持独立");
        assert_eq!(desktop.kind, "plain");
        assert!(!desktop.isolatable);
        assert!(desktop.env.is_empty());
        assert!(desktop.profile.is_none(), "Claude-3p 不得交给目录换号系统");
        assert!(profile_dir(&desktop.id).is_none());
        assert_eq!(cli.kind, "cli");
        assert_eq!(cli.env, "CLAUDE_CONFIG_DIR");
        assert_eq!(cli.profile.as_deref(), Some(".claude"));
        assert_ne!(exe_name(&desktop).to_lowercase(), exe_name(&cli).to_lowercase());
        assert_eq!(registered_app_id(&desktop.id), Some("Claude_pzs8sxrjxfjjc!Claude"));
        assert!(registered_app_id(&cli.id).is_none());
        assert!(native_data_dir(&cli.id).is_none());
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            if local.is_absolute() {
                assert_eq!(native_data_dir(&desktop.id), Some(local.join("Claude-3p")));
            }
        }
        assert!(desktop.exes.iter().all(|p| p.contains("Claude_*") && !p.contains("Claude-3p")));
    }

    /// 只读实机检查：即使开始菜单快捷方式仍指向已卸载的旧版本，
    /// 内置版本通配也应找到当前安装，并能出现在程序侧栏。
    #[test]
    #[ignore]
    fn real_claude_desktop_registration_is_visible_without_creating_an_account() {
        let desktop = app_def("claude-desktop").unwrap();
        let exe = resolve_exe(&desktop).expect("实机应已安装 Claude MSIX");
        assert!(exe.is_file());
        assert_eq!(exe.file_name().unwrap().to_string_lossy().to_lowercase(), "claude.exe");
        assert!(exe.to_string_lossy().contains("Claude_"));
        assert!(all_apps().iter().any(|a| a.id == desktop.id), "已安装的 Claude 应在侧栏中");
        assert!(profile_dir(&desktop.id).is_none());
    }

    /// 档案被挪出默认位置时启动参数要能读到它；缺失、相对路径一律不认，
    /// 否则会把客户端带到一个不存在的目录上，再照默认位置重建一份。
    #[test]
    fn profile_override_only_accepts_existing_absolute_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("profile-overrides.json");
        let kept = tmp.path().join("profile");
        fs::create_dir(&kept).unwrap();
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        let body = format!(
            "{{\"raccoon\":\"{}\",\"gone\":\"{}\",\"rel\":\"profile\"}}",
            esc(&kept),
            esc(&tmp.path().join("gone"))
        );
        fs::write(&file, body).unwrap();
        assert_eq!(profile_override_in(&file, "raccoon"), Some(kept));
        assert_eq!(profile_override_in(&file, "gone"), None);
        assert_eq!(profile_override_in(&file, "rel"), None);
        assert_eq!(profile_override_in(&file, "unregistered"), None);
    }

    /// 玻尔·科学空间（bohrium / SciX，2026-12-15 收录）：
    /// - 原生 WebView2 壳，按 plain 登记、不可多开；
    /// - 启动入口只认顶层启动器 scix-launcher.exe（真主程序在 versions\<版本>\scix.exe，
    ///   由启动器按 active-version 校验后拉起），词根剥掉 launcher 后正好是 "scix"，
    ///   能认领正在跑的主进程 scix.exe；
    /// - 登录 cookie 罐在 {LOCALAPPDATA}\com.bohrium.scix\.cookies，档案首选就是它。
    #[test]
    fn bohrium_is_curated_plain_and_launches_through_its_launcher() {
        let def = app_def("bohrium").expect("玻尔·科学空间必须在内置登记表里");
        assert_eq!(def.name, "玻尔·科学空间");
        assert_eq!(def.kind, "plain");
        assert!(!def.discovered && !def.isolatable);
        assert_eq!(exe_name(&def).to_lowercase(), "scix-launcher.exe");
        assert!(def.exes.iter().all(|p| p.ends_with("scix-launcher.exe")), "不得把 versions 里的主程序登记成启动入口：{:?}", def.exes);
        // 词根认领（procs::product_root 剥掉 launcher 后是 "scix"）由 procs 侧的单测守，
        // 这里只钉住登记表这边的契约：主文件名必须就是启动器。
        assert_eq!(short_name("bohrium"), "玻尔");
        let lock = lockers("bohrium");
        assert!(lock.contains(&"scix.exe") && lock.contains(&"scix-launcher.exe"));
        let spec = def.profile.expect("应登记档案候选");
        assert!(spec.split('|').next().unwrap().contains("com.bohrium.scix"), "首选档案应是登录 cookie 所在目录：{spec}");
        // 档案解析不依赖本机有没有装：两个候选都不存在时也落到首选 com.bohrium.scix
        let first = one_profile(spec.split('|').next().unwrap());
        assert!(first.to_string_lossy().to_lowercase().ends_with("com.bohrium.scix"));
        // 登录态就一个文件：换号凭据包只收 .cookies（EBWebView / brain.db / 阅读器库都不进包）
        assert_eq!(auth_pack_files("bohrium"), &[".cookies"]);
        assert!(auth_switch_ok("bohrium"), "本机 .cookies 在 → 必须给得出「切换账号」");
        // 额度直读登记（local_quota::LOCAL_STORES）与内置登记表必须同时存在，
        // 只收程序不接直读的话，卡片上永远是"读不到登录态"
        assert!(crate::local_quota::store_for("bohrium").is_some(), "bohrium 没接额度直读");
    }
}
