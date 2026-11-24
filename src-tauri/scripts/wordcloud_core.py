"""AgentFind 词云：在只读 SQLite 快照上统计消息，不访问对话文件。"""

from collections import Counter, OrderedDict
from copy import deepcopy
from datetime import date
from pathlib import Path
import re
import sqlite3
import threading
import time
import unicodedata


MAX_ROWS = 40_000
MAX_CHARS = 8_000_000
MAX_BODY_CHARS = 128_000
MAX_TERMS = 60_000
MAX_SECONDS = 8.0
CACHE_SIZE = 8
CACHE_TTL = 60.0
_LOCK = threading.Lock()
_CACHE = OrderedDict()

_DAY = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}\Z")
# 索引通常用空串表示未知时间；也排除旧数据里格式或日历值无效的日期。
_KNOWN_DAY = ("coalesce(m.day glob '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]' "
              "and m.day >= '0001-01-01' and date(m.day, '+0 days') = m.day, 0)")

_BLOCK_TAGS = frozenset("""
system-reminder system system-message system-prompt instructions developer developer-message
user-info project-context working-memory memory skill skills available-skills task-notification
teammate-message environment-context ide-context context attachments attachment workspace-context
conversation-history recent-conversations tools tool tool-result tool-output local-command-caveat
local-command-stdout local-command-stderr command-name command-message command-args
user-prompt-submit-hook system-context agents-md injected-context
""".split())
_TAG = re.compile(r"(?P<line>^[ \t]*)?<(?P<close>/)?(?P<name>[A-Za-z][\w:.-]{0,63})"
                  r"(?=[\s/>])(?P<attrs>[^<>\n]{0,512})>", re.M)
_CONTEXT_TAG = re.compile(r"(?:^|-)(?:context|metadata|instruction[s]?|reminder|notification|prompt|memory|skill[s]?)(?:-|$)")
_MY_REQUEST = re.compile(r"^[ \t]*(?:#{1,6}[ \t]*)?my[ \t]+request[ \t]*:[ \t]*", re.I | re.M)
_PROMPT_HEADING = re.compile(
    r"^(?:#{1,6}[ \t]*)?(?:\[)?(?:system (?:prompt|instructions|message)|developer (?:prompt|instructions|message)|"
    r"injected context|context from my ide setup|workspace context|project context|working memory|user info|"
    r"available skills|task notification|agents\.md(?: instructions)?|environment context)"
    r"(?:\])?(?:\s*[:：]|\s*$)", re.I)
_FENCE = re.compile(r"^[ \t]*(`{3,}|~{3,})([^\n]*)$")
# 技能/插件清单行：'- name (file: …)' 或 '- documents:docx (also loadable as …)'
# 是产品注入的目录列表，不是用户提问。
# 清单行通用形态：'- 名称' 且行内含机器清单标记（(file:、(also loadable、(path:、
# 名称带子类型冒号、名称行以冒号结尾）。中文正文清单（'- 第一步…'）不受影响。
_SKILL_LIST_ITEM = re.compile(r"^\s*[-*•]\s+[A-Za-z][\w.-]*\s*(?:\((?:file|also loadable|path|requires|description|version)\b|:|$)", re.I)
# 工具回执/计时插桩（第三方 Agent 转写把这类内容并进了 user 角色）：
# "Time sampled while preparing turn 4, step 63: …[Asia/Shanghai]"、
# "… finished [status: completed, exit code: 1]. Output:"。
_INSTRUMENTATION = re.compile(
    r"(?:^|\b)(?:Time sampled|while preparing turn|step \d+\s*[:：]|"
    r"\[status:\s*[a-z]+|exit code:\s*-?\d+|\bOutput:\s*$|"
    r"Elapsed since|model-visible message|accumulated snapshot)", re.I)
# 系统通知块（方括号头 + 英文免责声明）：整段是自动注入，不是用户话。
# 从其起始行起直到结尾全部丢弃（这类通知总在消息尾部）。
_SYS_NOTIFICATION = re.compile(r"^\s*\[SYSTEM[ -]NOTIFICATION\b", re.I)
# 日志行："[agsync] build.lock 被 … 持有"、"[WARN] …"。
_LOG_LINE = re.compile(r"^\s*\[[A-Za-z][\w.-]{0,20}\]")
# 附件占位："@image#1: .png"，可能出现在行首或句中；只剥占位本身，保留后面的正文。
_ATTACH_PREFIX = re.compile(r"^\s*@(?:image|images|file|files|pdf|doc|docx|audio|video)#\d+\s*:\s*\S*\s*")
# 句中占位形态：'@image#3:Clipboard…'、'@image#2: .png'，冒号后可无空格或跟任意来源词；
# 只剥占位标记与紧随的来源词，不吞后面的中文正文。
_ATTACH_TOKEN = re.compile(r"@(?:image|images|file|files|pdf|doc|docx|audio|video)#\d+\s*:\s*(?:\.[A-Za-z0-9]{1,6}|[A-Za-z][\w-]{0,20})\b")
# codex 每场注入的仓库说明标题：'# AGENTS.md instructions for …'。
_AGENTS_HEADER = re.compile(r"^#{1,6}\s*AGENTS\.md\b.*$", re.I)
# 键值清单的连续行（名称开头、'key:' 结尾或含多个机器组合词）也按清单处理。
_HTML_COMMENT = re.compile(r"<!--.*?(?:-->|\Z)", re.S)
_PEM = re.compile(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|\Z)", re.S | re.I)
_INLINE = re.compile(r"(`+)([^`\n]*)(?:\1(?!`)|(?=\n|\Z))")
_SAFE_INLINE = re.compile(r"(?:[A-Za-z][A-Za-z0-9]{0,19}(?:\+\+|#)?|\.NET|Node\.js)\Z", re.I)
_CODE_LINE = re.compile(
    r'''^(?:Traceback \(most recent call last\)|Caused by:\s*|(?:[\w.]+)?(?:Error|Exception):\s*|'''
    r'''(?:at|File)\s+(?:["']|[\w.$<>]+\()|\.{3}\s+\d+\s+more\b|(?:During handling|The above exception)\b|'''
    r'''[{}\[\],]+$|[\[{]\s*(?:["'{\[\d]|[}\]])|["'][^"'\n]+["']\s*[:,]?\s*$|["'][^"'\n]+["']\s*:|'''
    r'''(?:const|let|var)\s+\w+\s*=|(?:async\s+)?(?:def|function)\s+\w+\s*\(|'''
    r'''(?:import\s+[\w.]+|from\s+[\w.]+\s+import\s+[\w., *]+)$|'''
    r'''(?:[A-Z][A-Z0-9_]+\s*=(?!=)|\$\s+|PS\s+[^>]+>))''', re.I)
