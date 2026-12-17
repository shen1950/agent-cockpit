//! 纯本地证据判断。不访问磁盘、网络或注册表，不授予能力。
//! 程序自述 AI 用途 + 能相互印证的入口才会自动收录。产品名或安装位置单独不够。
use super::{generic_exe, leaf, lower, ProgramTrace};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn key(t: &ProgramTrace) -> (String, String) {
    (
        t.path.replace('\\', "/").to_lowercase(),
        t.entry_key.to_lowercase(),
    )
}
pub(super) struct Finding {
    pub auto: bool,
    pub blocked: bool,
    pub reason: &'static str,
}
type Index = BTreeMap<(String, String), Finding>;

fn words(s: &str) -> String {
    let normalized: String = s
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    format!(
        " {} ",
        normalized.split_whitespace().collect::<Vec<_>>().join(" ")
    )
}
fn explicit(s: &str) -> bool {
    let text = words(s);
    let compact = text.replace(' ', "");
    [
        "ai助手",
        "ai助理",
        "ai智能体",
        "大模型助手",
        "大模型客户端",
        "大模型对话",
        "智能编程助手",
        "ai编程",
        "ai对话",
        "智能体工作台",
        "智能体助手",
        "人工智能助手",
        "智能体开发平台",
    ]
    .iter()
    .any(|p| compact.contains(p))
        || (text.contains(" agent workbench ") && text.contains(" ai "))
        || [
            " ai assistant ",
            " ai agent ",
            " ai agents ",
            " ai companion ",
            " ai coding ",
            " ai code assistant ",
            " coding agent ",
            " coding assistant ",
            " ai chatbot ",
            " ai chat ",
            " ai powered assistant ",
            " agentic coding ",
            " agentic ai ",
            " ai desktop assistant ",
            " llm client ",
            " llm chat ",
            " llm assistant ",
            " language model chat ",
            " ai copilot ",
            " agentic ide ",
            " agentic desktop application ",
        ]
        .iter()
        .any(|p| text.contains(p))
}
fn auxiliary(t: &ProgramTrace) -> bool {
    let exe = lower(leaf(&t.path));
    let label = words(&format!(
        "{} {} {} {}",
        t.name, exe, t.description, t.manifest
    ));
    generic_exe(&exe)
        || matches!(
            exe.as_str(),
            "cmd.exe"
                | "powershell.exe"
                | "pwsh.exe"
                | "wscript.exe"
                | "cscript.exe"
                | "rundll32.exe"
                | "mshta.exe"
                | "python.exe"
                | "pythonw.exe"
                | "java.exe"
                | "javaw.exe"
                | "node.exe"
                | "chrome.exe"
                | "firefox.exe"
                | "msedge.exe"
                | "brave.exe"
                | "opera.exe"
                | "explorer.exe"
        )
        || [
            " helper ",
            " service ",
            " daemon ",
            " crashpad ",
            " updater ",
            " shim ",
            " proxy ",
            " broker ",
            " bootstrapper ",
            " uninstall ",
            " extension host ",
            " native host ",
            " bridge ",
            " backend ",
            " mcp server ",
            " ssh agent ",
            " monitoring agent ",
            " backup agent ",
            " security agent ",
            " runtime ",
            " for ai agents ",
            " for ai assistants ",
            " for llms ",
            " for ai agent ",
            " automation cli ",
            " developer toolkit ",
            " sdk ",
            " agent framework ",
            " agent infrastructure ",
            "辅助工具",
            "命令转发",
            "辅助进程",
            "后台服务",
            "卸载",
            "更新器",
        ]
        .iter()
        .any(|p| label.contains(p))
        || [
            "helper.exe",
            "service.exe",
            "shim.exe",
            "updater.exe",
            "proxy.exe",
            "crashhandler.exe",
        ]
        .iter()
        .any(|s| exe.ends_with(s))
        || t.path
            .replace('\\', "/")
            .to_lowercase()
            .contains("/copilot-shim/")
}

// 输入仅含分类器判为普通未知的线索。未解析的目录、危险入口与规则排除项不能给同名项目投票。
pub(super) fn assess<'a>(pending: impl Iterator<Item = &'a ProgramTrace>) -> Index {
    let mut groups = BTreeMap::<_, Vec<&ProgramTrace>>::new();
    for t in pending.filter(|t| t.executable) {
        groups.entry(key(t)).or_default().push(t);
    }
    let mut out = Index::new();
    for (k, group) in groups {
        let file = group.iter().any(|t| explicit(&t.description));
        let manifest = group.iter().any(|t| explicit(&t.manifest));
        let title = group.iter().any(|t| explicit(&t.name));
        if !(file || manifest || title) {
            continue;
        }
        let publishers: BTreeSet<_> = group
            .iter()
            .map(|t| lower(&t.publisher))
            .filter(|s| !s.is_empty())
            .collect();
        let vendor = publishers.len() == 1;
        let has = |source: &str| group.iter().any(|t| t.source == source);
        let packaged = group.iter().any(|t| {
            t.source == "package-entry" && !t.package_id.is_empty() && !t.entry_key.is_empty()
        });
        let desktop = has("registry") || has("shortcut") || has("portable") || has("directory");
        let cli = (has("path") || has("cli")) && k.0.ends_with(".cmd");
        let native = k.0.ends_with(".exe");
        let blocked = group.iter().any(|t| auxiliary(t)) || publishers.len() > 1;
        let auto = !blocked
            && (k.1.is_empty() || packaged)
            && ((native && vendor && file && (desktop || packaged || has("path")))
                || (native
                    && manifest
                    && desktop
                    && (file || vendor || title || has("registry") || has("portable")))
                || (cli && manifest)
                || (native
                    && vendor
                    && title
                    && (packaged || (has("registry") && has("shortcut")))));
        let reason = if blocked {
            "共享宿主、辅助组件或发布者存在冲突，不自动收录"
        } else if !auto {
            "发现 AI 用途描述，缺少独立安装证据或入口带有参数，请确认"
        } else if cli {
            "命令行入口与软件包声明一致，软件包明确提供 AI 助手功能"
        } else if file {
            "程序文件说明明确标注 AI 助手用途，已核对安装入口"
        } else if manifest {
            "应用清单与程序名称匹配，清单明确标注 AI 助手用途"
        } else {
            "产品名称明确标注 AI 用途，发布者与安装入口相符"
        };
        out.insert(
            k,
            Finding {
                auto,
                blocked,
                reason,
            },
        );
    }
    out
}
