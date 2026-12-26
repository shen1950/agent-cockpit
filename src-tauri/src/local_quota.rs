// 从本机直读客户端自己存的余额：具体解密在 agenthub（它已解决 v10/DPAPI 这套落点），
// 这里负责调用、换算成驾驶舱的多笔积分结构，并做"账号绑定"校验防止串号。
use serde_json::{json, Value};
use std::path::Path;

/// 驾驶舱程序 id → agenthub 认识的产品名。只有确证能本机直读的才列进来。
pub const LOCAL_STORES: &[(&str, &str)] = &[
    ("qoder-cn", "qoder-cn"),
    ("qoder", "qoder"),
    ("workbuddy", "workbuddy"),
    ("workbuddy-intl", "workbuddy-intl"),
    ("astudio", "astudio"),
    ("minimax", "minimax"),
    ("traework-cn", "trae-cn"),
    // ZCode（智谱）：凭据是 AES-256-GCM（enc:v1 本地派生密钥 / enc:v2 系统凭据库密钥）；
    // 登录态就在实例目录自己的 v2/credentials.json 里（~/.zcode 整体被换号），
    // 所以按账号目录读即可、无需回落。enc:v2 的密钥不跟目录走，见 agenthub._zcode_v2_key。
    ("zcode", "zcode"),
    // 2026-10-11 新登记四家（接口与落点都已实测；agenthub 侧产品名与 id 同名）：
    // 千问办公：{APPDATA}\QwenWorkCN\auth-v2.dat（os_crypt v10 信封）
    ("qwenwork", "qwenwork"),
    // DeepSeek Harness：~/.dsh/.credentials.yaml 完全明文
    ("dsh", "dsh"),
    // Marvis：.marvis（symlink→腾讯用户目录）\mobile_address.json 明文 access_token
    ("marvis", "marvis"),
    // Xiaomi MiMo：{APPDATA}\Xiaomi MiMo\Partitions\xiaomi-account\Network\Cookies（SQLite, os_crypt）
    ("xiaomi-mimo", "xiaomi-mimo"),
    // 2026-10-18 新登记两家（都只能认出"登的是谁"、读不到额度，照 MiMo 的规矩：
    // left/total 报 None，绝不拿 0 冒充余额；登录态都是整机一份的固定位置）：
    //   antigravity  {APPDATA}\Antigravity\User\globalStorage\state.vscdb 的
    //                antigravityAuthStatus 明文 JSON（name/apiKey/email，Google OAuth 账号）。
    //                厂商没有任何余额接口——按 Google 账号计费。
    //   coze         {APPDATA}\Coze\Partitions\coze-browser…\Local Storage\leveldb 里
    //                view_mode 的 "user" 字段（数字 userId）。没有昵称/邮箱/余额接口。
    ("antigravity", "antigravity"),
    ("coze", "coze"),
    // 妙手（美团 CatPaw）：~/.meituan-catpaw/auth.json 明文 accessToken，
    // 额度走服务端 catx.nocode.cn/api/gateway/credit/balance（可用积分 + 套餐 + 刷新时间）。
    // 注意这个号**没有 refresh_token**，令牌一过期官方自己的日志就是 refresh_unsupported、
    // 还会把 auth.json 清成空——所以读不到时如实报错，别显示成 0 积分。
    ("catpaw", "catpaw"),
    // 商汤小浣熊（2026-11-05 实测）：登录态明文 ~/.office-raccoon/agent/config/auth.json，
    // access_token 是 HS256 JWT（iss=xiaohuanxiong.com/iam，sub=pu-… 即平台用户 id）；
    // 分档余额、签到回执和订单由 agenthub 与本地收支台账合并。
    // 登录态就在档案目录里，所以**不**进 falls_back_to_default：按账号目录读得到各自的号。
    ("raccoon", "raccoon"),
    // 豆包（2026-11-10 实测）：登录态是 doubao.com 会话 cookie，存在
    // {LOCALAPPDATA}\Doubao\User Data\Default\Network\Cookies（SQLite，os_crypt v10，
    // 明文前 32 字节是 SHA256(host_key) 的 domain 绑定）。agenthub 的 doubao store 解出
    // cookie 后打 /passport/account/info/v2 认人、/alice/ug/campaign/v3/detail 读签到进度。
    // **只出账号、不出额度**：签到活动只给 progress.total_amount（累计获得），厂商没有
    // "还剩多少"的接口——所以 left/total 报 None，别把累计值当余额画出来。
    ("doubao", "doubao"),
    // 玻尔·科学空间（Bohrium / SciX，2026-12-15 实测）：登录态是产品自己的**明文 cookie 罐**
    //   {LOCALAPPDATA}\com.bohrium.scix\.cookies（JSON 数组，raw_cookie 里 brmToken 是 RS256 JWT，
    //   payload.identity.userId 就是玻尔用户 id）；额度叫**光子**（1 元 = 100 光子），
    //   走 www.bohrium.com 的两个平台接口：benefits/quota/info（本月套餐 + 额外）+ membership/info
    //   （会员等级与到期日）。两档都是**汇总数**，厂商没给逐笔，所以只有 groups 里各一笔。
    //   登录态就在档案目录里（.cookies），所以**不**进 falls_back_to_default：换号后按账号目录读到各自的号。
    ("bohrium", "bohrium"),
];

pub fn store_for(app_id: &str) -> Option<&'static str> {
    LOCAL_STORES.iter().find(|(id, _)| *id == app_id).map(|(_, s)| *s)
}

/// 反查：agenthub 的 store 名 → 驾驶舱的 app id。LOCAL_STORES 是 1:1 的，所以反查唯一。
/// 签到页要按账号展开时，手上只有 store（agenthub 报的），得换回 app id 才能找到账号卡。
pub fn app_for_store(store: &str) -> Option<&'static str> {
    LOCAL_STORES.iter().find(|(_, s)| *s == store).map(|(id, _)| *id)
}