# 环境块/回执里常见 "OS Version: win32"、"File: D:\...AGENTS.md" 这类键值行：
# 键是 ASCII 标识符、冒号是半角，值可为任意。中文正文用全角冒号，不受影响。
_ENV_LINE = re.compile(r"^[A-Za-z][\w ./-]{0,40}:\s+\S")
# 转写导出里的角色标记行（"[1] user:"、"user: ..."），标签不是用户说的话。
_ROLE_MARKER = re.compile(r"^\s*(?:\[\d+\]\s*)?(?:user|assistant|system|tool|human)\s*[:：]\s*", re.I)
# 转写正文里的内联角色标记（'middle role: assistant'）：去掉标签，保留真实正文。
_INLINE_ROLE = re.compile(r"\s*\b(?:user|assistant|system|tool|human|role)\s*[:：]\s*", re.I)
# 机器词形态：点号文件名（build.lock、package.json）、路径式组合词（Asia/Shanghai）、
# 连字符拼接的机器词（otherwise-unqualified、visual-judge）。都不在自然中文提问里。
_DOTTED_NAME = re.compile(r"\b[A-Za-z][\w-]{0,63}\.(?:[A-Za-z]{1,8}\.)?[A-Za-z]{1,8}\b")
_SLASH_COMPOUND = re.compile(r"\b(?=[A-Za-z]{3,}/[A-Za-z]{3,}\b)[A-Za-z]+/[A-Za-z]+\b")
_HYPHEN_MACHINE = re.compile(r"\b(?=[A-Za-z]{3,}-[A-Za-z]{3,}\b)(?!self-)(?:[A-Za-z]+-)+[A-Za-z]+\b", re.I)
# 允许保留的连字符词：真实技术名或含数字/大小写约定的形式。
_HYPHEN_KEEP = re.compile(r"^(?:node\.js|e-?mail|x-?frame|a-?b|t-?shirt|co-?op|re-?enter|json-?rpc|utf-?8|gb-?2312|iso-?8601|word-?press|open-?ai|deep-?seek|q-?wen|gpt-?\d.*)$", re.I)
_URL = re.compile(r"(?:[a-z][a-z0-9+.-]{1,20}://|www\.)[^\s<>\"'`，。；！？、）】]+", re.I)
_EMAIL_LOCAL = r"A-Z0-9.!#$%&'*+/=?^_`{|}~-"
_EMAIL = re.compile(rf"(?<![{_EMAIL_LOCAL}])[{_EMAIL_LOCAL}]+@[A-Z0-9-]+(?:\.[A-Z0-9-]+)+", re.I)
_UUID = re.compile(r"(?i)(?<![0-9a-f])[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}(?![0-9a-f])")
_SECRET = re.compile(
    r'''(?ix)(?<![A-Za-z0-9_])(?:["']?(?:(?:[a-z0-9]{1,32}[_-]){0,4}(?:api[ _-]?key|(?:access[ _-]?|refresh[ _-]?|auth[ _-]?|id[ _-]?)?token|'''
    r'''client[ _-]?secret|private[ _-]?key|secret(?:[ _-]?key)?|password|passwd|pwd|authorization|key)|密钥|令牌|密码)["']?'''
    r'''\s*(?:=|:)\s*(?:Bearer\s+|Basic\s+)?(?:"[^"\n]*"|'[^'\n]*'|[^\s,;<>"']+)'''
    r'''|\b(?:Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{6,}|\b(?:sk[-_]|rk[-_]|gh[pousr]_|github_pat_|xox[baprs]-|AIza|AKIA|ASIA)'''
    r'''[A-Za-z0-9_-]{8,}|\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+'''
    r'''|\b[0-9a-f]{24,}\b|(?<![A-Za-z0-9_])(?=[A-Za-z0-9_-]{24,}\b)(?=[A-Za-z0-9_-]*[0-9])[A-Za-z0-9_-]{24,}\b)''')
