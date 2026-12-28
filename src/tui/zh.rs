//! Every text the interface shows.

use super::app::Mark;
use crate::types::Reason;

/// A key and what it does.
pub type Hint = (&'static str, &'static str);

pub const VIEWS: [&str; 3] = ["调用", "详情", "统计"];

pub const COMMON_KEYS: &[Hint] = &[("l", "登录蔷薇云"), ("?", "帮助"), ("q", "退出")];
pub const CALLS_KEYS: &[Hint] = &[("↑↓", "移动"), ("Enter", "打开"), ("/", "筛选"), ("Esc", "清除筛选")];
pub const DETAIL_KEYS: &[Hint] =
    &[("n p", "隐藏处"), ("f", "折叠"), ("[ ]", "换一条"), ("Esc", "返回"), ("←→", "横移")];
pub const MODEL_KEYS: &[Hint] = &[("v", "回到原文"), ("[ ]", "换一条"), ("Esc", "返回"), ("←→", "横移")];
pub const STATS_KEYS: &[Hint] = &[("←→", "周期"), ("↑↓", "工具"), ("Enter", "看它的调用")];
pub const SEARCH_KEYS: &[Hint] = &[("Enter", "确定"), ("Esc", "清除"), ("↑↓", "移动")];
pub const MENU_KEYS: &[Hint] = &[("↑↓", "选择"), ("Enter", "确定"), ("Esc", "取消")];
pub const LOGIN_KEYS: &[Hint] = &[("Tab", "切换"), ("Enter", "登录"), ("Esc", "取消")];

pub const HELP_TITLE: &str = " 按键 ";
pub const HELP_CLOSE: &str = " 按任意键关闭 ";
pub const HELP: [(&str, &[Hint]); 9] = [
    ("通用", &[("1 2 3 Tab", "切换视图"), ("l", "登录蔷薇云"), ("?", "帮助"), ("q", "退出")]),
    ("", &[("↑↓ j k", "移动"), ("空格 PgUp PgDn", "翻页"), ("g G", "首尾")]),
    ("调用", &[("Enter", "打开"), ("/", "按文字筛选"), ("c", "仅裁剪过的")]),
    ("", &[("h", "宿主"), ("t", "工具"), ("Esc", "清除筛选")]),
    ("", &[("●", "已裁剪"), ("○", "未裁剪"), ("◇", "对照"), ("↩", "读回"), ("✗", "出错")]),
    ("详情", &[("n p", "下/上一处隐藏"), ("f", "折叠隐藏行")]),
    ("", &[("v", "切换原文和结果"), ("[ ]", "上/下一条调用")]),
    ("", &[("←→", "横向滚动"), ("Esc", "返回列表")]),
    ("统计", &[("s ←→", "周期"), ("h", "宿主"), ("Enter", "看该工具的调用")]),
];

pub const GUIDE_TITLE: &str = "还没有记录";
pub const GUIDE_TEXT: &str = "安装钩子后，工具调用会自动出现在这里。";
pub const GUIDE: [Hint; 5] = [
    ("ztk login", "登录蔷薇云，自动配置服务"),
    ("ztk install", "给找到的所有宿主安装"),
    ("ztk install pi", "只装一个：pi、omp、claude、opencode、codebuddy、trae"),
    ("ztk config --url 地址", "设置评分服务"),
    ("ztk doctor", "检查服务、存储和钩子"),
];

pub const LOGIN_TITLE: &str = " 登录蔷薇云 ";
pub const LOGIN_LEAD: &str = "登录后自动开通 Rosehip 并创建本机密钥";
pub const LOGIN_URL: &str = "服务地址";
pub const LOGIN_EMAIL: &str = "邮箱";
pub const LOGIN_PASSWORD: &str = "密码";
pub const LOGIN_PLACEHOLDER_URL: &str = "https://你的蔷薇云地址";
pub const LOGIN_PLACEHOLDER_EMAIL: &str = "you@example.com";
pub const LOGIN_BUSY: &str = "正在登录…";
pub const LOGIN_OK: &str = "已登录蔷薇云，评分服务已就绪";
pub const LOGIN_NO_EMAIL: &str = "请填写邮箱";
pub const LOGIN_NO_PASSWORD: &str = "请填写密码";

pub const NOT_A_TERMINAL: &str = "界面需要在终端里运行；要看文字统计请用 ztk stats";
pub const READER_STOPPED: &str = "读取存储的线程意外退出";
pub const TOO_SMALL: &str = "窗口太小";
pub const LOADING: &str = "载入中…";
pub const NO_MATCH: &str = "没有符合筛选的调用";
pub const NO_MATCH_HINT: &str = "按 Esc 清除筛选";
pub const NO_CALLS: &str = "这段时间没有调用";
pub const NO_CALLS_HINT: &str = "按 s 换周期，按 h 换宿主";
pub const PICK: &str = "先按 1 回到列表，选一条调用再按 Enter";
pub const RECORD_GONE: &str = "这条记录已被清理";

pub const ABSENT: &str = "没有保存这份文本：这次调用没有裁剪";
pub const PRUNED: &str = "文件已不在";
pub const PRUNED_HINT: &str = "超过保留天数后被清理，只剩上面的记录";

pub const ONLY_ORIGINAL: &str = "这个键只用于原文，按 v 切回";
pub const NOTHING_HIDDEN: &str = "没有隐藏的行";
pub const LAST_HIDDEN: &str = "后面没有隐藏的行了";
pub const FIRST_HIDDEN: &str = "前面没有隐藏的行了";
pub const NEWEST_CALL: &str = "已经是列表里的第一条";
pub const OLDEST_CALL: &str = "已经是列表里的最后一条";