/// 已登记直读通道的产品显示名（用 registry 的名字，没登记 id 的退回原样）。
/// 提示文案**别再写死一串名字**——那是第二份真值，加一家忘一家（这次修的就是它过期了）。
pub fn locally_readable_names() -> String {
    LOCAL_STORES
        .iter()
        .map(|(id, _)| {
            crate::registry::app_def(id).map(|a| a.name).unwrap_or_else(|| id.to_string())
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

#[derive(Debug, Clone)]
pub struct Quota {
    pub user_id: String,
    pub account: String,
    pub user_type: String,
    /// 厂商没给余额就是没给：这里必须是 Option，`unwrap_or(0.0)` 会把
    /// 「读不到额度」画成「剩 0 积分」——那是假话（Xiaomi MiMo 只有登录态可读）。
    pub left: Option<f64>,
    pub total: Option<f64>,
    pub expires_on: String,
    pub exceeded: bool,
    pub portions: Vec<Value>,
    /// agenthub 按 WorkBuddy 官方那三档归好的大组（套餐基础积分 / 平台奖励积分 / 购买积分），
    /// 每组带 items[] 逐笔明细与到期时间（精确到分）。界面照这层画，不再让用户自己拼。
    pub groups: Vec<Value>,
    /// 官方用量弹窗顶部那个套餐名（体验版 / 专业版），空 = 该产品没给
    pub plan_name: String,
    /// 计量单位跟着厂商口径走：Qoder/WorkBuddy 是 credits、AStudio 是积分、
    /// ZCode 与 Marvis 按 token 计数、DeepSeek 平台是人民币元。界面写死"积分"会把
    /// 3 亿 token 说成 3 亿积分，量级完全不是一回事。
    pub unit: String,
    /// "full" = 余额/到期日一应俱全；"usage_only" = 只有本机累计已用，余额读不到
    pub kind: String,
    pub used: f64,
    pub sessions: i64,
    pub last_active: String,
    /// "server" = 服务端实时数；其余（如 "local-cache"）= 客户端上次联网时的缓存
    pub source: String,
    /// 服务端那次读取失败的原因（空 = 实时读成功）。含 TOKEN_EXPIRE = 登录令牌已过期
    pub live_error: String,
    /// 登录态实际是从哪个文件读到的（Qoder 0.4.x 换壳后这是唯一能看出"读错档案"的线索）
    pub auth_from: String,
    /// 厂商**只给"累计获得"、不给余额**时的那个数（豆包：签到活动一共发过多少额度）。
    /// 有它就不能再在界面上写"额度读不到"——不是没数，是厂商没有"剩余"这个口径。
    /// 与 `left/total` 严格分开：把它当余额画比例就是假账。
    pub granted_total: Option<f64>,
    /// 按天消耗序列（波形图与热力图的数据源）：`{unit,days[],total,peak,peak_date,from,to}`，
    /// 读不出来时是 `{error:"…"}`，agenthub 那个产品压根没有逐笔时刻可聚时为 `Null`。
    /// 只有 WorkBuddy 系有这份数——它的本地库逐会话记了各资源包扣掉多少 credits。
    pub trend: Value,
}

impl Quota {
    pub fn is_usage_only(&self) -> bool {
        self.kind == "usage_only"
    }

    /// 只认到账号、没有任何额度数字的产品（MiMo / Antigravity / Coze）：
    /// left/total/逐笔明细全空。话术上必须避开"剩 未给出 / 未给出"——那不是
    /// "没读到"，是"厂商根本没有可显示的余额"（拿 0 冒充更是撒谎）。
    pub fn is_account_only(&self) -> bool {
        self.left.is_none() && self.total.is_none() && self.portions.is_empty() && !self.is_usage_only()
    }

    /// 界面话术用的单位词：`元` 直接显示，其余（credits/积分/token）保持厂商原词。
    pub fn unit(&self) -> &str {
        if self.unit.is_empty() { "credits" } else { self.unit.as_str() }
    }

    /// 只拿到「客户端上次联网时的缓存」、且服务端明确报了错：这份数不能当实时余额用。
    /// Qoder 的登录令牌过期后就是这样——服务端 401，本地只剩 8 月的旧快照，
    /// 若照原样显示，用户看到的是一个早已作废的「剩 500/500」。
    pub fn is_stale(&self) -> bool {
        // account_only 也排除：它的 live_error 说的是"厂商没有余额接口"（解释），
        // 不是"服务端没读成、只剩旧缓存"（警告）——把解释当警告会弹出一句
        // "上面的数字是缓存"对着一个根本没有数字的画面
        !self.is_usage_only() && !self.is_account_only() && !self.is_partial()
            && self.source != "server" && !self.live_error.trim().is_empty()
    }

    /// 余额**读到了**，只是某一部分（逐笔明细、逐包剩余）不完整。
    /// 千问办公 / 妙手 / AStudio 用 `source="partial"` 表达这种状态。
    /// 它的 live_error 是"哪一块没读全"的说明，不是"整份数是旧缓存"的警告——
    /// 拿它去触发旧缓存横幅，就会出现「余额 849 完全正确、卡片却说读不到服务端」（2026-11-26）。
    pub fn is_partial(&self) -> bool {
        self.source == "partial"
    }

    /// 令牌过期（要重新登录，或打开一次产品让它自动续期）
    pub fn token_expired(&self) -> bool {
        let e = self.live_error.to_ascii_uppercase();
        e.contains("TOKEN_EXPIRE") || e.contains("UNAUTHORIZED") || e.contains("401")
    }

    /// 说人话地解释「为什么这份数不能信、该怎么办」
    pub fn stale_hint(&self) -> String {
        if !self.is_stale() {
            return String::new();
        }
        if self.token_expired() {
            "读不到服务端实时余额：登录令牌已过期。上面这些是客户端上次联网时的缓存（可能已经很旧），\
             别当实时数用——打开一次该产品让它自动续期，或重新登录后再读。"
                .to_string()
        } else {
            format!(
                "读不到服务端实时余额（{}）。上面这些是客户端上次联网时的缓存，可能已经过期。",
                short_err(&self.live_error)
            )
        }
    }
}

/// 把 agenthub 带回来的多行报错压成一行短句，用于塞进界面提示
fn short_err(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(140).collect()
}

/// A wrapper can exit successfully after Python has written an exception to
/// stderr. Report the exception class without exposing credentials or paths.
fn agenthub_output_error(stdout: &[u8], stderr: &[u8]) -> String {
    let err = String::from_utf8_lossy(stderr);
    let exception = err.lines().rev().find_map(|line| {
        let name = line.trim().split(':').next().unwrap_or("");
        match name {
            "NameError" | "ImportError" | "ModuleNotFoundError" | "AttributeError"
            | "TypeError" | "ValueError" | "RuntimeError" | "OSError" => Some(name),
            _ => None,
        }
    });
    let kind = if stdout.iter().all(u8::is_ascii_whitespace) {
        "没有返回额度数据"
    } else {
        "返回的数据格式不正确"
    };
    match exception {
        Some(name) => format!("agenthub {kind}（脚本异常：{name}）"),
        None => format!("agenthub {kind}，请检查 agenthub 是否正常运行"),
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_i64().map(|x| x as f64))
}

/// 这次按账号读会不会落到"本机当前登录"而不是实例目录。
/// Qoder 系的登录态存在产品自己的档案里（新壳 `%APPDATA%\com.<bundle>.app.stable\auth.v1.dat`
/// 或旧壳 `%APPDATA%\<产品>\User\globalStorage\state.vscdb`），junction 换号只搬账号目录，
/// 实例目录里压根没有它自己的登录数据——按目录读只会报"没登录过"。
/// AStudio（明文 astron-session.json）与 MiniMax（mcode OAuth 令牌）同理：登录是整机一份，
/// 账号目录里没有时也回落到默认档案读，写不写得进这张卡仍由 userId 绑定把关。
pub fn falls_back_to_default(store: &str, data_dir: &str) -> bool {
    // Trae 登录态在 %APPDATA% 下的产品 userData（2026-10-11 升级后是 Trae CN，
    // 旧安装是 TRAE SOLO CN），实例目录里的 storage.json 是 launch 多开时
    // 留下的旧快照，不能当实时登录态读——始终回落读 APPDATA 那份正在用的。
    if store == "trae-cn" {
        return true;
    }
    // WorkBuddy（含 WorkBuddy AI）登录态在 %LOCALAPPDATA%\CodeBuddyExtension\Data\Public\auth\*.info，
    // 是整机一份、不在实例目录——始终回落，由 agenthub 读固定位置。
    if store == "workbuddy" || store == "workbuddy-intl" {
        return true;
    }
    // 2026-10-11 新登记四家，登录态全在**整机一份的固定位置**（照 WorkBuddy 先例始终回落，
    // 由 agenthub 端按产品名读固定位置；按账号实例目录读只会误报"这个账号没登录过"）：
    //   qwenwork     {APPDATA}\QwenWorkCN\auth-v2.dat ——产品没有按实例隔离的登录数据，
    //                实例目录里永远不会有它；
    //   dsh          ~/.dsh\.credentials.yaml ——整机就这一份明文凭据，
    //                实例目录（哪怕是原地账号）里的也只是产品自己的运行时数据；
    //   marvis       .marvis 本身是 symlink→%APPDATA%\Tencent\Marvis\User\<openid>，
    //                openid 编在链接目标里、由产品自己重指——它不是"账号各一份"的布局，
    //                按账号目录挂链接这条路不成立，只能整机一份地读；
    //   xiaomi-mimo  {APPDATA}\Xiaomi MiMo\Partitions\xiaomi-account\Network\Cookies，
    //                Electron 默认档案位置，整机一份。
    // 四家能不能把读数写进某张卡，仍由 commands.rs 的 userId 绑定守卫把关。
    if matches!(store, "qwenwork" | "dsh" | "marvis" | "xiaomi-mimo") {
        return true;
    }
    // 2026-10-18 两家同理（登录态整机一份：antigravity 的 state.vscdb 在
    // {APPDATA}\Antigravity\User\globalStorage、coze 的分区 localStorage 在
    // {APPDATA}\Coze\Partitions——实例目录里都不会有，按目录读只会误报"没登录过"）。
    // 换号后 junction 把 {APPDATA}\<产品> 指向当前账号的实例目录，agenthub 按
    // default_profile 给的固定路径读，拿到的就是当前挂着的那个号；能不能写进某张卡
    // 仍由 commands.rs 的 userId 绑定守卫把关。
    if matches!(store, "antigravity" | "coze") {
        return true;
    }
    (store.starts_with("qoder") || store == "astudio" || store == "minimax")
        && !crate::registry::has_login_data(Path::new(data_dir))
}

/// 回落时该读哪个目录：交给 registry 按"哪个真有登录数据"挑（Qoder 0.4.x 换壳后，
/// 登录档案有两个可能位置）。早先这里自己拼 `%APPDATA%\<产品>`，于是读到的是一份 8 月的旧账。
/// Trae 例外：登录态在 %APPDATA% 下的产品 userData（新版 Trae CN 优先、老安装
/// TRAE SOLO CN 回落），实例目录里的 storage.json 是 launch 多开时留下的旧快照、
/// 不是实时登录态——直接指 APPDATA，别去读实例目录那份旧 token。
/// WorkBuddy 例外：登录态在 %LOCALAPPDATA% 固定位置，agenthub 端忽略 --profile，直接返回 None 即可。
fn default_profile(store: &str) -> Option<String> {
    if store == "trae-cn" {
        if let Ok(appdata) = std::env::var("APPDATA") {
            // 新目录优先：旧目录只是迁移残留，新客户端登录后它永远不再更新，
            // 读它拿到的是冻结的登录快照——恰好是"串号"最隐蔽的来源。
            for name in ["Trae CN", "TRAE SOLO CN"] {
                let p = std::path::Path::new(&appdata).join(name);
                if p.exists() {
                    return Some(p.to_string_lossy().into_owned());
                }
            }
        }
        return None;
    }
    if store == "workbuddy" || store == "workbuddy-intl" {
        return None;
    }
    // 新四家（qwenwork / dsh / marvis / xiaomi-mimo）走默认分支就对了：
    // 它们的 app id 与 agenthub 产品名同名，而整机一份的登录态恰好就落在各自的
    // profile 目录里（auth-v2.dat 在 {APPDATA}\QwenWorkCN、.credentials.yaml 在 ~/.dsh、
    // mobile_address.json 在 .marvis 链接目标、Cookies 在 {APPDATA}\Xiaomi MiMo\Partitions），
    // profile_dir(store) 展开候选后返回的就是那个固定位置——把 --profile 交给 agenthub，
    // 读的还是整机一份，但落点由 registry 这一侧说了算，candidates 换了壳也不用两头改。
    // 2026-10-18 的 antigravity / coze 同理：profile_dir 给的是 {APPDATA}\Antigravity 与
    // {APPDATA}\Coze，agenthub 端各自往下找 User\globalStorage\state.vscdb /
    // Partitions\*\Local Storage\leveldb（换号后这条路径跟着 junction 走，读到的是当前账号）。
    // 玻尔·科学空间（bohrium）同理：profile 候选是 {LOCALAPPDATA}\com.bohrium.scix，
    // agenthub 就在那儿找 .cookies；换号后这条路径跟着链接走，读到的就是当前挂着的号。
    crate::registry::profile_dir(store).map(|p| p.to_string_lossy().into_owned())
}

/// 按账号读余额：实例目录里有登录数据就读它，否则读本机当前登录。
/// 调用方仍要用 userId 校验决定这份数能不能写进这张卡（见 commands.rs 的 mismatch 守卫）。
pub fn fetch_for_account(store: &str, data_dir: &str) -> Result<Quota, String> {
    if !falls_back_to_default(store, data_dir) {
        return fetch(store, Some(data_dir));
    }
    match default_profile(store) {
        Some(p) => fetch(store, Some(p.as_str())),
        None => fetch(store, None),
    }
}

/// TRAE CN 登录态身份直读：storage.json 里 iCubeAuthInfo://icube.cloudide 是 byteCrypto
/// 信封（AES-128-CBC，密钥由硬编码 qoe/zoe 两段 XOR 派生，不绑机器）。这里只解身份
/// （userId/昵称/邮箱/host），与 agenthub `_trae_decrypt_blob` 同一套常量与步骤。
/// 解不开返回 None——调用方据此拒绝把"认不出是谁"的登录态收进卡里。
pub fn trae_login_identity(storage_bytes: &[u8]) -> Option<(String, String)> {
    const QOE: [u8; 64] = [82, 9, 106, 213, 48, 54, 165, 56, 191, 64, 163, 158, 129, 243, 215, 251,
        124, 227, 57, 130, 155, 47, 255, 135, 52, 142, 67, 68, 196, 222, 233, 203,
        84, 123, 148, 50, 166, 194, 35, 61, 238, 76, 149, 11, 66, 250, 195, 78,
        8, 46, 161, 102, 40, 217, 36, 178, 118, 91, 162, 73, 109, 139, 209, 37];
    const ZOE: [u8; 64] = [31, 221, 168, 51, 136, 7, 199, 49, 177, 18, 16, 89, 39, 128, 236, 95,
        96, 81, 127, 169, 25, 181, 74, 13, 45, 229, 122, 159, 147, 201, 156, 239,
        160, 224, 59, 77, 174, 42, 245, 176, 200, 235, 187, 60, 131, 83, 153, 97,
        23, 43, 4, 126, 186, 119, 214, 38, 225, 105, 20, 99, 85, 33, 12, 125];
    let obj: Value = serde_json::from_slice(storage_bytes).ok()?;
    let blob_b64 = obj.as_object()?.iter()
        .find(|(k, _)| k.starts_with("iCubeAuthInfo://icube.cloudide"))?
        .1.as_str()?;
    let blob = crate::secrets::b64_decode(blob_b64).ok()?;
    if blob.len() < 6 + 32 + 16 || blob[..6] != [116, 99, 5, 16, 0, 0] {
        return None;
    }
    let r = &blob[6..38];
    let ct = &blob[38..];
    if ct.len() % 16 != 0 {
        return None;
    }
    // 密钥派生：o=SHA512(r); c=SHA512(o+A); key=(c+A)[..16]; iv=(c+A)[16..32]
    let a: Vec<u8> = QOE.iter().zip(ZOE.iter()).map(|(x, y)| x ^ y).collect();
    let o = crate::secrets::sha512(r).ok()?;
    let mut oa = o.clone();
    oa.extend_from_slice(&a);
    let c = crate::secrets::sha512(&oa).ok()?;
    let mut ca = c.clone();
    ca.extend_from_slice(&a);
    let pt = crate::secrets::aes128_cbc_decrypt(&ca[..16], &ca[16..32], ct).ok()?;
    // PKCS7 去垫 + 64B SHA-512 校验头
    let pad = *pt.last()? as usize;
    if pad == 0 || pad > 16 || pt.len() < 64 + pad {
        return None;
    }
    let plain = &pt[64..pt.len() - pad];
    let info: Value = serde_json::from_slice(plain).ok()?;
    let uid = info["userId"].as_str()?.trim().to_string();
    if uid.is_empty() {
        return None;
    }
    let acct = &info["account"];
    let name = acct["username"].as_str().or_else(|| acct["name"].as_str()).unwrap_or("");
    let email = acct["email"].as_str().unwrap_or("");
    let display = if !name.is_empty() && !email.is_empty() {
        format!("{name}〈{email}〉")
    } else if !name.is_empty() {
        name.to_string()
    } else {
        email.to_string()
    };
    Some((display, uid))
}

/// 多开独立档案：这张卡若分配过独立窗口（`--user-data-dir` 指到
/// `independent-windows/<app>/card-<id>`），它自己的实时登录态就在那份档案里，
/// 默认档案此刻登的可能是别的号。读这份才读得到这个号自己的余额。
/// 只认本产品自己的独立档案根：卡上字段被改到别处时不跟着读，仍走默认回落，
/// 写不写得进这张卡由 userId 绑定守卫把关。
fn independent_profile_dir_at(root: &Path, app_id: &str, meta: &Value) -> Option<String> {
    let id = meta["independent_profile_id"].as_str()?.trim();
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let dir = root.join(app_id).join(format!("card-{id}"));
    dir.is_dir().then(|| dir.to_string_lossy().into_owned())
}

fn independent_profile_dir(app_id: &str, meta: &Value) -> Option<String> {
    independent_profile_dir_at(&crate::procs::profile_windows::root(), app_id, meta)
}

/// Trae 服务端回 401（body 里 code=4014）= 这份登录态已被作废，不是网络问题。
/// 实测（2026-12-12）：同一个号在别处登录、或客户端刷新过令牌之后，旧 access token
/// 立刻失效，而它 JWT 里的 exp 还显示有效——所以只能看服务端回包，不能拿本地过期时间判断。
fn trae_auth_revoked(err: &str) -> bool {
    err.contains("401")
}

/// 把 Trae 那串 `HTTP 401 {"code":4014,...}` 说成人话；其余错误压成一行带出去。
fn trae_err_text(err: &str) -> String {
    if trae_auth_revoked(err) {
        "登录态已被 Trae 服务端作废（HTTP 401 / code 4014）——同一个号在别处登录、\
         或客户端刷新过令牌，旧的那份就失效了"
            .to_string()
    } else {
        short_err(err)
    }
}

/// Trae CN 按卡读额度（12-02 用户要求："不管本机登录哪个账号，想什么时候刷新哪个
/// 账号就什么时候刷新"）。读数来源按优先级：
///   ① 这张卡的独立多开档案（实时登录态就在那份 userData 里）；
///   ② 这张卡存过的登录态快照（保管箱 authpack，铺成临时目录读）；
///   ③ 本机默认档案——但只有它此刻登的**正是这张卡的号**才读，顺手把登录态收进卡。
/// **① 读不通不中断**（2026-12-12 修）：多开窗口那份 storage.json 是登录当时的快照，
/// 同一个号在别处一登录/刷新，这份令牌就被服务端顶掉、永远停在旧值——实测「古零」卡
/// 拿着 12-02 的令牌报 HTTP 401/4014，而默认档案里同账号 12-11 的新令牌一读就通。
/// 所以任一条路失败只记原因、继续试下一条，别让一份过期快照把整张卡锁死。
/// 每条路读回来的 userId 都必须等于卡上绑的号，不等就报错不写——绝不把别人的数记上来。
fn trae_fetch_for_card(app_id: &str, meta: &Value) -> Result<Quota, String> {
    let name = meta["name"].as_str().unwrap_or("");
    let expected = meta["quota_user_id"].as_str().unwrap_or("").trim();
    let storage_rel = std::path::Path::new("User").join("globalStorage").join("storage.json");
    // 每条路失败的原因按顺序攒着：三条都不通时一次说清，别只报最后一条
    let mut why: Vec<String> = Vec::new();

    // ① 独立多开档案
    if let Some(dir) = independent_profile_dir(app_id, meta) {
        let storage = std::path::Path::new(&dir).join(&storage_rel);
        if storage.is_file() {
            match fetch("trae-cn", Some(&dir)) {
                Ok(q) if q.user_id == expected => {
                    // 独立窗口登的就是这个号：把**这份档案里**的登录态收进卡（不是默认档案那份——
                    // 默认档案此刻可能登着别的号）。之后窗口关了也读得到这个号自己的数。
                    if let Ok(bytes) = std::fs::read(&storage) {
                        let _ = crate::authpack::capture_from_bytes(
                            app_id,
                            name,
                            &q.account,
                            &q.user_id,
                            "User/globalStorage/storage.json",
                            &bytes,
                        );
                    }
                    return Ok(q);
                }
                // 独立窗口里登的是别人：这是"窗口串号"，不是令牌问题，照旧当场拦下
                Ok(q) => return Err(format!(
                    "「{name}」的独立窗口里现在登的是「{}」，不是这张卡绑的号。\n\
                     在那个窗口里退出登录、登回「{}」，再刷新。这次没写进卡片。",
                    q.account, meta["quota_account"].as_str().unwrap_or(name))),
                Err(e) => why.push(format!("独立窗口档案：{}", trae_err_text(&e))),
            }
        }
    }

    // ② 卡存的登录态快照（保管箱）
    if crate::authpack::stored(app_id, name).is_some() {
        let dir = crate::authpack::materialize(app_id, name)?;
        let result = fetch("trae-cn", Some(&dir.to_string_lossy()));
        crate::authpack::drop_profile(&dir);
        match result {
            Ok(q) if q.user_id == expected => return Ok(q),
            Ok(q) => why.push(format!(
                "保管箱里的登录态解出来是「{}」，不是这张卡绑的号", q.account)),
            Err(e) => why.push(format!("保管箱里的登录态：{}", trae_err_text(&e))),
        }
    }

    // ③ 默认档案：只认"此刻登的就是这张卡的号"
    if let Some(def) = crate::registry::profile_dir(app_id) {
        let storage = def.join(&storage_rel);
        if storage.is_file() {
            if let Ok(bytes) = std::fs::read(&storage) {
                match trae_login_identity(&bytes) {
                    Some((_, uid)) if uid == expected => {
                        match fetch("trae-cn", Some(&def.to_string_lossy())) {
                            Ok(q) if q.user_id == expected => {
                                // 这份是新鲜令牌：收进卡，下次 ① ② 就有能用的那份了
                                crate::authpack::capture_current(app_id, &q.account, &q.user_id);
                                return Ok(q);
                            }
                            Ok(q) => why.push(format!(
                                "本机默认档案读回来的是「{}」，不是这张卡绑的号", q.account)),
                            Err(e) => why.push(format!("本机默认档案：{}", trae_err_text(&e))),
                        }
                    }
                    Some((who, _)) => why.push(format!(
                        "本机默认档案此刻登的是「{who}」，不是这张卡绑的号")),
                    None => why.push("本机默认档案的登录态解不开".to_string()),
                }
            }
        }
    }

    if why.is_empty() {
        return Err(format!(
            "「{name}」还没有可读的登录态：没分配独立窗口，保管箱里也没存过这个号的登录文件。\n\
             在 Trae 客户端登它一次，驾驶舱会自动把登录态收下来。"));
    }
    Err(format!(
        "「{name}」的三条读取路径都不通：\n· {}\n\n\
         怎么办：在 Trae 客户端里用「{name}」登录一次（同一个号在别处登录会把旧的顶掉），再点刷新。",
        why.join("\n· ")))
}

/// WorkBuddy credentials live outside the shared profile. Always read the named
/// card's saved envelope, and verify the response before exposing any balances.
pub fn fetch_for_instance(store: &str, app_id: &str, meta: &Value) -> Result<Quota, String> {
    if store == "trae-cn" && meta["quota_user_id"].as_str().unwrap_or("").trim().is_empty() {
        let name = meta["name"].as_str().unwrap_or("");
        return Err(format!("「{name}」尚未确认账号身份。请在添加账号时核对客户端读出的身份，再保存已确认的账号。"));
    }
    if store == "trae-cn" {
        return trae_fetch_for_card(app_id, meta);
    }
    // 官方登录（浏览器）建的卡（2026-12-17）：玻尔 / 小浣熊 / 妙手 / AStudio / WorkBuddy 系。
    // 登录态存成这张卡自己的登录包（保管箱里那份登录文件）。刷新额度**先读这张卡自己的包**——
    // 客户端此刻登的是别的号也读得到这个号的数；包里没有才退回账号目录那份。
    if matches!(store, "bohrium" | "raccoon" | "catpaw" | "astudio") {
        let name = meta["name"].as_str().unwrap_or("");
        let expected = meta["quota_user_id"].as_str().unwrap_or("").trim().to_string();
        if crate::authpack::stored(app_id, name).is_some() {
            let dir = crate::authpack::materialize(app_id, name)?;
            let result = fetch(store, Some(&dir.to_string_lossy()));
            crate::authpack::drop_profile(&dir);
            match result {
                Ok(q) if expected.is_empty() || q.user_id == expected => return Ok(q),
                Ok(q) => return Err(format!(
                    "「{name}」存的登录包是「{}」的，不是这张卡绑的号，未写入额度",
                    q.account)),
                Err(e) => return Err(format!("读这张卡的登录包失败：{e}")),
            }
        }
        return fetch_for_account(store, meta["data_dir"].as_str().unwrap_or(""));
    }
    if !matches!(store, "workbuddy" | "workbuddy-intl") {
        return fetch_for_account(store, meta["data_dir"].as_str().unwrap_or(""));
    }
    let name = meta["name"].as_str().unwrap_or("");
    let expected = meta["quota_user_id"].as_str().unwrap_or("");
    if let Some((account, uid)) = crate::authpack::live_identity(app_id) {
        if uid == expected { crate::authpack::capture_current(app_id,
            if account.is_empty() { meta["quota_account"].as_str().unwrap_or(name) } else { &account }, &uid); }
    }
    let dir = crate::authpack::materialize(app_id, name)?;
    let leaf = if store == "workbuddy-intl" { "workbuddy-desktop-ai.info" } else { "workbuddy-desktop.info" };
    let file = dir.join(leaf);
    let result = if file.is_file() { fetch(store, Some(&file.to_string_lossy())) }
        else { Err("账号登录包缺少凭据文件，未回退到其他账号".into()) };
    crate::authpack::drop_profile(&dir);
    let q = result?;
    if expected.is_empty() || q.user_id != expected {
        return Err("登录包返回的身份与账号卡片不一致，未写入额度".into());
    }
    Ok(q)
}

/// 跑 `agenthub quota --json <store>` 并把结果结构化。
/// profile = 该账号自己的档案目录（按账号分别读的关键），None 则读产品当前默认档案。
pub fn fetch(store: &str, profile: Option<&str>) -> Result<Quota, String> {
    let zcode_root = profile.map(std::path::PathBuf::from).unwrap_or_else(crate::zcode::native_root);
    let zcode_bytes = if store == crate::zcode::APP { Some(std::fs::read(zcode_root.join("v2/credentials.json")).map_err(|_|"无法读取 ZCode 登录文件")?) } else { None };
    let zcode_identity = if store == crate::zcode::APP {
        Some(crate::zcode::identity_at(&zcode_root)?)
    } else { None };
    // profile 给了就读那个账号自己的档案目录——单实例产品靠 junction 换号，
    // 每个账号的数据就在它自己的 data_dir 里，这样才能一账号一读数。
    let mut c = crate::agenthub::command(&["quota", "--json", store])?;
    if let Some(dir) = profile {
        if !dir.is_empty() {
            c.arg("--profile").arg(dir);
        }
    }
    let out = c
        .output()
        .map_err(|e| format!(
            "无法启动内置额度后端：{e}"
        ))?;
    if !out.status.success() {
        let s = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "额度后端失败：{}",
            s.trim().chars().take(180).collect::<String>()
        ));
    }
    let parsed: Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| agenthub_output_error(&out.stdout, &out.stderr))?;
    let d = parsed.get(0).ok_or_else(|| "agenthub 没返回任何条目".to_string())?;
    if let Some(before) = zcode_bytes {
        if std::fs::read(zcode_root.join("v2/credentials.json")).ok().as_deref() != Some(before.as_slice()) {
            return Err("ZCode 登录在读取期间变化，请重新读取额度".into());
        }
    }
    if let Some(e) = d.get("error").and_then(|v| v.as_str()) {
        return Err(format!("读不到余额：{e}"));
    }
    let expires = d["expires"].as_str().unwrap_or("").to_string();
    let unit = "credits";
    let buckets = d["buckets"].as_array().cloned().unwrap_or_default();
    let portions = buckets
        .iter()
        .map(|b| {
            // 逐笔到期日：资源包各自带 expires，没有才退回顶层的汇总日期
            let b_exp = b["expires"].as_str().unwrap_or("").to_string();
            json!({
                "label": b["pool"].as_str().unwrap_or("积分"),
                "left": num(&b["remaining"]),
                "total": num(&b["total"]),
                "used": num(&b["used"]),
                // 厂商没给「已用」时（used_known=false）不许拿 total−remaining 反推：
                // 小浣熊的 total 就是当前余额（官网那一栏显示的也是它），相减是假账。
                "used_known": b.get("used_known").and_then(|v| v.as_bool()),
                // 厂商给的「历次发放累加」：与「当前余额」分开存，界面能区分口径
                "granted_total": b.get("granted_total").and_then(num),
                "expires_on": if b_exp.is_empty() { expires.clone() } else { b_exp },
                "category": b["category"].as_str().unwrap_or(""),
                "unit": b["unit"].as_str().unwrap_or(unit),
                // 厂商给的理由/口径原样带上去：界面靠它说明"这一档只能花在什么上"
                "note": b["note"].as_str().unwrap_or(""),
                "scope": b["scope"].as_str().unwrap_or(""),
            })
        })
        .collect();
    // 大组 + 逐笔明细：agenthub 已经算好合计与"有效期内/已过期"的笔数，这里原样透传。
    // 老版本 agenthub 没这个键时留空，界面退回按 buckets 画（不许自己编一组）。
    let groups = d["groups"].as_array().cloned().unwrap_or_default();
    Ok(Quota {
        user_id: zcode_identity.as_ref().and_then(|v|v["user_id"].as_str()).or_else(||d["userId"].as_str()).unwrap_or("").to_string(),
        account: zcode_identity.as_ref().and_then(|v|v["account"].as_str()).or_else(||d["account"].as_str()).unwrap_or("").to_string(),
        user_type: d["userType"].as_str().unwrap_or("").to_string(),
        left: num(&d["left"]),
        total: num(&d["total"]),
        exceeded: d["exceeded"].as_bool().unwrap_or(false),
        expires_on: expires,
        portions,
        groups,
        plan_name: d["plan"].as_str().unwrap_or("").to_string(),
        // 单位取第一笔实际给的：逐桶单位不一致的产品目前没见到，取第一笔即够用。
        // 一桶都没有但厂商给了累计值时（豆包），单位跟着累计值那一段走，别退回 credits。
        unit: buckets
            .first()
            .and_then(|b| b["unit"].as_str())
            .or_else(|| d["doubao"]["total_unit"].as_str())
            .unwrap_or("credits")
            .to_string(),
        kind: d["kind"].as_str().unwrap_or("full").to_string(),
        used: num(&d["used_credits"]).unwrap_or(0.0),
        sessions: d["sessions"].as_i64().unwrap_or(0),
        last_active: d["last_active"].as_str().unwrap_or("").to_string(),
        source: d["source"].as_str().unwrap_or("server").to_string(),
        live_error: d["liveError"].as_str().unwrap_or("").to_string(),
        auth_from: d["authFrom"].as_str().unwrap_or("").to_string(),
        // 只给累计口径的产品（豆包签到活动）：数字在这儿，余额在 left/total 里仍然是 None
        granted_total: num(&d["doubao"]["total_granted"]),
        // 按天序列与它的"为什么没有"合并成一个值：界面只认一种形状，
        // 有 days 就画图、只有 error 就把那句话原样显示出来，不许自己编一组数。
        trend: match d.get("trend") {
            Some(t) if !t.is_null() => t.clone(),
            _ => match d["trendError"].as_str() {
                Some(e) if !e.is_empty() => json!({ "error": e }),
                _ => Value::Null,
            },
        },
    })
}