_PATH = re.compile(
    r'''(?ix)(?:["'](?:[a-z]:[\\/]|\\\\|[~/]|\.{1,2}[/\\])[^"'\n]*["']'''
    r'''|(?:\b[a-z]:[\\/]|\\\\|(?<![\w+.#/])(?:~?/|\.{1,2}[/\\]))[^\s<>"'`|,;!?，。；！？、）】]+'''
    r'''|(?<![\w./\\])(?:[\w.-]+[/\\])+[\w.-]+\.[a-z][a-z0-9]{0,9}\b)''')
_SPACE = re.compile(r"[^\S\n]+")


def _machine_hits(segment):
    """机器形态词位置集合（点号名/路径组合词/连字符机器词）。"""
    hits = set()
    for pattern in (_DOTTED_NAME, _SLASH_COMPOUND, _HYPHEN_MACHINE):
        for match in pattern.finditer(segment):
            if pattern is _HYPHEN_MACHINE and _HYPHEN_KEEP.match(match[0]):
                continue
            hits.add(match.start())
    return hits


def _machine_dominated(segment):
    """整段几乎全是机器形态词时判为机器文本；中文占实质比重的行不适用，
    否则「帮我看看 node.js 和 package.json 的问题」这类真实提问会被误删。"""
    han = sum('\u3400' <= ch <= '\u9fff' for ch in segment)
    if han:
        return False
    tokens = [t for t in _SPACE.split(segment) if t]
    if tokens and all(_is_machine_token(token) for token in tokens):
        return True
    hits = _machine_hits(segment)
    if len(hits) < 2:
        return False
    span = sum(len(match.group(0)) for match in
               (m for pattern in (_DOTTED_NAME, _SLASH_COMPOUND, _HYPHEN_MACHINE)
                for m in pattern.finditer(segment)))
    return span * 2 >= len(segment.replace(" ", ""))


def _is_machine_token(token):
    core = token.strip(_PHRASE_STRIP)
    return bool(core) and bool(_DOTTED_NAME.fullmatch(core) or _SLASH_COMPOUND.fullmatch(core)
                               or (_HYPHEN_MACHINE.fullmatch(core) and not _HYPHEN_KEEP.fullmatch(core)))


# 领域词典做最大正向匹配；未收录片段只在现有边界间保留短整段，不生成 n-gram。
_WORDS_ZH = frozenset("""
继续 暂停 取消 返回 查看 找到 查找 搜索 检索 下载 上传 分享 翻译 总结 摘要 分析 对比 比较 解释 理解
示例 例子 建议 需求 方案 问题 原因 结果 内容 用户 正文 界面 词云 主题 短句 关键词 统计 计数 日期 时间
会话 对话 消息 角色 数据 分词 中文 英文 技术 代码 项目 文件 目录 路径 日志 文档 报告 文本 表格 图片 视频
文章 论文 大纲 计划 任务 作业 学习 研究 实验 科研 教程 知识 问答 原理 算法 模型 样本 数据库 数据表
接口 接口文档 前端 后端 服务端 客户端 网页 页面 浏览器 脚本 程序 应用 工具 组件 按钮 样式 布局 控制台
终端 命令 提示 提示词 代理 智能体 自动化 用户体验 编程 语言 环境 依赖 软件 插件 技能 配置 配置文件
环境变量 权限 登录 账号 令牌 网络 请求 响应 缓存 索引 存储 字段 参数 记录 筛选 过滤 排序 导入 导出
功能 开发 实现 新增 添加 增加 创建 删除 修改 更新 重构 改进 优化 调整 支持 保留 显示 隐藏 清理 保存
完成 处理 检测 检查 验证 运行 执行 测试 回归 编译 构建 安装 部署 发布 上线 集成 本地 远程 服务器
修复 调试 排查 报错 错误 异常 故障 崩溃 失败 卡顿 修正 性能 延迟 内存 超时 并发 线程 进程 只读
重复 数据分析 数据清洗 数据可视化 可视化 绘图 图表 指标 趋势 平均值 汇总 采集 对账 表单 转换 类型 数量
日历 会议 邮件 日程 安排 整理 记录 待办 出行 早餐 天气 旅行 行程 酒店 推荐 购物 清单 商品 订单 预算
账单 价格 费用 账目 复习 阅读 写作 撰写 起草 润色 改写 编辑 说明 说明书 说明文档 操作 步骤 指南
安全 风险 凭据 密钥 脱敏 规则 样式 版本 更新日志 方案设计 流程 工程 软件包 安装包 单元测试 测试用例
词频 口癖 常用语 表达 习惯 提问 回答 短语 排行 看板 联动 自定义 今天 昨天 本月 今年 占比 覆盖 回溯
人工智能 机器学习 深度学习 神经网络 大语言模型 扩散模型 物理约束 预测 训练 推理 损失函数 优化器 超参数
锂电池 电池 充电 放电 储能 新能源 电气 控制 自动控制 数字孪生 剩余寿命 退化 寿命 传感器 信号 特征
数据集 评估 基线 误差 准确率 泛化 过拟合 归一化 标准化 回归 分类 聚类 时间序列 相关性 概率 随机
申请 推免 保研 导师 套磁 面试 简历 个人陈述 经历 答辩 专利 竞赛 成绩 院校 学院 专业 字数 排版 格式
截图 字体 配色 滚动 弹窗 下拉 分组 密码 备份 恢复 回滚 同步 兼容 跨平台 开源 仓库 提交 分支 合并
""".split())
_STOP_ZH = frozenset("""
的 地 得 了 吗 呢 吧 啊 哦 呀 啦 嘛 呗 和 与 及 或 在 就 又 都 也 还 把 被 用 给 让 将 是 没 有 能
要 想 请 先 再 很 更 最 不 并 对 从 到 为 以 其 某 我 你 他 她 它 这 那 吗 个 一 下 啥 如 若 等 告诉我
我们 你们 他们 它们 自己 帮我 帮忙 麻烦 谢谢 你好 能否 能不能 可以 不会 需要 一下 这个 那个 一些 这些
那些 这样 那样 如果 那么 然后 现在 目前 什么 怎么 怎样 还是 不是 已经 以及 但是 因为 所以 同时 另外
其中 关于 如何 是否 一个 一种 不要 不用 有没有 什么是 为什么 没有 比如 例如 一起 直接 通过 使用
""".split())
_ZH_MAX = max(map(len, _WORDS_ZH | _STOP_ZH))
_HAN = r"\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff"
_TOKENS = re.compile(rf"(?P<zh>[{_HAN}]+)|(?P<en>(?<![A-Za-z0-9_])(?:\.NET|"
                     r"[A-Za-z0-9]+(?:[._-][A-Za-z0-9]+)*(?:\+\+|#)?)(?![A-Za-z0-9_]))", re.I | re.ASCII)
