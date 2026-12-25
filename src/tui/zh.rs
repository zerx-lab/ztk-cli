//! Every text the interface shows.

use crate::types::Reason;

pub const VIEWS: [&str; 3] = [" 1 调用 ", " 2 详情 ", " 3 统计 "];

pub const CALLS_KEYS: &str = "↑↓ 移动  Enter 打开  / 筛选  h 主机  t 工具  c 裁剪  ? 帮助  q 退出";
pub const DETAIL_KEYS: &str = "n/p 隐藏处  f 折叠  v 文本  ←→ 横移  Esc 返回  ? 帮助  q 退出";
pub const STATS_KEYS: &str = "s 周期  h 主机  ↑↓ 工具  ? 帮助  q 退出";
pub const SEARCH: &str = "筛选文字: ";
pub const SEARCH_KEYS: &str = "  Enter 确定  Esc 清除";

pub const HELP_TITLE: &str = " 按键 ";
pub const HELP: [&str; 10] = [
    "全部  1 2 3 / Tab 切换视图  ? 帮助  q / Ctrl+C 退出",
    "调用  ↑↓ PgUp PgDn g G 移动  Enter 打开详情",
    "      / 按文字筛选  Esc 清除文字",
    "      h 换主机  t 换工具  c 只看裁剪过的",
    "详情  ↑↓ PgUp PgDn g G 移动  ←→ 横向滚动",
    "      n / p 下一处 / 上一处隐藏行  f 折叠隐藏行",
    "      v 原文 / 模型得到的文本  Esc 返回列表",
    "统计  s 换周期（1、7、30 天）  h 换主机",
    "      ↑↓ PgUp PgDn g G 滚动工具表",
    "按任意键关闭",
];

pub const GUIDE: [&str; 8] = [
    "还没有记录。",
    "安装钩子后，工具调用会自动出现在这里：",
    "",
    "  ztk install       给找到的所有宿主安装",
    "  ztk install pi    只给一个宿主安装",
    "                    可选 pi、omp、codebuddy",
    "  ztk config --url <地址>  设置评分服务",
    "  ztk doctor        检查服务、存储和钩子",
];

pub const NOT_A_TERMINAL: &str = "界面需要在终端里运行；要看文字统计请用 ztk stats";
pub const READER_STOPPED: &str = "读取存储的线程意外退出";
pub const TOO_SMALL: &str = "窗口太小";
pub const LOADING: &str = "载入中…";
pub const NO_MATCH: &str = "没有符合筛选的调用";
pub const NO_CALLS: &str = "这段时间没有调用";
pub const PICK: &str = "先按 1 回到列表，选一条调用再按 Enter";
pub const RECORD_GONE: &str = "这条记录已被清理";

pub const ABSENT: &str = "没有保存这份文本：这次调用没有裁剪";
pub const PRUNED: &str = "文件已不在：超过保留天数后被清理，只剩上面的记录";

pub const ONLY_ORIGINAL: &str = "这个键只用于原文，按 v 切回";
pub const NOTHING_HIDDEN: &str = "没有隐藏的行";
pub const LAST_HIDDEN: &str = "后面没有隐藏的行了";
pub const FIRST_HIDDEN: &str = "前面没有隐藏的行了";

pub const TIME: &str = "时间";
pub const HOST: &str = "主机";
pub const TOOL: &str = "工具";
pub const STEPS: &str = "步骤";
pub const TOKENS: &str = "令牌 入→出";
pub const SHARE: &str = "节省";
pub const SCORING: &str = "评分";
pub const SOURCE: &str = "来源或意图";
pub const CALLS: &str = "调用";
pub const CUT: &str = "裁剪";
pub const INPUT: &str = "输入";
pub const SAVED: &str = "节省";
pub const NET: &str = "净省";
pub const P95: &str = "p95";
pub const FAILED: &str = "失败";