/// 把读回来的明细写进档案（含"明细不许被粗读数盖回去"那道守卫）用的公共小工具
fn arr(m: &Value, k: &str) -> Vec<Value> {
    m.get(k).and_then(|v| v.as_array()).cloned().unwrap_or_default()
}

/// 厂商"这一笔没给到期日"的三态写法（与 agenthub、界面 `EXP_NONE` 同一套）：
/// `未给出` = 接口根本没给，`无限期` = 9999 年哨兵，两者都不算"真日期"。
fn is_real_date(s: &str) -> bool {
    !s.is_empty() && s != "未给出" && s != "无限期" && s != "—"
}

/// 一份明细"细"到什么程度：(逐笔条数, 其中真给了到期日的条数)。
///
/// 判据必须放在细度这一层，不能放在"哪个产品/哪个来源"那一层：同一条本机接口
/// 对 WorkBuddy 能摊出 65 笔逐包，对 Qoder 只有「主额度 + 附加包」两个汇总数。
/// 让粗的那份盖掉细的那份，界面就会出现"21 个资源包蜷成一行、到期时间未给出"，
/// 而官网那份逐包读数错过就再也补不回来（本机接口根本不含这些字段）。
pub fn detail_rank(groups: &[Value], portions: &[Value]) -> (usize, usize) {
    let mut n = 0usize;
    let mut dated = 0usize;
    if !groups.is_empty() {
        for g in groups {
            let its = arr(g, "items");
            if its.is_empty() {
                n += 1;
                if is_real_date(g["expires"].as_str().unwrap_or("")) {
                    dated += 1;
                }
                continue;
            }
            for it in &its {
                n += 1;
                if is_real_date(it["expires_on"].as_str().unwrap_or("")) {
                    dated += 1;
                }
            }
        }
    } else {
        for p in portions {
            n += 1;
            if is_real_date(p["expires_on"].as_str().unwrap_or("")) {
                dated += 1;
            }
        }
    }
    (n, dated)
}