_STOP_EN = frozenset("""
a an and are as at be been being but by can could did do does doing done for from had has have
he her here him his how i if in into is it its me my no not of on one or our out please she should
so than that the their them then there these they this those to up us use using very was we were
what when where which who why will with would you your yes thanks thank hello hi okay ok just
more some any all also now https http www com bearer basic
""".split())
# 用户以中文为主：默认词云只收中文词 + 下列技术名词，其余英文（image/user/file/
# instructions/preparing 等注入或回执词）一律不计入。lang='all' 时可关闭该过滤。
_TECH_EN = frozenset("""
python node npm npx react vue angular svelte typescript javascript java kotlin swift golang rust cargo tauri
css html scss sass less tailwind bootstrap jquery json yaml yml toml xml sql sqlite mysql postgres redis mongodb
api rest graphql grpc http https tcp udp websocket oauth jwt token bearer git github gitlab commit merge rebase
branch tag release linux windows macos android ios wsl powershell bash cmd shell terminal chrome chromium edge firefox
safari webview electron playwright puppeteer cdp docker kubernetes k8s nginx ai agi llm gpt claude gemini qwen deepseek
codex copilot cursor model prompt rag agent mcp tool embedding transformer diffusion lstm cnn rnn tensorflow keras pytorch
torch numpy pandas sklearn scipy matplotlib ridge regression rmse mae mse loss epoch batch dataset
xjtu ncm lithium battery rul soc soh ui ux id ip url uri uuid cpu gpu ram disk base key secret cookie cache proxy
gateway port localhost bug debug error exception traceback fix patch crash test unit pytest jest vitest ppt pdf doc
docx xls xlsx csv txt md markdown babel eslint webpack vite rollup esbuild
""".split())
_CLAUSE = re.compile(r"[^\n。！？!?；;，,、：:]+")
_DOT_END = re.compile(r"\.(?:\s+|$)")
_PHRASE_STRIP = " \t.\"'“”‘’《》〈〉【】[]()（）-–—*#·"
_PHRASE_LETTER = re.compile(rf"[a-z{_HAN}]", re.I)
_TOPICS = {
    "调试修复": re.compile(r"调试|修复|报错|故障|排查|崩溃|异常|\b(?:bug|debug\w*|traceback|fix(?:es|ed|ing)?)\b", re.I),
    "功能开发": re.compile(r"开发|重构|新增|实现|添加(?:功能|组件|按钮|接口)|功能|前端|后端|\b(?:feature|refactor\w*|implement\w*)\b", re.I),
    "文档写作": re.compile(r"文档|报告|写作|撰写|起草|润色|改写|摘要|大纲|\b(?:readme|documentation|draft\w*)\b", re.I),
    "配置部署": re.compile(r"配置|部署|安装|发布|上线|环境变量|\b(?:deploy\w*|install\w*|config\w*|docker|kubernetes)\b", re.I),
    "数据分析": re.compile(r"数据分析|数据清洗|可视化|统计|图表|趋势|筛选数据|\b(?:analytics|pandas|dataset|sql|excel)\b", re.I),
    "科研学习": re.compile(r"科研|研究|学习|论文|实验|教程|复习|\b(?:research|tutorial|experiment\w*)\b", re.I),
}


def _normalize(value):
    return unicodedata.normalize("NFKC", value)


def _drop_fences_quotes(text):
    kept = []
    fence = None
    for line in text.splitlines():
        if line.lstrip().startswith(">"):
            kept.append("")
            continue
        mark = _FENCE.match(line)
        if fence:
            if mark and mark[1][0] == fence[0] and len(mark[1]) >= len(fence) and not mark[2].strip():
                fence = None
            continue
        if mark:
            fence = mark[1]
            kept.append("")
        else:
            kept.append(line)
    return "\n".join(kept)