pub const ALL: &str = "全部";
pub const ONLY_CUT: &str = "仅裁剪";
pub const SEARCH: &str = "筛选";

pub const TIME: &str = "时间";
pub const HOST: &str = "宿主";
pub const TOOL: &str = "工具";
pub const STEPS: &str = "步骤";
/// The arrow stands over those of the rows.
pub const TOKENS: &str = "  输入 → 输出";
pub const SHARE: &str = "节省";
pub const SCORING: &str = "评分";
pub const SOURCE: &str = "来源 · 意图";
pub const CALLS: &str = "调用";
pub const CUT: &str = "裁剪";
pub const INPUT: &str = "输入";
pub const SAVED: &str = "节省";
pub const NET: &str = "净省";
pub const P95: &str = "p95";
pub const FAILED: &str = "失败";

pub const HEAD_INTENT: &str = "意图";
pub const HEAD_SOURCE: &str = "来源";
pub const HEAD_SIZE: &str = "大小";
pub const HEAD_RANK: &str = "裁剪";
pub const HEAD_ERROR: &str = "错误";

pub const HOLDOUT: &str = "对照组：模型得到未裁剪的文本";
pub const SCORE_FREE: &str = "未请求评分";
pub const PAGE_BACK: &str = "读回原文";

pub const HEAT: &str = "得分";
pub const ORIGINAL_TEXT: &str = "原文";
pub const MODEL_TEXT: &str = "模型得到的文本";
pub const WOULD_BE_TEXT: &str = "本会给模型的文本（对照组，未采用）";

pub const NET_TOKENS: &str = "净省 token";
pub const NET_SHARE: &str = "占输入";
pub const WAIT: &str = "评分延迟 p50";
pub const CHART: &str = "每日节省 token";

pub fn mark(mark: Mark) -> &'static str {
    match mark {
        Mark::Cut => "●",
        Mark::Whole => "○",
        Mark::Holdout => "◇",
        Mark::PageBack => "↩",
        Mark::Error => "✗",
    }
}

/// Most telling first, for a tie between reasons.
pub const REASONS: [Reason; 8] = [
    Reason::Score,
    Reason::Structure,
    Reason::Named,
    Reason::Context,
    Reason::Budget,
    Reason::Repeat,
    Reason::Folded,
    Reason::Unknown,
];

/// Two characters each: they share a column.
pub fn reason(reason: Reason) -> &'static str {
    match reason {
        Reason::Score => "得分",
        Reason::Structure => "结构",
        Reason::Named => "点名",
        Reason::Context => "相邻",
        Reason::Budget => "落选",
        Reason::Repeat => "已见",
        Reason::Folded => "折叠",
        Reason::Unknown => "未知",
    }
}

/// `more`: the store holds older calls than the loaded ones.
pub fn listed(shown: usize, loaded: usize, more: bool) -> String {
    let more = if more { "+" } else { "" };
    if shown == loaded { format!("{loaded}{more} 条") } else { format!("{shown} / {loaded}{more} 条") }
}

/// `run`: the hidden run at the position, and how many there are.
pub fn position(line: usize, lines: usize, run: Option<(usize, usize)>) -> String {
    let run = run.map_or(String::new(), |(at, runs)| format!("隐藏处 {at}/{runs}  "));
    format!("{run}行 {line}/{lines}")
}

pub fn hidden_run(lines: usize, first: usize, last: usize, why: Reason) -> String {
    format!("隐藏 {lines} 行（{first}-{last}）· {}", reason(why))
}

pub fn unreadable(error: &str) -> String {
    format!("读不了文件: {error}")
}

pub fn failed(error: &str) -> String {
    format!("读取失败: {error}")
}

pub fn login_failed(error: &str) -> String {
    format!("✗ {error}")
}

pub fn saved(share: &str) -> String {
    format!("省 {share}   ")
}

pub fn sizes(in_tokens: &str, out_tokens: &str, in_chars: &str, out_chars: &str) -> String {
    format!("{in_tokens} → {out_tokens} token   {in_chars} → {out_chars} 字符")
}

pub fn scoring(wait: &str, requests: u32, failures: u32) -> String {
    let mut out = format!("   评分 {requests} 次 {wait}");
    if failures > 0 {
        out.push_str(&format!("，失败 {failures}"));
    }
    out
}

pub fn hidden(hidden: usize, lines: usize, runs: usize) -> String {
    format!("隐藏 {hidden}/{lines} 行，{runs} 处")
}

pub fn budget(budget: Option<f64>, used: Option<f64>, cutoff: f64) -> String {
    let chars = |n: Option<f64>| n.map_or("—".into(), |n| format!("{n:.0}"));
    format!("   预算 {} 字符，已用 {}   分数线 {cutoff:.2}", chars(budget), chars(used))
}

pub const NOT_RANKED: &str = "   没有按得分裁剪";

pub fn period(days: u32) -> String {
    if days == 1 { "24 小时".into() } else { format!("{days} 天") }
}

pub fn net(net: &str, share: &str) -> String {
    format!("净省 {net} token（{share}）")
}

pub fn net_parts(saved: &str, fetched: &str) -> String {
    format!("节省 {saved} - 读回 {fetched}")
}

pub fn input(input: &str) -> String {
    format!("输入 {input} token")
}

pub fn cut_calls(cut: u64, share: &str) -> String {
    format!("裁剪 {cut} 次，{share}")
}

pub fn volume(calls: u64, cut: u64, input: &str) -> String {
    format!("调用 {calls} 次，裁剪 {cut} 次  输入 {input} token")
}

pub fn service(requests: u64, p50: &str, p95: &str) -> String {
    format!("评分 {requests} 次  p50 {p50}  p95 {p95}")
}

pub fn failure(share: &str) -> String {
    format!("失败 {share}")
}