/// 这份读数是不是"逐笔、而且每一笔都带真到期日"的细读数。
/// 条数不能拿来比大小：资源包过期后会从列表里消失，正常刷新条数就是会变少。
fn dated_item_rank(groups: &[Value]) -> (usize, usize) {
    let (mut n, mut dated) = (0usize, 0usize);
    for g in groups {
        for it in arr(g, "items") {
            n += 1;
            if is_real_date(it["expires_on"].as_str().unwrap_or("")) {
                dated += 1;
            }
        }
    }
    (n, dated)
}

/// 档案里现在存着的那份明细有多细
pub fn stored_rank(m: &Value) -> (usize, usize) {
    detail_rank(&arr(m, "quota_groups"), &arr(m, "credits"))
}

/// 这次读到的比档案里存的**更粗**吗？更粗就不覆盖（"明细只许越读越细"）。
///
/// 判据不能只认逐笔条数：资源包过期后会从列表里消失，正常一轮刷新条数就会变少。
/// 两条"细读数"的正向判据：
///   1. 每一笔都带真到期日（对 WorkBuddy / Qoder 官网读数成立）；
///   2. **这次读到了逐笔明细本身**——厂商不给日期的产品（小浣熊「活动奖励」8 笔
///      `expire_at` 全空）永远凑不齐第 1 条，只靠它就会把每次刷新都当成粗读数，
///      明细永久冻在第一次跨天的时刻（2026-11-13 用户报的"刷了好多次时间还停在昨天"）。
///
/// 但仍留一道闸：条数骤减到不足原来一半时按粗读数处理，防止"2 笔汇总"
/// 把"21 笔逐包"盖掉——那正是这道守卫当初要防的场景。
fn is_coarser_reading(stored: (usize, usize), groups: &[Value], portions: &[Value]) -> bool {
    let incoming = detail_rank(groups, portions);
    if stored <= incoming {
        return false;               // 不比档案粗，直接放行
    }
    let (in_n, in_dated) = dated_item_rank(groups);
    if in_n == 0 {
        return true;                // 连逐笔都没有：确实是粗读数（如 Qoder 本机的两个汇总数）
    }
    // 闸门先判：条数骤减到不足原来一半时一律按粗读数处理，
    // 哪怕这次每一笔都带日期（2 笔都带日期同样会把 21 笔逐包盖掉）。
    let shrunk_a_lot = stored.0 >= 4 && in_n * 2 < stored.0;
    if shrunk_a_lot {
        return true;
    }
    let all_dated = in_dated == in_n;
    let has_items = groups.iter().any(|g| {
        g.get("items")
            .and_then(|v| v.as_array())
            .map(|a| !a.is_empty())
            .unwrap_or(false)
    });
    !(all_dated || has_items)
}

/// 更细的那份留在档案里，同时把"汇总数比明细新"这件事标出来，交给界面如实说。
fn mark_detail_fresh(obj: &mut serde_json::Map<String, Value>, source: &str) {
    obj.insert("quota_detail_source".into(), json!(source));
    obj.insert("quota_detail_stale".into(), json!(false));
    obj.insert(
        "quota_detail_at".into(),
        json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)),
    );
}