def _unwrap(text):
    visible, explicit, blocked = [], [], []
    active = None
    saw_query = False
    end = 0
    tags = list(_TAG.finditer(text))
    paired = {tag["name"].lower().replace("_", "-") for tag in tags if tag["close"]}
    for match in tags:
        if not blocked:
            (visible if active is None else active).append(text[end:match.start()])
        end = match.end()
        name = match["name"].lower().replace("_", "-")
        closing = bool(match["close"])
        own_line = match["line"] is not None
        self_closed = match["attrs"].rstrip().endswith("/")
        wrapper = name in _BLOCK_TAGS or name in paired or own_line or _CONTEXT_TAG.search(name)
        if blocked:
            if closing and name == blocked[-1]:
                blocked.pop()
            elif not closing and not self_closed and wrapper and name not in ("user-query", "user-prompt"):
                blocked.append(name)
            continue
        if name == "user-query":
            if closing:
                if active is not None:
                    explicit.append("".join(active))
                    active = None
            elif not self_closed:
                saw_query = True
                active = []
            continue
        (visible if active is None else active).append("\n" if own_line else " ")
        if name != "user-prompt" and wrapper and not closing and not self_closed:
            blocked.append(name)
    if not blocked and active is None:
        visible.append(text[end:])
    return "\n".join(explicit) if saw_query else "".join(visible)


def clean_message(text):
    """启发式去除注入包装及机器文本；不能识别所有手输以外的文本或敏感值。"""
    text = _normalize(text)
    text = _PEM.sub("\n", _HTML_COMMENT.sub("\n", text))
    text = _unwrap(_drop_fences_quotes(text))
    # 显式用户正文里也可能残留注入前缀；取首个正文标记之后。
    marker = _MY_REQUEST.search(text)
    if marker:
        text = text[marker.end():]
    text = _drop_fences_quotes(text)
    lines = []
    for line in text.splitlines():
        stripped = line.strip()
        if _PROMPT_HEADING.match(stripped) or _SYS_NOTIFICATION.match(stripped):
            break
        if _CODE_LINE.match(stripped) or _AGENTS_HEADER.match(stripped):
            continue
        if _SKILL_LIST_ITEM.match(stripped):
            continue
        if _INSTRUMENTATION.search(stripped) or _LOG_LINE.match(stripped):
            continue
        # 附件占位前缀不是你的话：剥掉 "@image#1: .png" 只留后面的正文。
        if _ATTACH_PREFIX.match(stripped):
            stripped = _ATTACH_PREFIX.sub("", stripped).strip()
            if not stripped:
                continue
        if _ENV_LINE.match(stripped):
            # 环境键值行照删，除非行内含角色/字段标记（'role:'、'user:' 等）——
            # 这种是转写正文而不是注入的键值对；标记会由 _INLINE_ROLE 剥离。
            if not _INLINE_ROLE.search(stripped):
                continue
        # 转写里的角色标签行：只有标签和一句正文时保留正文，避免整句丢失。
        role = _ROLE_MARKER.match(stripped)
        if role:
            stripped = stripped[role.end():].strip()
        else:
            # 行内字段标记（'middle role: assistant'）只剥标记，正文照留。
            stripped = _INLINE_ROLE.sub(" ", stripped, count=1).strip()
        if not stripped or _machine_dominated(stripped):
            continue
        lines.append(stripped)
    text = "\n".join(lines)
    # 句中的附件占位（'...功能了 @image#2: .png 这个分组...'）也剥掉，只留正文。
    text = _ATTACH_TOKEN.sub(" ", text)
    text = _INLINE.sub(lambda m: f" {m[2]} " if _SAFE_INLINE.fullmatch(m[2]) else " ", text)
    for pattern in (_SECRET, _URL, _EMAIL, _UUID, _PATH):
        text = pattern.sub(" ", text)
    cleaned = []
    # 只丢弃「几乎全是英文且无技术名/数字」的整行；单行短技术词（'Python。'）本身就是
    # 用户消息正文，必须保留，否则词频和短句统计都会漏数。
    for line in text.splitlines():
        line = line.strip()
        if not line or _machine_dominated(line):
            continue
        letters = sum(ch.isalpha() and ord(ch) < 0x2E80 for ch in line)
        han = sum('\u3400' <= ch <= '\u9fff' for ch in line)
        if han == 0 and letters >= 8 and letters * 2 >= len(line.replace(" ", "")):
            words = [w for w in _SPACE.split(line) if w]
            # 机器文本一句一气呵成、没有正常句子标点；手打英文短句带问号/句号/缩写
            # 撇号，照常保留。技术名词（点号名/版本号/路径组合）也放行。
            sentence_like = any(ch in line for ch in "?.!'\"（）()") or len(words) <= 4
            has_tech = bool(_DOTTED_NAME.search(line) or _SLASH_COMPOUND.search(line)
                            or _HYPHEN_KEEP.search(line) or any(ch.isdigit() for ch in line))
            if not sentence_like and not has_tech:
                continue
        elif han and "role:" in line.casefold():
            pass  # 行内 role: 标记已在上面剥离，中文行照常保留。
        cleaned.append(line)
    return "\n".join(cleaned)