pub const HEAD_CALL: &str = "调用";
pub const HEAD_INTENT: &str = "意图";
pub const HEAD_SOURCE: &str = "来源";
pub const HEAD_SIZE: &str = "大小";
pub const HEAD_RANK: &str = "裁剪";
pub const HEAD_ERROR: &str = "错误";

pub const TAG_ERROR: &str = "出错";
pub const TAG_HOLDOUT: &str = "对照";
pub const HOLDOUT: &str = " · 对照组：模型得到未裁剪的文本";
pub const SCORE_FREE: &str = " · 未请求评分";
pub const PAGE_BACK: &str = " · 读回原文";

pub const HEAT: &str = "热0-9";
pub const MODEL_TEXT: &str = "模型得到的文本";
pub const WOULD_BE_TEXT: &str = "本会给模型的文本（对照组，未采用）";

const ALL: &str = "全部";

/// In the order the legend shows them.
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

pub fn reason(reason: Reason) -> &'static str {
    match reason {
        Reason::Score => "得分",
        Reason::Structure => "结构",
        Reason::Named => "点名",
        Reason::Context => "相邻",
        Reason::Budget => "预算外",
        Reason::Repeat => "已见",
        Reason::Folded => "折叠",
        Reason::Unknown => "未知",
    }
}

pub fn filters(host: Option<&str>, tool: Option<&str>, cut: bool, text: &str) -> String {
    let mut out = format!("主机 {}  工具 {}", host.unwrap_or(ALL), tool.unwrap_or(ALL));
    if cut {
        out.push_str("  只看裁剪过的");
    }
    if !text.is_empty() {
        out.push_str("  文字 ");
        out.push_str(text);
    }
    out
}

/// `more`: the store holds older calls than the loaded ones.
pub fn listed(shown: usize, loaded: usize, more: bool) -> String {
    format!("{shown}/{loaded}{} 条 ", if more { "+" } else { "" })
}

pub fn position(line: usize, lines: usize) -> String {
    format!("行 {line}/{lines} ")
}

pub fn hidden_run(lines: usize, first: usize, last: usize, why: Reason) -> String {
    format!("⋯ 隐藏 {lines} 行（{first}-{last}），主要原因: {}", reason(why))
}

pub fn unreadable(error: &str) -> String {
    format!("读不了文件: {error}")
}

pub fn failed(error: &str) -> String {
    format!("读取失败: {error}")
}

pub fn sizes(in_tokens: &str, out_tokens: &str, share: &str, in_chars: &str, out_chars: &str) -> String {
    format!("令牌 {in_tokens} → {out_tokens}（省 {share}）  字符 {in_chars} → {out_chars}")
}

pub fn scoring(wait: &str, requests: u32, failures: u32) -> String {
    let mut out = format!("  评分 {wait}/{requests} 次");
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
    format!("  预算 {} 字符，已用 {}  分数线 {cutoff:.2}", chars(budget), chars(used))
}

pub const NOT_RANKED: &str = "  没有按得分裁剪";

pub fn period(days: u32, host: Option<&str>) -> String {
    let host = host.unwrap_or(ALL);
    if days == 1 { format!("最近 24 小时  主机 {host}") } else { format!("最近 {days} 天  主机 {host}") }
}

pub fn net(net: &str, saved: &str, fetched: &str) -> String {
    format!("净省 {net} 令牌 = 节省 {saved} - 读回 {fetched}")
}

pub fn volume(calls: u64, cut: u64, input: &str) -> String {
    format!("调用 {calls} 次，裁剪 {cut} 次  输入 {input} 令牌")
}

pub fn service(requests: u64, p50: &str, p95: &str, failed: &str) -> String {
    format!("评分 {requests} 次  p50 {p50}  p95 {p95}  失败 {failed}")
}

pub fn chart(days: usize, top: &str) -> String {
    format!("每日节省令牌（{days} 天，最高 {top}）")
}