/// 把读到的数写进实例档案；第一次读时把 userId 绑到这个账号上，之后每次校验。
pub fn apply(meta: &Value, q: &Quota) -> Value {
    let rc = q.groups.first().filter(|g| g["rc_rev"].is_u64());
    let same = meta["quota_user_id"].as_str() == Some(q.user_id.as_str());
    if let Some(g) = rc {
        if same && meta["raccoon_rev"].as_u64().unwrap_or(0) > g["rc_rev"].as_u64().unwrap_or(0) {
            return meta.clone();
        }
    }
    // 先把档案里已有的逐笔明细回填进台账：厂商一收起某一笔（ZCode 套餐结束、
    // Qoder 到期下架）就再也读不回来，档案里那份是唯一还能抢救的历史。
    // 幂等，所以每轮都调也不会重复记。
    //
    // 键用 agenthub 的 **store 名**，不是驾驶舱的 app id：读台账的地方
    // （`saved_grant`、签到页「累计获得」）都是按 store 名查的。用 app id 写，
    // 写出来的就是一份没人读的死账——Trae 的 app id 是 traework-cn、store 名是
    // trae-cn，同一笔包在文件里存了两套、占掉台账 29%（2026-12-13 清掉）。
    let app_id = meta.get("app").and_then(|v| v.as_str()).unwrap_or("");
    let store = store_for(app_id).unwrap_or(app_id);
    if store != "raccoon" && rc.is_none() {
        crate::quota_ledger::backfill(
            store,
            meta.get("quota_account").and_then(|v| v.as_str()).unwrap_or(""),
            &meta.get("quota_groups").cloned().unwrap_or(Value::Null),
        );
    }
    let mut m = meta.clone();
    let obj = match m.as_object_mut() {
        Some(o) => o,
        None => return m,
    };
    // 只能读"已用"的产品：别去碰用户手填的剩余额度与到期日，只记累计消耗。
    // 数是从这个账号自己的档案目录里读的（agenthub 会按 --profile 定位 workbuddy.db），
    // 但它不带 userId，所以没得绑定。
    if q.is_usage_only() {
        obj.insert("quota_used_local".into(), json!(q.used));
        obj.insert("quota_sessions".into(), json!(q.sessions));
        obj.insert("quota_last_active".into(), json!(q.last_active));
        obj.insert("quota_local".into(), json!(true));
        if !q.trend.is_null() {
            obj.insert("quota_trend".into(), q.trend.clone());
        }
        obj.insert(
            "quota_fetched_at".into(),
            json!(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0)),
        );
        return m;
    }
    obj.insert("credits_left".into(), json!(q.left));
    obj.insert("credits_total".into(), json!(q.total));
    // 明细只许越读越细。这一次读数比档案里存的粗就不动它——典型场景：Qoder 本机那条接口
    // 只有「主额度 + 附加包」两个汇总数，而档案里躺着官网读回来的 21 笔逐包各带到期日。
    // 后台每半小时一轮自动取数，没有这道守卫的话，读一次官网存进去的明细下一轮就没了
    // （她看到的"积分明细又全都蜷到一团了"就是这么来的）。
    // "粗"的判据只认逐笔条数**不够**：资源包过期后会从列表里消失，正常一轮刷新条数就会变少。
    // 新读数自己把每一笔的到期日都给全了，就说明它也是逐笔读数，条数少只代表包少了
    // （WorkBuddy 实测 10-18 的 69 笔把之后每轮 65~66 笔全挡在门外，临期提醒一直冻着）。
    //
    // 但"每笔都有到期日"这个判据对**厂商不给日期**的产品永远不成立：小浣熊的「活动奖励」
    // 8 笔 `expire_at` 全是空的，于是每次刷新都被当成粗读数、明细永久冻在第一次跨天的时刻
    // （2026-11-13 用户报的"刷了好多次，积分时间还停在昨天、也没写今天到期多少"）。
    // 补一条：**这次读到了逐笔明细本身就说明是细读数**——条数少是过期导致的，不是读数变粗。
    // 但要留一道闸：条数骤减到不足原来一半时仍按粗读数处理，
    // 防止"2 笔汇总"把"21 笔逐包"盖掉（那正是这道守卫当初要防的场景）。
    // 这次只读到余额、逐笔明细没读成（agenthub 用这句话写 live_error，如小浣熊的流水接口
    // 被厂商 403 拦了）：明细这块一律保留上一份，不许拿「一条可用积分汇总」盖掉
    // 上次的逐笔包（2026-12-25 她报「原来的额度包也不显示了 —— 要有保持的效果」）。
    // 汇总数（credits_left / total）照常更新上面已经写过的那些字段。
    let detail_failed = q.live_error.contains("明细没读成");
    let keep_detail = if rc.is_some() {
        same && q.is_partial() && !arr(meta, "quota_groups").is_empty()
    } else {
        detail_failed || is_coarser_reading(stored_rank(meta), &q.groups, &q.portions)
    };
    if let Some(g) = rc {
        // 分档汇总始终来自本轮。数据有缺口时保留原逐笔，候选分配只在对账页显示。
        let mut groups = q.groups.clone();
        if keep_detail {
            let old = arr(meta, "quota_groups");
            for g in &mut groups {
                g["items"] = old.iter().find(|o| o["name"] == g["name"])
                    .map(|o| o["items"].clone()).unwrap_or_else(|| json!([]));
            }
            for mut missing in old {
                if !groups.iter().any(|g| g["name"] == missing["name"]) {
                    missing["left"] = json!(0);
                    missing["official_pool"] = json!(true);
                    groups.push(missing);
                }
            }
        } else {
            obj.insert("quota_detail_source".into(), json!("raccoon-book"));
            obj.insert("quota_detail_at".into(), g["rc_at"].clone());
        }
        obj.insert("expires_on".into(), json!(""));
        obj.insert("quota_detail_stale".into(), json!(q.is_partial()));
        obj.insert("raccoon_rev".into(), g["rc_rev"].clone());
        obj.insert("quota_groups".into(), json!(groups));
        obj.insert("credits".into(), json!(q.portions));
    } else if keep_detail {
        obj.insert("quota_detail_stale".into(), json!(true));
        // 逐笔明细保留旧的那份，但**各档余额**照这次 balance 的汇总刷新（按同名组）：
        // 2026-12-25 二次——bills 流水接口停用后，逐笔只能沿用旧读数；可“额度”仍要能读出来、
        // 显示出来：每日积分 / 活动奖励…的当前余额，每次手动刷新都跟官方 balance 一致，
        // 逐笔 items 原样不动（界面会标「逐笔明细停于 …」）。
        // 只在「明细没读成」时做：别的产品被 coarser 守卫挡回时 groups 是粗汇总，不能拿来盖。
        if detail_failed {
            if let Some(old) = obj.get_mut("quota_groups").and_then(|v| v.as_array_mut()) {
                // 订单档（「新到账（订单）」）的 items 按 `belongs_to` 并进它该在的厂商档，
                // **绝不能整档塞进档案**：它 total/left 记 0，只是"新到账的包"的清单，
                // 整档留下会让界面多一档「剩 0」并把余额算歪（2026-12-26 老师截图里的 2,683）。
                let order_items: Vec<Value> = q
                    .groups
                    .iter()
                    .filter(|g| g["name"].as_str() == Some("新到账（订单）"))
                    .filter_map(|g| g["items"].as_array().cloned())
                    .flatten()
                    .collect();
                for og in old.iter_mut() {
                    let Some(name) = og["name"].as_str().map(str::to_string) else { continue };
                    let Some(ng) = q.groups.iter().find(|g| g["name"].as_str() == Some(&name)) else {
                        continue;
                    };
                    if let Some(l) = ng["left"].as_f64() {
                        og["left"] = json!(l);
                    }
                    // 这一档该补的订单条目：属于它的 + 厂商档位里自带的 items（正常为空）。
                    let mut incoming = ng["items"].as_array().cloned().unwrap_or_default();
                    for oi in &order_items {
                        if oi["belongs_to"].as_str() == Some(name.as_str()) {
                            incoming.push(oi.clone());
                        }
                    }
                    if incoming.is_empty() {
                        continue;
                    }
                    // 按 pid 去重：已有同 pid 的不重复补，也不覆盖它原来的 used/left。
                    let have: Vec<String> = og["items"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|i| i["pid"].as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let fresh: Vec<Value> = incoming
                        .into_iter()
                        .filter(|i| {
                            i["pid"]
                                .as_str()
                                .is_some_and(|p| !p.is_empty() && !have.iter().any(|h| h == p))
                        })
                        .collect();
                    if fresh.is_empty() {
                        continue;
                    }
                    if let Some(arr) = og["items"].as_array_mut() {
                        arr.extend(fresh);
                    } else {
                        og["items"] = json!(fresh);
                    }
                }
                // 订单属于档案里**没有**的档（如「充值积分」，余额 0 的档 agenthub 已不报）：
                // 那笔不能悄悄丢掉——按 belongs_to 新建一档，余额照 balance（没这一档就是 0），
                // items 带上这一笔。绝不新建「新到账（订单）」那种总账档。
                for oi in &order_items {
                    let Some(target) = oi["belongs_to"].as_str() else { continue };
                    if old.iter().any(|g| g["name"].as_str() == Some(target)) {
                        continue;
                    }
                    let left = q
                        .groups
                        .iter()
                        .find(|g| g["name"].as_str() == Some(target))
                        .and_then(|g| g["left"].as_f64())
                        .unwrap_or(0.0);
                    old.push(json!({
                        "name": target, "unit": oi["unit"].clone(),
                        "left": left, "total": left, "used": 0.0, "used_known": false,
                        "items": vec![oi.clone()],
                    }));
                }
                // 清掉 agenthub 给「余额 0 且没有 items」的档自动补的假条目：整档只有一条
                // 无 pid、total/left/used 全 0、label 就等于档名的占位行（2026-12-26 截图里
                // 「充值积分 0」「月度积分 0」）。带 pid 的真实条目一律不动。
                old.retain(|g| {
                    let items = g["items"].as_array().cloned().unwrap_or_default();
                    if items.is_empty() {
                        return true;
                    }
                    let gname = g["name"].as_str().unwrap_or("");
                    !items.iter().all(|it| {
                        it["pid"].as_str().unwrap_or("").trim().is_empty()
                            && it["label"].as_str().unwrap_or("") == gname
                            && ["total", "left", "used"].iter().all(|k| {
                                it[*k].as_f64().map(|v| v == 0.0).unwrap_or(true)
                            })
                    })
                });
            }
        }
    } else {
        obj.insert("credits".into(), json!(q.portions));
        // 大组与逐笔明细整包存下来：界面那层「积分明细 → 查看明细」直接画它，
        // 不再要求用户自己一笔笔登记（她原话：那么多资源包我自己填填到什么时候去）
        obj.insert("quota_groups".into(), json!(q.groups));
        mark_detail_fresh(obj, &q.source);
    }
    if !keep_detail || !q.plan_name.is_empty() {
        obj.insert("quota_plan_name".into(), json!(q.plan_name));
    }
    obj.insert("quota_user_id".into(), json!(q.user_id));
    obj.insert("quota_account".into(), json!(q.account));
    obj.insert("quota_plan".into(), json!(q.user_type));
    obj.insert("quota_local".into(), json!(true));
    // 数据来源如实记下：服务端实时，还是"客户端上次联网时的缓存"。
    // 令牌过期时 agenthub 读不到服务端，只剩旧缓存——不记下来，界面就会把 8 月的数当今天的。
    obj.insert("quota_source".into(), json!(q.source));
    obj.insert("quota_live_error".into(), json!(q.live_error));
    // "只给累计获得"的产品（豆包签到活动）：这个数要跟着档案存下来，
    // 否则卡片上永远是"额度读不到"——明明读到了，只是厂商不给剩余口径
    obj.insert("quota_granted_total".into(), json!(q.granted_total));
    if !q.auth_from.is_empty() {
        obj.insert("quota_auth_from".into(), json!(q.auth_from));
    }
    // 按天消耗序列：这一轮没读到就留着上一轮的（它是本机 sqlite 聚合，不联网，
    // 不会因为服务端掉线就没数），只有 agenthub 真给了新序列才覆盖。
    if !q.trend.is_null() {
        obj.insert("quota_trend".into(), q.trend.clone());
    }
    if !q.expires_on.is_empty() {
        obj.insert("expires_on".into(), json!(q.expires_on));
    }
    obj.insert(
        "quota_fetched_at".into(),
        json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)),
    );
    if let Some(g) = rc {
        obj.insert("quota_fetched_at".into(), g["rc_at"].clone());
    }
    m
}

/// 对账走独立的离线命令。账号 ID 来自已绑定卡片，前端不能指定目标账号。
pub fn raccoon_audit(meta: &Value, payload: &Value) -> Result<Value, String> {
    use std::io::Write;
    use std::process::Stdio;
    let uid = meta["quota_user_id"].as_str().unwrap_or("").trim();
    if uid.is_empty() { return Err("请先在这张卡刷新一次额度".into()); }
    let mut req = json!({"uid": uid});
    let save = payload.get("edits").is_some();
    if save {
        req["edits"] = payload["edits"].clone();
        req["rev"] = payload["rev"].clone();
        req["snapshot"] = payload["snapshot"].clone();
    }
    let mut child = crate::agenthub::command(&["raccoon-audit"])?
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|e| format!("无法打开积分台账：{e}"))?;
    let sent = child.stdin.take().unwrap().write_all(req.to_string().as_bytes());
    let out = child.wait_with_output().map_err(|e| format!("对账进程异常：{e}"))?;
    if sent.is_err() || !out.status.success() { return Err("对账进程失败，请重新读取台账".into()); }
    let mut result: Value = serde_json::from_slice(&out.stdout).map_err(|_| "对账数据格式异常".to_string())?;
    if result["ok"] == true && save {
        let m = reconciled_raccoon(meta, &result)?;
        crate::registry::save_instance_checked("raccoon", &m)
            .map_err(|e| format!("台账已保存，卡片同步失败，请重新打开对账同步：{e}"))?;
    }
    if let Some(obj) = result.as_object_mut() { obj.remove("groups"); }
    Ok(result)
}

fn reconciled_raccoon(meta: &Value, result: &Value) -> Result<Value, String> {
    let groups = result["groups"].as_array().ok_or("缺少分档")?;
    let left: f64 = groups.iter().filter_map(|g| g["left"].as_f64()).sum();
    let at = result["observed"].as_f64().ok_or("缺少快照时间")?;
    let mut m = meta.clone();
    m["quota_groups"] = result["groups"].clone();
    m["credits_left"] = json!(left);
    m["credits_total"] = json!(left);
    m["quota_source"] = json!("server");
    m["quota_live_error"] = json!("");
    m["quota_fetched_at"] = json!(at);
    m["quota_detail_at"] = json!(at);
    m["quota_detail_source"] = json!("raccoon-checked");
    m["quota_detail_stale"] = json!(false);
    m["raccoon_rev"] = result["rev"].clone();
    Ok(m)
}

#[cfg(test)]
mod tests {
    #[test]
    fn agenthub_empty_response_reports_exception_without_leaking_stderr() {
        let message = super::agenthub_output_error(
            b"",
            b"Traceback (most recent call last):\nNameError: name 'secret-token' is not defined\n",
        );
        assert!(message.contains("没有返回额度数据"));
        assert!(message.contains("NameError"));
        assert!(!message.contains("secret-token"));
        assert!(super::agenthub_output_error(b"bad", b"").contains("数据格式不正确"));
    }
    use super::*;

    /// 「余额读到了、只是明细/逐包不完整」（source="partial"）**不许**被当成旧缓存。
    /// 2026-11-26 实测：AStudio 的 balance 接口返回 849 完全正确，但逐包摊派与官方余额
    /// 对不上，agenthub 把「摊派对不上」写进了 live_error —— 卡片于是顶着
    /// 「⚠ 读不到服务端 · 下面是旧缓存」，而那个数其实是当场的实时值。
    /// 判据必须落在 source 上，不能只看 live_error 有没有字。
    #[test]
    fn partial_reading_is_not_stale() {
        let mut q = mk_quota("partial", "逐包剩余推算与官方余额没对上（GENERAL_POINTS）");
        q.left = Some(849.0);
        assert!(q.is_partial());
        assert!(!q.is_stale(), "余额是实时读到的，不许标成旧缓存");
        assert!(q.stale_hint().is_empty(), "不该弹「读不到服务端」那句");

        // 真·旧缓存：source 不是 server/partial，且带着失败原因 → 才算出 stale
        let stale = mk_quota("local-cache", "TOKEN_EXPIRE");
        assert!(!stale.is_partial());
        assert!(stale.is_stale());
        assert!(stale.token_expired());

        // 读成功且明细齐全：既不 partial 也不 stale
        let clean = mk_quota("server", "");
        assert!(!clean.is_partial() && !clean.is_stale());
    }