def _zh_hits(run, start):
    i = unknown = 0
    while i < len(run):
        for size in range(min(_ZH_MAX, len(run) - i), 0, -1):
            word = run[i:i + size]
            if word in _WORDS_ZH or word in _STOP_ZH:
                if 2 <= i - unknown <= 5:
                    yield run[unknown:i], start + unknown
                if word in _WORDS_ZH:
                    yield word, start + i
                i += size
                unknown = i
                break
        else:
            i += 1
    if 2 <= i - unknown <= 5:
        yield run[unknown:i], start + unknown


def _word_hits(text, include_all_en=False):
    for match in _TOKENS.finditer(text):
        if match["zh"]:
            yield from _zh_hits(match["zh"], match.start())
        else:
            word = match["en"].casefold()
            if word in _STOP_EN or len(word) > 32:
                continue
            if len(word) == 1 and match["en"] not in ("C", "R"):
                continue
            if any("a" <= char <= "z" for char in word):
                # 默认中文优先：英文词必须在技术名词表中（或 C/R 这类单字母技术符号）。
                # include_all_en=True 时保留所有英文。
                if not include_all_en and word not in _TECH_EN and word not in ("c", "r"):
                    continue
                yield word, match.start()


def _phrase_hits(text):
    for clause in _CLAUSE.finditer(text):
        start = 0
        content = clause[0]
        for end in (*_DOT_END.finditer(content), None):
            stop = end.start() if end else len(content)
            body = content[start:stop]
            phrase = body.strip(_PHRASE_STRIP)
            if 2 <= len(phrase) <= 24 and _PHRASE_LETTER.search(phrase):
                yield phrase.casefold(), clause.start() + start + len(body) - len(body.lstrip(_PHRASE_STRIP))
            if end:
                start = end.end()


def _topic_hits(text):
    for name, rule in _TOPICS.items():
        match = rule.search(text)
        if match:
            yield name, match.start()


_EXTRACT = {"words": _word_hits, "phrases": _phrase_hits, "topics": _topic_hits}


def _str_param(params, name, cap):
    val = params.get(name)
    if val is None:
        return ""
    if not isinstance(val, str) or len(val) > cap:
        raise ValueError(f"{name} 须为不超过 {cap} 字符的字符串")
    return val.strip()


def _date_param(params, name):
    val = _str_param(params, name, 10)
    if val:
        try:
            if _DAY.fullmatch(val):
                return date.fromisoformat(val).isoformat()
        except ValueError:
            pass
        raise ValueError(f"{name} 须为有效的 ISO 日期（YYYY-MM-DD）")
    return ""


def _int_param(params, name, default, minimum, maximum):
    val = params.get(name)
    if val is None or val == "":
        return default
    if type(val) is int or isinstance(val, str) and re.fullmatch(r"[0-9]{1,9}", val):
        return max(minimum, min(int(val), maximum))
    raise ValueError(f"{name} 须为整数")


def _options(params):
    day_from, day_to = _date_param(params, "from"), _date_param(params, "to")
    if day_from and day_to and day_from > day_to:
        raise ValueError("from 不得晚于 to")
    role = _str_param(params, "role", 16) or "user"
    if role not in ("user", "assistant", "both"):
        raise ValueError("role 仅支持 user、assistant 或 both")
    mode = _str_param(params, "mode", 16) or "words"
    if mode not in _EXTRACT:
        raise ValueError("mode 仅支持 words、phrases 或 topics")
    sources = tuple(sorted({part.strip() for part in _str_param(params, "sources", 4096).split(",") if part.strip()}))
    if len(sources) > 128:
        raise ValueError("sources 最多支持 128 个来源")
    q = _normalize(_str_param(params, "q", 512)).casefold()
    term = _normalize(_str_param(params, "term", 128)).casefold()
    if mode == "phrases":
        term = _SPACE.sub(" ", term).strip(_PHRASE_STRIP)
    limit = _int_param(params, "limit", 30 if term else 80, 1, 100 if term else 80)
    offset = _int_param(params, "offset", 0, 0, MAX_ROWS) if term else 0
    lang = _str_param(params, "lang", 8) or "zh"
    if lang not in ("zh", "all"):
        raise ValueError("lang 仅支持 zh 或 all")
    return (day_from, day_to, role, mode, sources, _str_param(params, "project", 1024),
            _str_param(params, "project_query", 1024).casefold().replace("\\", "/"),
            params.get("auto") in ("0", 0), q, term, limit, offset, lang)


def _signature(path):
    def stat(file, required=False):
        try:
            s = file.stat()
        except FileNotFoundError:
            if required:
                raise FileNotFoundError(f"AgentFind 索引数据库不存在：{file}") from None
            return None
        return (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns)

    return (stat(path, True), stat(path.with_name(path.name + "-wal")))


def _excerpt(text, anchor):
    if len(text) <= 240:
        return text
    start = min(max(0, anchor - 65), len(text) - 238)
    end = start + 240 - bool(start)
    if end < len(text):
        end -= 1
    return ("…" if start else "") + text[start:end] + ("…" if end < len(text) else "")


def _scope(role, sources, project, project_query, hide_auto):
    where, args = [], []
    if role == "both":
        where.append("m.role in ('user', 'assistant')")
    else:
        where.append("m.role = ?")
        args.append(role)
    if sources:
        where.append("s.source in (" + ",".join("?" for _ in sources) + ")")
        args.extend(sources)
    if project:
        where.append("s.project_name = ?")
        args.append(project)
    if project_query:
        where.append("(instr(wc_path(s.project), ?) > 0 or instr(wc_fold(s.project_name), ?) > 0)")
        args.extend((project_query, project_query))
    if hide_auto:
        where.append("s.auto = 0")
    return " from msg_fts m join session s on s.sid = m.sid where " + " and ".join(where), args


def _scan(con, opts, deadline, summary):
    day_from, day_to, role, mode, sources, project, project_query, hide_auto, q, term, limit, offset, lang = opts
    bounded_dates = bool(day_from or day_to)
    scope, args = _scope(role, sources, project, project_query, hide_auto)
    filters, bounds = [], []
    if day_from:
        filters.append("m.day >= ?")
        bounds.append(day_from)
    if day_to:
        filters.append("m.day <= ?")
        bounds.append(day_to)
    known_scope = (" and " + _KNOWN_DAY + " and " + " and ".join(filters)) if bounded_dates else ""
    if project_query:
        con.create_function("wc_path", 1, lambda value: (value or "").casefold().replace("\\", "/"))
        con.create_function("wc_fold", 1, lambda value: (value or "").casefold())

    stats, sessions, matches = {}, set(), []
    reasons = summary["truncation_reasons"]
    # 排序只携带行号和排序键；正文通过另一条按 rowid 定位的语句逐条读取。
    candidates = ("select m.rowid, case when " + _KNOWN_DAY + " then m.day else '' end as wc_day" + scope
                  + known_scope + " order by wc_day desc, m.ts desc, m.rowid desc limit ?")
    read_body = ("select sid, length(body), case when length(body) <= ? and instr(body, char(0)) = 0 "
                 "then body end from msg_fts where rowid = ?")
    extract = (lambda text: _word_hits(text, lang == "all")) if mode == "words" else _EXTRACT[mode]
    match_count = 0
    try:
        for rowid, day in con.execute(candidates, (*args, *bounds, MAX_ROWS + 1)):
            if time.monotonic() >= deadline:
                reasons.append("deadline")
                break
            if summary["scanned"] >= MAX_ROWS:
                reasons.append("rows")
                break
            remaining = MAX_CHARS - summary["raw_characters"]
            sid, size, raw = con.execute(read_body, (min(remaining, MAX_BODY_CHARS), rowid)).fetchone()
            size = size or 0
            if size > remaining:
                reasons.append("characters")
                break
            summary["scanned"] += 1
            summary["unknown_time"] += not day
            summary["raw_characters"] += size
            if size > MAX_BODY_CHARS or size and raw is None:
                summary["oversized"] += size > MAX_BODY_CHARS
                summary["removed"] += 1
                if size > MAX_BODY_CHARS and "message_size" not in reasons:
                    reasons.append("message_size")
                continue
            clean = clean_message(raw or "")
            if clean != (raw or ""):
                summary["cleaned"] += 1
            if not clean:
                summary["removed"] += 1
                continue
            if q and q not in clean.casefold():
                summary["filtered"] += 1
                continue
            counts = Counter()
            anchor = None
            for word, pos in extract(clean):
                counts[word] += 1
                if word == term and anchor is None:
                    anchor = pos
            if time.monotonic() >= deadline:
                reasons.append("deadline")
                break
            if len(stats) + sum(word not in stats for word in counts) > MAX_TERMS:
                reasons.append("terms")
                break
            # 先取回本消息所需的元数据，再提交统计；中断不会造成 DF 与下钻不一致。
            want_excerpt = anchor is not None and offset <= match_count < offset + limit
            if want_excerpt:
                seq, msg_role, title, label, source = con.execute(
                    "select m.seq, m.role, s.title, s.label, s.source from msg_fts m "
                    "join session s on s.sid=m.sid where m.rowid=?", (rowid,)).fetchone()
                title = clean_message(title or "")[:240] if len(title or "") <= MAX_BODY_CHARS else ""
                snippet = {"sid": sid, "seq": seq, "role": msg_role, "day": day, "title": title,
                           "label": label, "source": source, "text": _excerpt(clean, anchor)}
            summary["messages"] += 1
            summary["characters"] += len(clean)
            sessions.add(sid)
            for word, count in counts.items():
                item = stats.get(word)
                if item is None:
                    stats[word] = [count, 1, sid, None]
                else:
                    item[0] += count
                    item[1] += 1
                    if sid != item[2]:
                        if item[3] is None:
                            item[3] = set()
                        item[3].add(sid)
            if anchor is not None:
                match_count += 1
                if want_excerpt:
                    matches.append(snippet)
    except sqlite3.OperationalError as exc:
        if getattr(exc, "sqlite_errorcode", None) != sqlite3.SQLITE_INTERRUPT and str(exc) != "interrupted":
            raise
        reasons.append("deadline")

    if bounded_dates and "deadline" not in reasons:
        try:
            summary["unknown_time"] = con.execute("select count(*)" + scope + " and not " + _KNOWN_DAY, args).fetchone()[0]
            summary["unknown_time_exact"] = True
        except sqlite3.OperationalError as exc:
            if getattr(exc, "sqlite_errorcode", None) != sqlite3.SQLITE_INTERRUPT and str(exc) != "interrupted":
                raise
            reasons.append("deadline")
    elif not bounded_dates:
        summary["unknown_time_exact"] = not any(r != "message_size" for r in reasons)
    summary["sessions"] = len(sessions)
    items = [{"text": word, "count": vals[0], "messages": vals[1], "sessions": 1 + len(vals[3] or ())}
             for word, vals in stats.items() if (not term or word == term) and (mode != "phrases" or vals[1] >= 2)]
    if mode == "words":
        items.sort(key=lambda x: (-x["count"], -x["messages"], x["text"]))
    else:
        items.sort(key=lambda x: (-x["messages"], -x["count"], x["text"]))
    if term and not items:
        match_count, matches = 0, []
    return items[:limit], matches, match_count