    /// 只认账号、没有额度数字的店（MiMo/Antigravity/Coze）必须被认出来：
    /// 不认出来的话，界面会把"剩 未给出 / 未给出"当成没读到，更糟的复古做法是填 0
    #[test]
    fn account_only_is_detected_without_any_numbers() {
        let q = Quota {
            user_id: "u".into(), account: "昵称".into(), user_type: "Google 账号".into(),
            left: None, total: None, expires_on: String::new(), exceeded: false,
            portions: vec![], groups: vec![], plan_name: String::new(), unit: String::new(),
            kind: "full".into(), used: 0.0, sessions: 0, last_active: String::new(),
            source: "local-cache".into(),
            live_error: "没有余额接口".into(), auth_from: String::new(), granted_total: None,
            trend: Value::Null,
        };
        assert!(q.is_account_only());
        // live_error 是"厂商没有接口"的解释，不是"服务端没读成"的警告——不算 stale
        assert!(!q.is_stale());
        // 有任何一个数字就不算 account_only
        let mut with_left = q.clone();
        with_left.left = Some(0.0);
        assert!(!with_left.is_account_only());
        // usage_only 走另一条道（累计已用），别混
        let mut usage = q.clone();
        usage.kind = "usage_only".into();
        usage.used = 12.0;
        assert!(!usage.is_account_only());
    }

    #[test]
    fn apply_writes_binding_and_portions() {        let meta = json!({ "name": "账号1", "app": "qoder-cn" });
        let q = Quota {
            user_id: "u-1".into(), account: "nick1".into(), user_type: "personal_professional".into(),
            left: Some(3100.0), total: Some(3200.0), expires_on: "2026-10-20".into(), exceeded: false,
            portions: vec![json!({ "label": "主额度", "left": 2000, "total": 2000 })],
            groups: vec![json!({"name": "套餐基础积分", "left": 2000.0, "total": 2000.0,
                                "items": [{"label": "主额度", "left": 2000.0, "total": 2000.0,
                                           "expires_on": "2026-10-20 23:59"}]})],
            plan_name: "体验版".into(), unit: "credits".into(),
            kind: "full".into(), used: 100.0, sessions: 3, last_active: "2026-10-07 18:00".into(),
            source: "server".into(), live_error: String::new(), auth_from: String::new(),
            granted_total: None,
            trend: Value::Null,
        };
        let m = apply(&meta, &q);
        assert_eq!(m["quota_user_id"], "u-1");
        assert_eq!(m["quota_account"], "nick1");
        assert_eq!(m["quota_plan"], "personal_professional");
        assert_eq!(m["credits_left"], 3100.0);
        assert_eq!(m["expires_on"], "2026-10-20");
        assert_eq!(m["quota_source"], "server");
        assert_eq!(m["quota_live_error"], "");
        assert_eq!(m["credits"].as_array().unwrap().len(), 1);
        // 分组与逐笔明细必须原样落盘，界面上那层「查看明细」就是读它
        assert_eq!(m["quota_groups"][0]["name"], "套餐基础积分");
        assert_eq!(m["quota_groups"][0]["items"][0]["expires_on"], "2026-10-20 23:59");
        assert_eq!(m["quota_plan_name"], "体验版");
        // 原有字段不能被抹掉
        assert_eq!(m["name"], "账号1");
    }

    /// 官网读回来的 21 笔逐包，绝不能被本机那两个汇总数盖掉——后台每半小时一轮自动取数，
    /// 没有这道守卫的话读一次官网存进去的明细下一轮就没了。
    /// 判据是"这份读数更粗"，不是"这是 Qoder"：WorkBuddy 本机读数本身就有 65 笔，照常覆盖。
    #[test]
    fn coarser_read_keeps_the_finer_detail() {
        let rich = json!({
            "quota_detail_source": "web", "quota_plan_name": "专业版", "credits": [],
            "quota_groups": [
              {"name": "平台奖励积分", "left": 2000.0, "total": 2100.0,
               "items": (0..21).map(|i| json!({ "label": "平台赠送", "left": 100.0, "total": 100.0,
                        "expires_on": format!("2026-11-{:02} 21:00", (i % 28) + 1) })).collect::<Vec<_>>()},
              {"name": "套餐基础积分", "left": 2000.0, "total": 2000.0, "items": [
                        {"label": "套餐额度", "left": 2000.0, "total": 2000.0,
                         "expires_on": "2026-10-20 19:28"}]}
            ]});
        // mk_quota 那份只有汇总数：groups / portions 都空
        let m = apply(&rich, &mk_quota("server", ""));
        assert_eq!(
            m["quota_groups"][0]["items"].as_array().unwrap().len(),
            21,
            "21 笔逐包必须还在"
        );
        assert_eq!(m["quota_detail_stale"], true, "明细比汇总数旧，得标出来给界面看");
        assert_eq!(m["quota_detail_source"], "web", "明细的来源不许被改写成 server");
        assert_eq!(m["quota_plan_name"], "专业版", "汇总读数没有套餐名，不许把已有的抹成空");
        // 汇总数照常跟最新那次读数走
        assert_eq!(m["credits_left"], 500.0);
        assert_eq!(m["quota_source"], "server");
    }

    /// 逐笔明细这次没读成（小浣熊的流水接口被厂商 403 拦了）：哪怕这份读数看着有 1 条
    /// 明细、上一份只有 1 笔，明细这块也得保留上一份，不许盖成「一条可用积分汇总」。
    /// 2026-12-25 实测：读不到明细后「活动奖励」整档没了、逐笔只剩一条汇总，
    /// 她报「原来的额度包也不显示了 —— 要有保持的效果」。
    #[test]
    fn detail_failed_reading_never_wipes_the_last_good_detail() {
        let stored = json!({
            "quota_detail_source": "server",
            "quota_groups": [
                {"name": "活动奖励", "left": 19500.0, "total": 19500.0, "items": [
                    {"label": "新人注册礼包", "left": 3000.0, "total": 3000.0,
                     "expires_on": "2027-11-05 16:04"}]}
            ]
        });
        let mut q = mk_quota("server", "积分余额读到了，逐笔发放明细没读成（到期日只能按汇总显示）");
        q.groups = vec![json!({"name": "积分", "left": 21310.0,
            "items": [{"label": "可用积分", "left": 21310.0, "total": 21310.0,
                       "expires_on": "未给出"}]})];
        let m = apply(&stored, &q);
        assert_eq!(m["quota_groups"][0]["name"], "活动奖励", "上一份逐笔明细要留着");
        assert_eq!(m["quota_groups"][0]["items"].as_array().unwrap().len(), 1);
        assert_eq!(m["quota_detail_stale"], true, "明细不是这次读到的，得标出来");
        assert_eq!(m["credits_left"], 500.0, "汇总数照常更新");
    }

    /// 明细没读成时：逐笔 items 保留，但**各档余额**按这次 balance 的汇总（同名组）刷新——
    /// 2026-12-25 二次：bills 停用后“额度”还得能读出来、显示出来（每日积分/活动奖励的当前余额）。
    #[test]
    fn detail_failed_reading_refreshes_each_group_balance_but_keeps_items() {
        let stored = json!({"quota_groups": [
            {"name": "每日积分", "left": 1802.0, "total": 2100.0, "items": [
                {"label": "每日积分发放", "left": 2.0, "total": 300.0, "expires_on": "2026-12-25 23:59"}]},
            {"name": "活动奖励", "left": 19500.0, "total": 19500.0, "items": [
                {"label": "新人注册礼包", "left": 3000.0, "total": 3000.0, "expires_on": "2027-11-05 16:04"}]}
        ]});
        let mut q = mk_quota("server", "积分余额读到了，逐笔发放明细没读成（到期日只能按汇总显示）");
        q.groups = vec![
            json!({"name": "每日积分", "left": 1810.0, "total": 1810.0}),
            json!({"name": "活动奖励", "left": 19500.0, "total": 19500.0}),
            json!({"name": "其他积分", "left": 8.0, "total": 8.0}),
        ];
        let m = apply(&stored, &q);
        assert_eq!(m["quota_groups"][0]["left"], 1810.0, "每日积分余额跟 balance");
        assert_eq!(m["quota_groups"][1]["left"], 19500.0);
        assert_eq!(m["quota_groups"][0]["items"].as_array().unwrap().len(), 1, "逐笔 items 不动");
        assert_eq!(m["quota_groups"][1]["items"][0]["label"], "新人注册礼包");
        assert_eq!(m["quota_detail_stale"], true);
    }