_REASON_NOTES = {
    "rows": "达到扫描行数上限。",
    "characters": "达到原始字符预算，未拆分下一条消息。",
    "message_size": "超长单条消息已整条跳过。",
    "terms": "达到候选词条上限。",
    "deadline": "达到查询时间上限。",
    "busy": "另一项词云查询仍在运行，请稍后重试。",
}
_MODE_NOTES = {
    "words": "中文采用词典最长匹配与短未知片段兜底；英文按词边界并忽略大小写。词频统计同条消息中的重复。",
    "phrases": "短句取自清洗后的实际分句，长度 2–24 字符，须见于至少两条消息；按涉及消息数排序。",
    "topics": "主题由固定关键词规则匹配，不是大模型语义分析；每个主题每条消息最多计一次。",
}


def _result(opts, summary, items=(), matches=(), match_total=0):
    day_from, day_to, role, mode, _, _, _, _, q, term, _, offset, lang = opts
    reasons = summary["truncation_reasons"]
    summary["truncated"] = bool(reasons)
    notes = [_MODE_NOTES[mode], "仅基于索引角色与启发式清洗；自动注入文本会尽量排除，但不保证剩余均为用户手输或无敏感内容。"]
    if mode == "words":
        notes.append("默认只统计中文词与技术名词，其余英文视为注入噪声过滤；切换「全部语言」可连英文一起统计。"
                     if lang == "zh" else "当前为全部语言：包括英文词，可能含注入或回执英文。")
    if q:
        notes.append("关键词按清洗后正文做不区分大小写的字面包含过滤，不匹配标题或会话元数据。")
    if day_from or day_to:
        notes.append("日期按消息时间（含边界）；未知日期被排除，计数按角色、来源和项目范围，不受正文关键词影响。")
    else:
        notes.append("未限定日期时包含时间未知的消息；未知日期计数来自已扫描范围。")
    if not summary["unknown_time_exact"]:
        notes.append("未知日期计数可能不完整。")
    if reasons:
        notes.append("结果已截断，优先扫描较新的消息。" + "".join(_REASON_NOTES[r] for r in reasons))
    result = {"mode": mode, "role": role, "items": list(items), "summary": summary, "notes": notes}
    if term:
        result.update(term=term, matches=list(matches), match_total=match_total,
                      has_more=offset + len(matches) < match_total)
    return result


def query(db_path, params):
    """返回可 JSON 序列化的统计或下钻结果；不创建、迁移或修改索引。"""
    opts = _options(params)
    path = Path(db_path).resolve()
    _signature(path)
    summary = {"messages": 0, "sessions": 0, "characters": 0, "scanned": 0, "raw_characters": 0,
               "unknown_time": 0, "unknown_time_exact": False, "removed": 0, "cleaned": 0,
               "filtered": 0, "oversized": 0, "truncation_reasons": []}
    deadline = time.monotonic() + MAX_SECONDS
    if not _LOCK.acquire(timeout=MAX_SECONDS):
        summary["truncation_reasons"].append("busy")
        return _result(opts, summary)
    try:
        signature = _signature(path)
        key = (str(path), signature, opts, MAX_ROWS, MAX_CHARS, MAX_BODY_CHARS, MAX_TERMS, MAX_SECONDS)
        now = time.monotonic()
        for old_key, (expires, _) in list(_CACHE.items()):
            if expires <= now:
                del _CACHE[old_key]
        if key in _CACHE:
            _CACHE.move_to_end(key)
            return deepcopy(_CACHE[key][1])
        if now >= deadline:
            summary["truncation_reasons"].append("deadline")
            return _result(opts, summary)
        con = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True,
                              timeout=min(0.2, deadline - now), isolation_level=None)
        try:
            con.execute("pragma query_only=on")
            con.set_progress_handler(lambda: int(time.monotonic() >= deadline), 1000)
            con.execute("begin")
            result = _result(opts, summary, *_scan(con, opts, deadline, summary))
        finally:
            con.close()
        # 下钻片段不留在缓存；查询期间索引更新或重建也不缓存该快照。
        if not opts[9] and "deadline" not in summary["truncation_reasons"]:
            try:
                stable = _signature(path) == signature
            except FileNotFoundError:
                stable = False
            if stable:
                _CACHE[key] = (time.monotonic() + CACHE_TTL, deepcopy(result))
                while len(_CACHE) > CACHE_SIZE:
                    _CACHE.popitem(last=False)
        return result
    finally:
        _LOCK.release()