    /// 订单接口补「新到账的包」：按 pid 去重后并进**它该在的厂商档**（`belongs_to`），
    /// 不重复补、不覆盖已有的 used/left，**也绝不新增一个「订单」档**。
    /// 2026-12-26 回归：上一版把订单那笔 666 挂进「活动奖励」的 items，
    /// agenthub 的 finalize 见到档里有逐笔就按逐笔重算余额，把 balance 的 20,166 覆盖成 666
    /// → 界面「总剩余 2,683」（真实 2,017 + 20,166 = 22,183）。现在订单走独立档、total/left 记 0。
    #[test]
    fn order_items_are_merged_by_pid_without_duplicates() {
        let stored = json!({"quota_groups": [
            {"name": "活动奖励", "left": 19500.0, "items": [
                {"label": "新人注册礼包", "pid": "bill:1", "left": 3000.0, "total": 3000.0,
                 "expires_on": "2027-11-05 16:04"}]}
        ]});
        let mut q = mk_quota("server", "积分余额读到了，逐笔发放明细没读成（到期日只能按汇总显示）");
        q.groups = vec![
            json!({"name": "活动奖励", "left": 20166.0}),
            json!({"name": "新到账（订单）", "left": 0.0, "official_pool": true, "items": [
                {"label": "圣诞专属福利", "pid": "order:2026122521084995335", "left": 666.0,
                 "total": 666.0, "expires_on": "2027-12-25 23:59", "belongs_to": "活动奖励"},
            ]}),
        ];
        let m = apply(&stored, &q);
        let groups = m["quota_groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "不许新增「订单」档，只补进原有档");
        let items = groups[0]["items"].as_array().unwrap();
        assert_eq!(items.len(), 2, "新订单补进来、旧笔不重复");
        assert_eq!(items[0]["pid"], "bill:1", "已有的那笔原样保留");
        assert_eq!(items[1]["pid"], "order:2026122521084995335");
        assert_eq!(items[1]["left"], 666.0);
        assert_eq!(groups[0]["left"], 20166.0, "档位余额必须跟 balance，不许被逐笔重算盖掉");
        // 再来一轮同样读数：不能越补越多
        let m2 = apply(&m, &q);
        assert_eq!(m2["quota_groups"][0]["items"].as_array().unwrap().len(), 2, "幂等");
    }

    /// 订单属于档案里**没有**的档（如「充值积分」，余额 0 的档 agenthub 已不报）：
    /// 按 belongs_to 新建一档把这笔带上，但绝不新增「新到账（订单）」那种总账档。
    #[test]
    fn order_belonging_to_unknown_group_creates_only_that_group() {
        let stored = json!({"quota_groups": [
            {"name": "每日积分", "left": 1802.0, "items": [
                {"label": "每日积分发放", "pid": "bill:9", "left": 300.0, "total": 300.0}]}
        ]});
        let mut q = mk_quota("server", "积分余额读到了，逐笔发放明细没读成（到期日只能按汇总显示）");
        q.groups = vec![
            json!({"name": "每日积分", "left": 1802.0}),
            json!({"name": "新到账（订单）", "left": 0.0, "official_pool": true, "items": [
                {"label": "加油包", "pid": "order:777", "left": 1500.0, "total": 1500.0,
                 "unit": "积分", "expires_on": "2027-12-25 23:59", "belongs_to": "充值积分"},
            ]}),
        ];
        let m = apply(&stored, &q);
        let names: Vec<&str> = m["quota_groups"].as_array().unwrap()
            .iter().filter_map(|g| g["name"].as_str()).collect();
        assert_eq!(names, vec!["每日积分", "充值积分"], "只建它该在的那一档");
        assert_eq!(m["quota_groups"][0]["left"], 1802.0, "原有档余额不受影响");
        assert_eq!(m["quota_groups"][1]["items"][0]["pid"], "order:777", "这一笔不能丢");
        assert_eq!(m["quota_groups"][1]["left"], 0.0, "新档余额照 balance（没报这一档就是 0）");
    }

    /// 反过来：本机读数本身就有逐笔明细（WorkBuddy 那种）时必须照常写入，
    /// 守卫不能变成"第一次读到什么就永远冻住什么"
    #[test]
    fn finer_read_still_replaces_the_detail() {
        let stored = json!({"quota_groups": [
            {"name": "平台奖励积分", "items": [
                {"label": "附加包", "left": 1751.0, "total": 2400.0, "expires_on": "未给出"}]}
        ]});
        let mut q = mk_quota("server", "");
        q.groups = vec![json!({"name": "平台奖励积分", "items": [
            {"label": "赠送包 1", "left": 100.0, "total": 100.0, "expires_on": "2026-11-08 21:09"},
            {"label": "赠送包 2", "left": 51.0, "total": 100.0, "expires_on": "2026-10-24 21:13"}]})];
        let m = apply(&stored, &q);
        assert_eq!(
            m["quota_groups"][0]["items"].as_array().unwrap().len(),
            2,
            "更细的读数该写进去"
        );
        assert_eq!(m["quota_detail_stale"], false);
        assert_eq!(m["quota_detail_source"], "server");
    }

    /// 逐包剩余是推算出来的产品（AStudio）：这一轮摊派对不上账就不给逐笔剩余，
    /// 上一轮那批推算值**不许**留在卡片上。
    /// 2026-11-26 实测：卡片一边写「总剩余 749」（官方值，正确），一边在逐档那行写
    /// 「剩 4,012」（历史推算值），两个数差 4.7 倍，用户没法判断该信哪个。
    /// agenthub 那边已经改成对账失败就清掉推算值；这里钉住 Rust 侧不会把它搬回来。
    #[test]
    fn partial_reading_drops_derived_per_pack_left() {
        let stored = json!({
            "quota_source": "server",
            "quota_detail_source": "server",
            "quota_live_error": "",
            "quota_groups": [
                {"name": "通用积分", "left": 4012.0, "items": [
                    {"label": "每日登录赠送", "left": 100.0, "total": 100.0, "expires_on": "2026-12-26 15:03"},
                    {"label": "每日登录赠送", "left": 100.0, "total": 100.0, "expires_on": "2026-12-25 13:22"}]}
            ]
        });
        let mut q = mk_quota("partial", "逐包剩余推算与官方余额没对上（GENERAL_POINTS）");
        q.left = Some(849.0);
        q.groups = vec![json!({"name": "通用积分", "left": 849.0, "items": [
            {"label": "每日登录赠送", "total": 100.0, "expires_on": "2026-12-26 15:03"},
            {"label": "每日登录赠送", "total": 100.0, "expires_on": "2026-12-25 13:22"}]})];
        let m = apply(&stored, &q);
        // 汇总数用官方值，不是历史推算值
        assert_eq!(m["credits_left"], 849.0, "汇总数该是官方余额");
        // 逐笔那一层不许把旧推算值搬回来
        let items = m["quota_groups"][0]["items"].as_array().unwrap();
        assert!(
            items.iter().all(|it| it["left"].is_null()),
            "这一轮没给逐笔剩余，旧的推算值不该复活：{items:?}"
        );
        // 也不能因此被标成旧缓存
        assert_eq!(m["quota_source"], "partial");
    }

    /// 条数变少不等于读数变粗：资源包会过期、从列表里消失。
    /// WorkBuddy 实测 10-18 那份 69 笔把之后每一轮 65~66 笔全挡在门外，
    /// 于是一刷新汇总数变了、临期那几句（含到期日）一个字不动。
    #[test]
    fn fresh_shorter_detail_replaces_the_frozen_one() {
        let stored = json!({"quota_detail_source": "server", "credits": [],
            "quota_groups": [{"name": "平台奖励积分", "left": 120.0, "total": 200.0, "items": [
                {"label": "裂变包", "left": 0.0, "expires_on": "2026-10-18 12:08"},
                {"label": "裂变包", "left": 100.0, "expires_on": "2026-10-24 19:54"},
                {"label": "裂变包", "left": 20.0, "expires_on": "2026-10-25 10:00"}]}]});
        let mut q = mk_quota("server", "");
        q.groups = vec![json!({"name": "平台奖励积分", "left": 118.0, "total": 200.0, "items": [
            {"label": "裂变包", "left": 98.0, "expires_on": "2026-10-24 19:54"},
            {"label": "裂变包", "left": 20.0, "expires_on": "2026-10-25 10:00"}]})];
        let m = apply(&stored, &q);
        assert_eq!(
            m["quota_groups"][0]["items"].as_array().unwrap().len(),
            2,
            "新一轮读数也是逐笔带日期的，哪怕只有两笔也该覆盖旧的三笔"
        );
        assert_eq!(m["quota_detail_stale"], false);
    }

    #[test]
    fn only_confirmed_products_are_locally_readable() {
        assert_eq!(store_for("qoder-cn"), Some("qoder-cn"));
        assert_eq!(store_for("workbuddy"), Some("workbuddy"));
        assert_eq!(store_for("workbuddy-intl"), Some("workbuddy-intl"));
        assert_eq!(store_for("astudio"), Some("astudio"));
        assert_eq!(store_for("minimax"), Some("minimax"));
        assert_eq!(store_for("traework-cn"), Some("trae-cn"));
        // ZCode：凭据是 AES-256-GCM（v1 本地派生 / v2 系统凭据库），登录态在实例目录里，已确证能直读
        assert_eq!(store_for("zcode"), Some("zcode"));
        // 2026-10-11 新登记四家（接口与落点都已实测）：都有直读通道
        assert_eq!(store_for("qwenwork"), Some("qwenwork"));
        assert_eq!(store_for("dsh"), Some("dsh"));
        assert_eq!(store_for("marvis"), Some("marvis"));
        assert_eq!(store_for("xiaomi-mimo"), Some("xiaomi-mimo"));
        // 玻尔·科学空间（2026-12-15 实测）：.cookies 里 brmToken（RS256 JWT）+ 平台光子额度接口
        assert_eq!(store_for("bohrium"), Some("bohrium"));
        // OpenCode 故意不接：本机从未登录过官方账号（opencode.db 的 account 三表 0 行），
        // 产品自身也没有余额接口——登记了档案目录，但没有直读通道。
        assert_eq!(store_for("opencode"), None);
    }

    /// 新四家的登录态都在整机一份的固定位置：不管实例目录里有什么，按账号读必须回落，
    /// 否则只会误报"这个账号没登录过"（判据照 WorkBuddy/Trae 那条先例）。
    /// 反过来也不能把 qoder 那套"目录里有登录数据就不回落"的规则误扩到它们身上。
    #[test]
    fn new_stores_always_fall_back_to_machine_login() {
        let tmp = std::env::temp_dir().join("cockpit-new-store-fallback-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let d = tmp.to_str().unwrap();
        for store in ["qwenwork", "dsh", "marvis", "xiaomi-mimo"] {
            assert!(falls_back_to_default(store, d), "{store} 空实例目录该回落");
            assert!(
                falls_back_to_default(store, "C:\\definitely\\not\\a\\real\\dir"),
                "{store} 回落不该取决于目录内容（整机一份，固定位置）"
            );
        }
        // 目录里就算躺着一份登录标志，四家也照样回落（读的是固定位置，不是账号目录）
        std::fs::write(tmp.join("auth-v2.dat"), b"v10").unwrap();
        for store in ["qwenwork", "dsh", "marvis", "xiaomi-mimo"] {
            assert!(falls_back_to_default(store, d), "{store} 该始终回落");
        }
        // 但 auth-v2.dat 得被 has_login_data 认出来（resolve_profile 挑档案目录靠它）
        assert!(crate::registry::has_login_data(&tmp), "auth-v2.dat 该算登录标志");
        // 玻尔相反：登录态 .cookies 就在档案目录里，按账号读**不许**回落——
        // 回落会让两张卡的"账号"是同一个号（换号后也读默认目录那份旧登录）。
        assert!(!falls_back_to_default("bohrium", d), "bohrium 的登录态跟着账号目录走");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 提示文案的产品清单从 LOCAL_STORES 现拼（写死名字表是第二份真值，会过期——
    /// 旧文案停在"只有 Qoder CN / … / ZCode"，新登记的四家就没了）。
    #[test]
    fn locally_readable_names_is_generated_not_hardcoded() {
        let s = locally_readable_names();
        for name in [
            "Qoder CN", "WorkBuddy", "千问办公", "DeepSeek Harness", "Marvis", "Xiaomi MiMo",
            // 2026-10-18 两家：只读账号的也登记在册，提示文案不能再把它们漏成"没通道"
            "Antigravity",
        ] {
            assert!(s.contains(name), "清单里该有 {name}：{s}");
        }
        let current = crate::registry::app_def("coze").unwrap().name;
        assert!(s.split(" / ").any(|n| n == current), "应使用本机已核实的名称");
        // OpenCode 没接直读，不该出现在清单里
        assert!(!s.contains("OpenCode"), "没登记通道的不该进清单：{s}");
    }

    /// workbuddy 只能读"已用"，绝不能覆盖用户手填的剩余额度与到期日
    #[test]
    fn usage_only_keeps_manual_credits_intact() {
        let meta = json!({
            "name": "主号", "app": "workbuddy",
            "credits_left": 2000.0, "credits_total": 5000.0, "expires_on": "2026-12-31"
        });
        let q = Quota {
            user_id: String::new(), account: "本机累计（不分账号）".into(),
            user_type: "usage_only".into(), left: None, total: None, expires_on: String::new(),
            exceeded: false, portions: vec![], groups: vec![], plan_name: String::new(), unit: "credits".into(),
            kind: "usage_only".into(), used: 9395.07, sessions: 126,
            last_active: "2026-10-07 19:12".into(),
            source: String::new(), live_error: String::new(), auth_from: String::new(),
            granted_total: None,
            trend: Value::Null,
        };
        assert!(q.is_usage_only());
        assert!(!q.is_stale(), "只有累计已用的产品不算\"旧缓存\"");
        let m = apply(&meta, &q);
        assert_eq!(m["quota_used_local"], 9395.07);
        assert_eq!(m["quota_sessions"], 126);
        // 手填的三个字段必须原封不动
        assert_eq!(m["credits_left"], 2000.0);
        assert_eq!(m["credits_total"], 5000.0);
        assert_eq!(m["expires_on"], "2026-12-31");
        // 没有 userId，不做绑定
        assert!(m.get("quota_user_id").is_none());
    }

    /// Qoder 的登录态存在 %APPDATA%\<产品>，不在实例目录：空目录必须判为"回落读本机当前登录"，
    /// 否则按账号读永远只会报"没登录过"，卡片上的余额再也刷不动
    #[test]
    fn qoder_falls_back_but_only_when_dir_has_no_login() {
        let tmp = std::env::temp_dir().join("cockpit-fallback-test");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let d = tmp.to_str().unwrap();
        assert!(falls_back_to_default("qoder-cn", d), "空目录该回落");
        assert!(falls_back_to_default("qoder", d));
        // WorkBuddy 登录态在 %LOCALAPPDATA% 固定位置，始终回落读固定位置
        assert!(falls_back_to_default("workbuddy", d), "WorkBuddy 登录态不在实例目录，该回落");
        assert!(falls_back_to_default("workbuddy-intl", d));
        let gs = tmp.join("User").join("globalStorage");
        std::fs::create_dir_all(&gs).unwrap();
        std::fs::write(tmp.join("Local State"), "{}").unwrap();
        std::fs::write(gs.join("state.vscdb"), "").unwrap();
        assert!(!falls_back_to_default("qoder-cn", d), "目录里有登录数据就该读它自己");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 真机才跑：按账号目录读时，空目录（该账号没登录过）必须如实报错，
    /// 绝不能拿本机当前登录的号的数据顶上——这正是"两个账号显示同一个数"的根因。
    #[test]
    #[ignore]
    fn empty_profile_dir_is_reported_not_guessed() {
        let tmp = std::env::temp_dir().join("cockpit-empty-profile-test");
        std::fs::create_dir_all(&tmp).unwrap();
        let r = fetch("qoder-cn", Some(tmp.to_str().unwrap()));
        assert!(r.is_err(), "空档案目录不该读到任何数值");
        let e = r.unwrap_err();
        assert!(
            e.contains("登录数据") || e.contains("读不到"),
            "错误信息要说清原因，实际：{e}"
        );
    }

    /// 真机才跑：需要本机装着 Qoder 且已登录。cargo test -- --include-ignored
    #[test]
    #[ignore]
    fn fetch_parses_real_agenthub_output() {
        let q = fetch("qoder-cn", None).expect("本机应该能读到 Qoder CN 的积分");
        assert!(!q.user_id.is_empty(), "userId 不该为空");
        assert!(!q.account.is_empty(), "账号名不该为空");
        assert!(q.total.unwrap_or(0.0) > 0.0, "总额度该大于 0");
        assert!(q.left <= q.total);
        assert!(!q.portions.is_empty(), "至少有一笔积分");
        println!("读到 {}：{:?}/{:?}（来源 {}）", q.account, q.left, q.total, q.source);
    }

    /// 真机才跑：Qoder 国际版 0.4.x 换了壳，登录档案在
    /// `%APPDATA%\com.<bundle>.app.stable\auth.v1.dat`。只认旧的
    /// `%APPDATA%\Qoder\User\globalStorage\state.vscdb` 会读到 8 月的旧账——
    /// 那儿写着「剩 500/500」，令牌其实 2026-09-08 就过期了。
    #[test]
    #[ignore]
    fn qoder_does_not_read_the_stale_legacy_db() {
        let q = match fetch("qoder", None) {
            Ok(q) => q,
            Err(e) => {
                println!("本机读不到 Qoder 国际版，跳过：{e}");
                return;
            }
        };
        println!(
            "读到 {}：{:?}/{:?} {:?} 来源 {} 登录档案 {}",
            q.account, q.left, q.total, q.unit(), q.source, q.auth_from
        );
        assert!(
            !q.auth_from.contains("\\Qoder\\User\\globalStorage"),
            "还在认旧的 VS Code 壳档案（读到的会是 8 月的旧账）：{}",
            q.auth_from
        );
    }

    #[test]
    fn raccoon_gap_keeps_bound_details_until_checked() {
        let mut q = mk_quota("partial", "每日积分缺少到账");
        q.user_id = "A".into();
        q.groups = vec![json!({"name":"每日积分","rc_rev":4,"rc_at":101.5,
            "left":90,"items":[{"pid":"candidate"}]})];
        let meta = json!({"app":"raccoon","quota_user_id":"A","quota_detail_at":88,
            "quota_groups":[{"name":"每日积分","items":[{"pid":"previous"}]}]});
        let saved = apply(&meta, &q);
        assert_eq!(saved["quota_groups"][0]["items"][0]["pid"], "previous");
        assert_eq!(saved["quota_groups"][0]["left"], 90);
        assert_eq!(saved["quota_detail_at"], 88);
        let checked = reconciled_raccoon(&saved, &json!({"rev":5,"observed":101.5,
            "groups":[{"name":"每日积分","left":90,"items":[{"pid":"verified"}]}]})).unwrap();
        assert_eq!(checked["quota_fetched_at"], 101.5);
        assert_eq!(checked["quota_detail_stale"], false);
        assert_eq!(apply(&checked, &q), checked);
        q.user_id = "B".into();
        assert_eq!(apply(&meta, &q)["quota_groups"][0]["items"][0]["pid"], "candidate");
    }

    fn mk_quota(source: &str, live_error: &str) -> Quota {        Quota {
            user_id: "u".into(), account: "a".into(), user_type: "personal_standard".into(),
            left: Some(500.0), total: Some(500.0), expires_on: String::new(), exceeded: false,
            portions: vec![], groups: vec![], plan_name: String::new(), unit: "credits".into(), kind: "full".into(), used: 0.0, sessions: 0,
            last_active: String::new(),
            source: source.into(), live_error: live_error.into(), auth_from: String::new(),
            granted_total: None,
            trend: Value::Null,
        }
    }

    /// 按天序列：这一轮 agenthub 没给数时**不许**把上一轮的抹掉（它是本机 sqlite 聚合，
    /// 不随服务端掉线），给了就整包覆盖；只有 error 时把 error 存下来，
    /// 界面才说得出"为什么这张卡没有图"。
    #[test]
    fn trend_survives_a_round_without_data() {
        let old = json!({ "name": "账号1", "quota_trend": {
            "unit": "credits", "total": 10.0, "days": [{"date": "2026-10-01", "credits": 10.0}] } });
        let mut q = mk_quota("server", "");
        assert!(apply(&old, &q).get("quota_trend").is_some(), "没带新序列就要留着旧的");
        q.trend = json!({ "error": "没找到 workbuddy.db" });
        assert_eq!(apply(&old, &q)["quota_trend"]["error"], "没找到 workbuddy.db");
        q.trend = json!({ "unit": "credits", "days": [{"date": "2026-10-11", "credits": 3.0}] });
        assert_eq!(apply(&old, &q)["quota_trend"]["days"][0]["date"], "2026-10-11");
    }

    /// 「服务端没读成、只剩旧缓存」必须被识别出来，否则界面会把 8 月的数当今天的余额显示
    #[test]
    fn stale_cache_is_flagged_not_silently_trusted() {
        let q = mk_quota(
            "local-cache",
            "HTTP 401 {\"code\": \"TOKEN_EXPIRE\", \"message\": \"token is not active\"}",
        );
        assert!(q.is_stale());
        assert!(q.token_expired());
        assert!(q.stale_hint().contains("令牌已过期"), "要说清是令牌过期：{}", q.stale_hint());
        let m = apply(&json!({ "name": "Qoder" }), &q);
        assert_eq!(m["quota_source"], "local-cache");
        assert!(m["quota_live_error"].as_str().unwrap().contains("TOKEN_EXPIRE"));
    }

    /// 明细保鲜守卫：厂商不给到期日时不许把新读数当粗读数（小浣熊 2026-11-13）。
    ///
    /// 现场：小浣熊「每日积分」每天到期一笔，逐笔条数 7 → 6 → 5；而「活动奖励」8 笔
    /// `expire_at` 全空。旧判据要求"每一笔都带真到期日"才算细读数，于是每次刷新都被
    /// 判成变粗、保留档案里那份 → 明细永久冻在第一次跨天的时刻，界面上就是
    /// "刷了好多次，积分时间还停在昨天、也没写今天到期多少"。
    #[test]
    fn incoming_detail_without_dates_is_not_treated_as_coarse() {
        // 档案里：每日积分 7 笔（都带日期）+ 活动奖励 8 笔（都没日期）→ (15, 7)
        let stored = (15usize, 7usize);

        // 新读数：每日积分 6 笔带日期（今天那笔过期消失了）+ 活动奖励 8 笔无日期 → (14, 6)
        let incoming: Vec<Value> = vec![
            json!({"name": "每日积分", "items": (0..6).map(|i| json!({
                "expires_on": format!("2026-11-{:02} 23:59", 13 + i), "left": 300
            })).collect::<Vec<_>>()}),
            json!({"name": "活动奖励", "items": (0..8).map(|_| json!({
                "expires_on": "未给出", "left": 500
            })).collect::<Vec<_>>()}),
        ];
        assert!(
            !is_coarser_reading(stored, &incoming, &[]),
            "带逐笔明细的新读数不该被判成粗读数，否则明细永远停在旧的那份"
        );

        // 对照：Qoder 本机接口只回两个汇总数（没有 groups）→ 必须仍然判成粗读数，
        // 否则官网读回来的 21 笔逐包会被它盖掉
        let portions: Vec<Value> = (0..2)
            .map(|i| json!({"label": format!("包{i}"), "left": 100.0, "expires_on": "2026-12-01"}))
            .collect();
        assert!(
            is_coarser_reading((21, 21), &[], &portions),
            "只有汇总数时必须挡住，别把官网那份逐包盖掉"
        );

        // 闸门：条数骤减到不足一半时仍按粗读数处理（防 2 笔汇总盖掉 21 笔逐包）
        let tiny: Vec<Value> = vec![json!({"name": "积分", "items": [
            {"expires_on": "2026-12-01 23:59", "left": 10},
            {"expires_on": "2026-12-02 23:59", "left": 10},
        ]})];
        assert!(
            is_coarser_reading((21, 21), &tiny, &[]),
            "条数骤减到不足一半时要挡住"
        );

        // 不比档案粗就直接放行（条数变多、或同等细）
        assert!(!is_coarser_reading((15, 7), &incoming, &[]));
    }

    /// 服务端读成功（source=server）绝不能被误判成旧缓存
    #[test]
    fn server_source_is_never_stale() {
        let q = mk_quota("server", "");
        assert!(!q.is_stale());
        assert!(q.stale_hint().is_empty());
        // source 字段缺失时按"实时"处理，老版本 agenthub 不会因此全被标成旧缓存
        let q2 = mk_quota("", "");
        assert!(!q2.is_stale());
    }

    /// 非令牌类的服务端报错也要提示，但话术不能张冠李戴
    #[test]
    fn other_server_error_has_its_own_wording() {
        let q = mk_quota("local-cache", "HTTP 500 {\"message\": \"boom\"}");
        assert!(q.is_stale());
        assert!(!q.token_expired());
        let hint = q.stale_hint();
        assert!(hint.contains("500"), "要把原因带出来：{hint}");
        assert!(!hint.contains("令牌已过期"));
    }

    #[test]
    fn unbound_trae_card_cannot_adopt_the_current_login() {
        for uid in [Value::Null, json!(""), json!("  ")] {
            let card = json!({"name":"unbound", "quota_user_id":uid});
            let error = fetch_for_instance("trae-cn", "traework-cn", &card).err().unwrap();
            assert!(error.contains("尚未确认账号身份"));
        }
    }

    /// 多开版 Qoder 陷阱（12-02）：卡分配过独立窗口后，读额度必须落到它自己的
    /// 独立档案；没分配/标识坏/目录不在的，一律不认，仍走默认回落。
    #[test]
    fn independent_profile_only_resolves_under_own_root() {
        let tmp = std::env::temp_dir().join(format!(
            "cockpit-indep-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        let id = "EB99A4AF92E57525BE0B5A3B3F6A39E1";
        let card = tmp.join("traework-cn").join(format!("card-{id}"));
        std::fs::create_dir_all(&card).unwrap();
        let meta = json!({"independent_profile_id": id});
        let got = independent_profile_dir_at(&tmp, "traework-cn", &meta);
        assert_eq!(got.as_deref(), Some(card.to_str().unwrap()));
        // 别的产品根下同名目录不认（卡字段被改到别处时不跟着读）
        assert!(independent_profile_dir_at(&tmp, "workbuddy", &meta).is_none());
        // 没分配过独立窗口的卡：不认
        assert!(independent_profile_dir_at(&tmp, "traework-cn", &json!({})).is_none());
        // 坏标识（长度/字符不对）：不认
        assert!(independent_profile_dir_at(&tmp, "traework-cn",
            &json!({"independent_profile_id": "zz99A4AF92E57525BE0B5A3B3F6A39E1"})).is_none());
        assert!(independent_profile_dir_at(&tmp, "traework-cn",
            &json!({"independent_profile_id": "EB99"})).is_none());
        // 目录不存在（独立档案被删）：不认，回落默认
        let gone = json!({"independent_profile_id": "00000000000000000000000000000000"});
        assert!(independent_profile_dir_at(&tmp, "traework-cn", &gone).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
